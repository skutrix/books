//! Records that ought to have a document behind them and do not.
//!
//! Not every record needs one. A bank fee, interest, or a processor's own charge is evidenced by
//! the statement or feed it came from. Whether postings to an account are expected to have a
//! document is a setting of the account, with a general rule behind it, and the owner can say of
//! any single entry that none is needed.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::documents::ENTRY_EVIDENCE;
use crate::intake::NEEDS_DOCUMENT;
use crate::{not_found, now, Store, StoreError, StoreResult};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MissingFilter {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub account_id: Option<i64>,
    /// Words that must all appear in the entry's memo, its accounts or its bank line.
    pub text: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MissingDocument {
    pub entry_id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    /// The part of the entry that needs a document.
    pub amount_cents: i64,
    /// The accounts that call for one.
    pub accounts: String,
    pub bank_transaction_id: Option<i64>,
    /// The bank's words for the payment, with the statement's details when known.
    pub bank_description: Option<String>,
    /// Kept documents, attached to nothing, in which this amount is printed.
    pub possible_documents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingReport {
    /// All that are missing under the filter, of which `items` may be only the first.
    pub count: i64,
    pub amount_cents: i64,
    pub items: Vec<MissingDocument>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct AccountDocumentRule {
    pub id: i64,
    pub code: String,
    pub name: String,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub account_type: String,
    /// Whether postings to it are expected to have a document.
    pub needs_document: bool,
    /// False while the general rule decides; true once the owner has.
    pub set_by_owner: bool,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Waiver {
    pub id: i64,
    pub entry_id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    pub note: String,
    pub waived_by_label: String,
    pub waived_at: String,
}

impl Store {
    /// Posted entries that call for a document and have none, newest first.
    pub async fn missing_documents(&self, company_id: i64, filter: &MissingFilter) -> StoreResult<MissingReport> {
        // An entry is left out when it was reversed, when its money moved through a processor's own feed
        // (whose records are the evidence), or when the owner has said it needs none.
        let rows: Vec<MissingDocument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT x.*, (SELECT COUNT(*) FROM documents d WHERE d.company_id = ?1 AND d.financial <> 'no'
                            AND NOT EXISTS (SELECT 1 FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL)
                            AND EXISTS (SELECT 1 FROM json_each(d.facts, '$.amounts') j WHERE j.value = x.amount_cents)) AS possible_documents
             FROM (SELECT e.id AS entry_id, e.seq, e.entry_date, e.memo,
                          (SELECT COALESCE(SUM(l.amount_cents), 0) FROM journal_lines l JOIN accounts a ON a.id = l.account_id
                            WHERE l.entry_id = e.id AND l.amount_cents > 0 AND {NEEDS_DOCUMENT} = 1) AS amount_cents,
                          (SELECT COALESCE(group_concat(DISTINCT a.name), '') FROM journal_lines l JOIN accounts a ON a.id = l.account_id
                            WHERE l.entry_id = e.id AND l.amount_cents > 0 AND {NEEDS_DOCUMENT} = 1) AS accounts,
                          t.id AS bank_transaction_id,
                          t.description || COALESCE(' · ' || (SELECT sd.details FROM bank_line_details sd WHERE sd.bank_transaction_id = t.id), '') AS bank_description
                   FROM journal_entries e
                   LEFT JOIN bank_transactions t ON t.id = COALESCE(e.bank_transaction_id, (SELECT bm.bank_transaction_id FROM bank_matches bm WHERE bm.entry_id = e.id ORDER BY bm.bank_transaction_id LIMIT 1))
                   WHERE e.company_id = ?1 AND e.posted = 1 AND e.reverses_entry_id IS NULL
                     AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
                     AND NOT EXISTS (SELECT 1 FROM document_waivers w WHERE w.entry_id = e.id AND w.removed_at IS NULL)
                     AND (t.id IS NULL OR (SELECT b.feed FROM bank_accounts b WHERE b.id = t.bank_account_id) = 'bank')
                     AND (?2 IS NULL OR e.entry_date >= ?2) AND (?3 IS NULL OR e.entry_date <= ?3)
                     AND (?4 IS NULL OR EXISTS (SELECT 1 FROM journal_lines l WHERE l.entry_id = e.id AND l.account_id = ?4))
                     AND {evidence} = 0) x
             WHERE x.amount_cents > 0 ORDER BY x.entry_date DESC, x.seq DESC",
            evidence = ENTRY_EVIDENCE.replace("{e}", "e.id")
        )))
        .bind(company_id)
        .bind(filter.from.map(|d| d.to_string()))
        .bind(filter.to.map(|d| d.to_string()))
        .bind(filter.account_id)
        .fetch_all(&self.pool)
        .await?;
        let words: Vec<String> = filter.text.as_deref().unwrap_or("").split_whitespace().map(str::to_lowercase).collect();
        let items: Vec<MissingDocument> = rows
            .into_iter()
            .filter(|m| {
                let haystack = format!("{} {} {}", m.memo, m.accounts, m.bank_description.as_deref().unwrap_or("")).to_lowercase();
                words.iter().all(|w| haystack.contains(w))
            })
            .collect();
        let (count, amount_cents) = (items.len() as i64, items.iter().map(|m| m.amount_cents).sum());
        Ok(MissingReport { count, amount_cents, items: items.into_iter().take(filter.limit.unwrap_or(200).max(1).try_into().unwrap_or(usize::MAX)).collect() })
    }

    /// Every account, with whether postings to it are expected to have a document.
    pub async fn document_rules(&self, company_id: i64) -> StoreResult<Vec<AccountDocumentRule>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT a.id, a.code, a.name, a.type, {NEEDS_DOCUMENT} = 1 AS needs_document, a.needs_document IS NOT NULL AS set_by_owner
             FROM accounts a WHERE a.company_id = ?1 AND a.is_active = 1 ORDER BY a.code"
        )))
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Says whether postings to an account are expected to have a document. `None` hands the decision back to the general rule.
    pub async fn set_document_rule(&self, actor: &Actor, company_id: i64, account_id: i64, needs_document: Option<bool>) -> StoreResult<Vec<AccountDocumentRule>> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let changed = sqlx::query("UPDATE accounts SET needs_document = ?3 WHERE id = ?1 AND company_id = ?2")
            .bind(account_id)
            .bind(company_id)
            .bind(needs_document)
            .execute(&self.pool)
            .await?
            .rows_affected();
        drop(_guard);
        if changed == 0 {
            return not_found(format!("account {account_id}"));
        }
        self.document_rules(company_id).await
    }

    /// Says that one entry needs no document, and why. Only the owner may: it is the owner who answers for the books.
    pub async fn waive_document(&self, actor: &Actor, company_id: i64, entry_id: i64, note: &str) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        if note.trim().is_empty() {
            return Err(CoreError::Invalid("a note is required: say why this entry needs no document".into()).into());
        }
        let owner: Option<i64> = sqlx::query_scalar("SELECT company_id FROM journal_entries WHERE id = ?1 AND posted = 1").bind(entry_id).fetch_optional(&self.pool).await?;
        if owner != Some(company_id) {
            return not_found(format!("journal entry {entry_id}"));
        }
        let _guard = self.write.lock().await;
        let inserted = sqlx::query("INSERT INTO document_waivers (company_id, entry_id, note, waived_by, waived_at) VALUES (?1, ?2, ?3, ?4, ?5)")
            .bind(company_id)
            .bind(entry_id)
            .bind(note.trim())
            .bind(actor.token_id)
            .bind(now())
            .execute(&self.pool)
            .await;
        match inserted {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => Err(StoreError::Conflict("this entry is already marked as needing no document".into())),
            Err(other) => Err(other.into()),
        }
    }

    /// Takes such a mark back, so that the entry is listed as missing a document again.
    pub async fn unwaive_document(&self, actor: &Actor, company_id: i64, entry_id: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let changed = sqlx::query("UPDATE document_waivers SET removed_at = ?3 WHERE entry_id = ?1 AND company_id = ?2 AND removed_at IS NULL")
            .bind(entry_id)
            .bind(company_id)
            .bind(now())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if changed == 0 {
            return not_found(format!("a mark on journal entry {entry_id}"));
        }
        Ok(())
    }

    /// Entries the owner has said need no document.
    pub async fn document_waivers(&self, company_id: i64) -> StoreResult<Vec<Waiver>> {
        Ok(sqlx::query_as(
            "SELECT w.id, w.entry_id, e.seq, e.entry_date, e.memo, w.note, (SELECT t.label FROM api_tokens t WHERE t.id = w.waived_by) AS waived_by_label, w.waived_at
             FROM document_waivers w JOIN journal_entries e ON e.id = w.entry_id WHERE w.company_id = ?1 AND w.removed_at IS NULL ORDER BY e.entry_date DESC, w.id DESC",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Documents waiting for someone to look: what the rules could not classify, statements no fixed reader knows, and what fits no record and has not been looked at.
    pub(crate) async fn documents_to_look_at(&self, company_id: i64) -> StoreResult<i64> {
        self.match_documents_when_due(company_id).await?;
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM ({}) d WHERE d.company_id = ?1 AND (d.state IN ('needs_look', 'unread') OR (d.state IN ('looking', 'unmatched') AND d.checked_at IS NULL))",
            crate::documents::SELECT
        )))
        .bind(company_id)
        .fetch_one(&self.pool)
        .await?)
    }
}
