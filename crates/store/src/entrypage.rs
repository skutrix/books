//! One posted entry with everything around it: who was paid, the bank lines it
//! accounts for, the entries that reverse or replace it, and how it came to be posted.
//! Also the two ways an entry is put right: setting its payee, and correcting it,
//! which reverses it and posts a replacement, since a posted entry is never edited.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::ledger::{EntryDraft, LineDraft};
use skutrix_books_core::{Actor, CoreError};
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};

use crate::journal::post_entry_linked;
use crate::{not_found, now, JournalEntry, Store, StoreError, StoreResult};

/// The payee someone set for entry `e`, newest first. Empty counts as not set.
pub(crate) const SET_PAYEE: &str = "(SELECT NULLIF(p.payee, '') FROM entry_payees p WHERE p.entry_id = e.id ORDER BY p.id DESC LIMIT 1)";

/// Who issued a document that supports entry `e`, directly or through its bank lines.
pub(crate) const DOCUMENT_PAYEE: &str = "(SELECT d.counterparty FROM document_links dl JOIN documents d ON d.id = dl.document_id
      WHERE dl.removed_at IS NULL AND d.counterparty <> ''
        AND (dl.entry_id = e.id
             OR dl.bank_transaction_id = e.bank_transaction_id
             OR dl.bank_transaction_id IN (SELECT bm.bank_transaction_id FROM bank_matches bm WHERE bm.entry_id = e.id))
      ORDER BY dl.id LIMIT 1)";

/// The payee and where it comes from: `set`, `memo`, `document`, or empty when nobody is named.
/// Entries brought over from other software carry the name in the memo, as "QB#12 Expense | Name | details".
pub(crate) fn payee_of(set: Option<&str>, memo: &str, document: Option<&str>) -> (String, &'static str) {
    if let Some(name) = set.map(str::trim).filter(|n| !n.is_empty()) {
        return (name.to_string(), "set");
    }
    let parts: Vec<&str> = memo.split(" | ").collect();
    if parts.len() >= 3 && parts[0].starts_with("QB") {
        let name = parts[1].trim();
        if !name.is_empty() && !name.starts_with('(') {
            return (name.to_string(), "memo");
        }
    }
    match document.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => (name.to_string(), "document"),
        None => (String::new(), ""),
    }
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct PayeeChange {
    pub payee: String,
    pub set_by: String,
    pub set_at: String,
}

/// A line of a bank or service account that this entry accounts for.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct EntryBankLine {
    pub id: i64,
    pub bank_account: String,
    pub ledger_account_id: i64,
    pub posted_date: String,
    pub amount_cents: i64,
    pub description: String,
    pub details: Option<String>,
    /// How much of a fee line imported before the two were told apart is tax the platform withheld, signed like the line.
    pub withheld_tax_cents: Option<i64>,
    /// How much of a sale or refund is sales tax the company collected and owes, signed like the line.
    pub collected_tax_cents: Option<i64>,
    /// `booked` when the entry was made from this line, `matched` when the line was found to be the same money.
    pub how: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct RelatedEntry {
    pub id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    /// `reverses`, `reversed_by`, `corrects` or `corrected_by`: what the other entry is to this one.
    pub relation: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct EntryProposal {
    pub id: i64,
    pub kind: String,
    pub rationale: String,
    pub proposed_by: String,
    pub proposed_at: String,
    pub reviewed_by: Option<String>,
    pub review_note: Option<String>,
    /// True when these reasons speak of an attached document and none is attached to the entry.
    #[sqlx(default)]
    pub cites_missing_document: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryVendor {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryPage {
    pub entry: JournalEntry,
    pub payee: String,
    pub payee_source: String,
    /// The vendor the payee, or the bank's words when nobody is named, belongs to.
    pub vendor: Option<EntryVendor>,
    pub payee_changes: Vec<PayeeChange>,
    pub bank_lines: Vec<EntryBankLine>,
    pub related: Vec<RelatedEntry>,
    pub proposal: Option<EntryProposal>,
    pub posted_by: String,
    /// Why the entry cannot be corrected, when it cannot.
    pub correction_blocked: Option<String>,
}

fn invalid<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(CoreError::Invalid(message.into()).into())
}

impl Store {
    pub async fn entry_page(&self, company_id: i64, id: i64) -> StoreResult<EntryPage> {
        let entry = self.journal_entry(id).await?;
        if entry.company_id != company_id {
            return not_found(format!("journal entry {id}"));
        }
        let (set, document): (Option<String>, Option<String>) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {SET_PAYEE}, {DOCUMENT_PAYEE} FROM journal_entries e WHERE e.id = ?1"))).bind(id).fetch_one(&self.pool).await?;
        let (payee, payee_source) = payee_of(set.as_deref(), &entry.memo, document.as_deref());
        let payee_changes = sqlx::query_as(
            "SELECT p.payee, t.label AS set_by, p.set_at FROM entry_payees p JOIN api_tokens t ON t.id = p.set_by WHERE p.entry_id = ?1 ORDER BY p.id DESC",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let bank_lines: Vec<EntryBankLine> = sqlx::query_as(
            "SELECT t.id, b.name AS bank_account, b.ledger_account_id, t.posted_date, t.amount_cents, t.description, sd.details,
                    (SELECT w.amount_cents FROM line_taxes w WHERE w.bank_transaction_id = t.id AND w.role = 'sales') AS withheld_tax_cents,
                    (SELECT w.amount_cents FROM line_taxes w WHERE w.bank_transaction_id = t.id AND w.role = 'taxes') AS collected_tax_cents,
                    CASE WHEN t.id = e.bank_transaction_id THEN 'booked' ELSE 'matched' END AS how
             FROM journal_entries e
             JOIN bank_transactions t ON t.id = e.bank_transaction_id OR t.id IN (SELECT m.bank_transaction_id FROM bank_matches m WHERE m.entry_id = e.id)
             JOIN bank_accounts b ON b.id = t.bank_account_id
             LEFT JOIN bank_line_details sd ON sd.bank_transaction_id = t.id
             WHERE e.id = ?1 ORDER BY t.posted_date, t.id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let related = sqlx::query_as(
            "SELECT o.id, o.seq, o.entry_date, o.memo,
                    CASE WHEN o.id = e.reverses_entry_id THEN 'reverses' WHEN o.reverses_entry_id = e.id THEN 'reversed_by'
                         WHEN o.id = e.corrects_entry_id THEN 'corrects' ELSE 'corrected_by' END AS relation
             FROM journal_entries e JOIN journal_entries o
               ON o.posted = 1 AND (o.id = e.reverses_entry_id OR o.reverses_entry_id = e.id OR o.id = e.corrects_entry_id OR o.corrects_entry_id = e.id)
             WHERE e.id = ?1 ORDER BY o.seq",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let mut proposal: Option<EntryProposal> = match entry.proposal_id {
            Some(proposal_id) => {
                sqlx::query_as(
                    "SELECT p.id, p.kind, p.rationale, a.label AS proposed_by, p.proposed_at, r.label AS reviewed_by, p.review_note
                     FROM proposals p JOIN api_tokens a ON a.id = p.proposed_by LEFT JOIN api_tokens r ON r.id = p.reviewed_by WHERE p.id = ?1",
                )
                .bind(proposal_id)
                .fetch_optional(&self.pool)
                .await?
            }
            None => None,
        };
        if let Some(p) = proposal.as_mut().filter(|_| entry.documents == 0) {
            p.cites_missing_document = [Some(&p.rationale), p.review_note.as_ref()].into_iter().flatten().any(|t| skutrix_books_core::claims::claims_attachment(t));
        }
        let posted_by: String = sqlx::query_scalar("SELECT label FROM api_tokens WHERE id = ?1").bind(entry.posted_by).fetch_one(&self.pool).await?;
        let correction_blocked = if entry.reverses_entry_id.is_some() {
            Some("This entry is a reversal. It only cancels another entry, so there is nothing in it to correct.".to_string())
        } else if entry.reversed_by_entry_id.is_some() {
            Some("This entry has been reversed and no longer counts.".to_string())
        } else {
            crate::invoices::held_by_invoice(&mut *self.pool.acquire().await?, id).await?
        };
        let words = std::iter::once(entry.memo.as_str()).chain(bank_lines.iter().flat_map(|l| [l.description.as_str(), l.details.as_deref().unwrap_or("")])).collect::<Vec<_>>().join(" ");
        let vendor = self.vendor_named(company_id, &payee, &words).await?.map(|(id, name)| EntryVendor { id, name });
        Ok(EntryPage { entry, payee, payee_source: payee_source.into(), vendor, payee_changes, bank_lines, related, proposal, posted_by, correction_blocked })
    }

    /// Names who an entry paid or was paid by. An empty name goes back to what the memo or a document says.
    pub async fn set_entry_payee(&self, actor: &Actor, company_id: i64, id: i64, payee: &str) -> StoreResult<EntryPage> {
        ensure(actor, Action::Propose)?;
        let entry = self.journal_entry(id).await?;
        if entry.company_id != company_id {
            return not_found(format!("journal entry {id}"));
        }
        let payee = payee.split_whitespace().collect::<Vec<_>>().join(" ");
        if payee.chars().count() > 120 {
            return invalid("a payee name is at most 120 characters");
        }
        {
            let _guard = self.write.lock().await;
            sqlx::query("INSERT INTO entry_payees (entry_id, payee, set_by, set_at) VALUES (?1, ?2, ?3, ?4)")
                .bind(id)
                .bind(&payee)
                .bind(actor.token_id)
                .bind(now())
                .execute(&self.pool)
                .await?;
        }
        self.entry_page(company_id, id).await
    }

    /// Puts a posted entry right. The entry is reversed and `draft` is posted in its place, in one step;
    /// the replacement keeps the entry's bank lines, documents and payee. Only the owner does this.
    /// What an entry's bank lines say cannot change: the lines on their accounts must add up as before.
    pub async fn correct_entry(&self, actor: &Actor, company_id: i64, id: i64, draft: &EntryDraft, reason: &str) -> StoreResult<EntryPage> {
        ensure(actor, Action::Administer)?;
        let original = self.journal_entry(id).await?;
        if original.company_id != company_id {
            return not_found(format!("journal entry {id}"));
        }
        if reason.trim().is_empty() {
            return invalid("say what was wrong with the entry; the reason is kept with the correction");
        }
        draft.validate()?;
        let same_lines = original.lines.len() == draft.lines.len()
            && original.lines.iter().zip(&draft.lines).all(|(a, b)| a.account_id == b.account_id && a.amount_cents == b.amount_cents && a.memo == b.memo);
        if same_lines && original.memo == draft.memo && original.entry_date == draft.entry_date.format("%Y-%m-%d").to_string() {
            return invalid("nothing was changed");
        }
        let replacement = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            crate::invoices::ensure_not_of_invoice(&mut tx, id).await?;
            crate::opening::ensure_correction_stays_first(&mut tx, company_id, id, draft.entry_date).await?;
            reverse_for_correction(&mut tx, actor, &original, reason.trim()).await?;
            let replacement = post_correction(&mut tx, actor, &original, draft).await?;
            tx.commit().await?;
            replacement
        };
        self.entry_page(company_id, replacement).await
    }
}

/// The first half of a correction: cancels the entry on its own day.
pub(crate) async fn reverse_for_correction(tx: &mut SqliteConnection, actor: &Actor, original: &JournalEntry, reason: &str) -> StoreResult<()> {
    let original_date = NaiveDate::parse_from_str(&original.entry_date, "%Y-%m-%d").map_err(|e| CoreError::Invalid(format!("stored date: {e}")))?;
    let reversal = EntryDraft {
        entry_date: original_date,
        memo: format!("Reversal of entry #{} ({}), corrected: {reason}", original.seq, original.entry_date),
        lines: original.lines.iter().map(|l| LineDraft { account_id: l.account_id, amount_cents: -l.amount_cents, memo: l.memo.clone() }).collect(),
    };
    if original.reverses_entry_id.is_some() {
        return invalid("this entry is itself a reversal; to restore the original, post it again as a new entry");
    }
    if original.reversed_by_entry_id.is_some() {
        return Err(StoreError::Conflict("this entry has already been reversed".into()));
    }
    post_entry_linked(tx, original.company_id, &reversal, None, None, Some(original.id), None, actor.token_id).await.map_err(locked_hint)?;
    Ok(())
}

/// The second half: posts `draft` in the entry's place, with its bank lines, documents and payee.
pub(crate) async fn post_correction(tx: &mut SqliteConnection, actor: &Actor, original: &JournalEntry, draft: &EntryDraft) -> StoreResult<i64> {
    let (company_id, id) = (original.company_id, original.id);
    // The money a bank line shows is a fact: the correction may not change what the entry says about it.
    let bank_accounts: Vec<(i64, String)> = sqlx::query_as(
        "SELECT DISTINCT b.ledger_account_id, b.name FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id
         WHERE t.id = ?1 OR t.id IN (SELECT m.bank_transaction_id FROM bank_matches m WHERE m.entry_id = ?2)",
    )
    .bind(original.bank_transaction_id)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    for (ledger_account, name) in bank_accounts {
        let before: i64 = original.lines.iter().filter(|l| l.account_id == ledger_account).map(|l| l.amount_cents).sum();
        let after: i64 = draft.lines.iter().filter(|l| l.account_id == ledger_account).map(|l| l.amount_cents).sum();
        if before != after {
            return invalid(format!(
                "this entry accounts for a line of {name}, so its amount on that account must stay as the line shows it; change the other lines instead"
            ));
        }
    }

    let replacement =
        post_entry_linked(tx, company_id, draft, None, original.bank_transaction_id, None, Some(id), actor.token_id).await.map_err(locked_hint)?;

    let matches: Vec<(i64, i64, i64, String)> =
        sqlx::query_as("SELECT bank_transaction_id, bank_account_id, matched_by, note FROM bank_matches WHERE entry_id = ?1").bind(id).fetch_all(&mut *tx).await?;
    sqlx::query("DELETE FROM bank_matches WHERE entry_id = ?1").bind(id).execute(&mut *tx).await?;
    for (line, bank_account, matched_by, note) in matches {
        sqlx::query("INSERT INTO bank_matches (bank_transaction_id, entry_id, bank_account_id, matched_by, matched_at, note) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
            .bind(line)
            .bind(replacement)
            .bind(bank_account)
            .bind(matched_by)
            .bind(now())
            .bind(note)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "INSERT INTO document_links (document_id, entry_id, note, linked_by, linked_at)
         SELECT document_id, ?2, ?3, ?4, ?5 FROM document_links WHERE entry_id = ?1 AND removed_at IS NULL",
    )
    .bind(id)
    .bind(replacement)
    .bind(format!("carried over from entry #{}, which this entry corrects", original.seq))
    .bind(actor.token_id)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO entry_payees (entry_id, payee, set_by, set_at) SELECT ?2, {SET_PAYEE}, ?3, ?4 FROM journal_entries e WHERE e.id = ?1 AND {SET_PAYEE} IS NOT NULL"
    )))
    .bind(id)
    .bind(replacement)
    .bind(actor.token_id)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    Ok(replacement)
}

/// A correction dated in a closed period fails in the database; say what to do about it.
fn locked_hint(error: StoreError) -> StoreError {
    if error.to_string().contains("period is locked") {
        return StoreError::Core(CoreError::Invalid(
            "this entry, or the date you chose, is in a period that is locked, so it cannot be corrected there; post an adjusting entry in an open period instead".into(),
        ));
    }
    error
}
