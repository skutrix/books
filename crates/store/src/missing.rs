//! Payments that ought to have a document behind them and do not.
//!
//! A document is looked for while a payment is still open: it helps to choose the category, and it is the proof.
//! Once an entry is posted, whoever posted it has said that it is fine as it is, so nothing more is asked for,
//! though a document that turns up later is still attached to it.
//!
//! Not every record needs one. A bank fee, interest, or a processor's own charge is evidenced by
//! the statement or feed it came from. Whether postings to an account are expected to have a
//! document is a setting of the account, with a general rule behind it.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::Actor;
use chrono::NaiveDate;
use std::collections::HashMap;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::documents::{ENTRY_EVIDENCE, LINE_EVIDENCE};
use crate::intake::NEEDS_DOCUMENT;
use crate::register::{months, MonthCount};
use crate::{not_found, Store, StoreResult};

/// The bank's words for line `t`, with the statement's details when known.
const BANK_WORDS: &str = "t.description || COALESCE(' · ' || (SELECT sd.details FROM bank_line_details sd WHERE sd.bank_transaction_id = t.id), '')";

/// The lines of proposal `p` that go to accounts which call for a document.
fn lines_needing_one() -> String {
    format!("FROM json_each(p.payload, '$.lines') j JOIN accounts a ON a.id = json_extract(j.value, '$.account_id') WHERE {NEEDS_DOCUMENT} = 1")
}

/// Whether proposal `p` is undecided, would book an expense that calls for a document, and has none.
///
/// Moving an expense from one account to another adds up to nothing, and a refund to less, so neither waits. Nor does
/// a reversal, or a line of a processor's own feed, whose records are the evidence. An entry with no bank line behind it
/// names its document itself.
pub(crate) fn waits_for_document() -> String {
    format!(
        "(p.kind = 'journal_entry' AND p.status IN ('proposed', 'escalated') AND json_extract(p.payload, '$.reverses_entry_id') IS NULL
          AND (SELECT COALESCE(SUM(json_extract(j.value, '$.amount_cents')), 0) {lines}) > 0
          AND CASE WHEN p.bank_transaction_id IS NULL THEN json_extract(p.payload, '$.document_id') IS NULL
                   ELSE (SELECT b.feed FROM bank_transactions bt JOIN bank_accounts b ON b.id = bt.bank_account_id WHERE bt.id = p.bank_transaction_id) = 'bank'
                        AND {evidence} = 0 END)",
        lines = lines_needing_one(),
        evidence = LINE_EVIDENCE.replace("{t}", "p.bank_transaction_id")
    )
}

pub(crate) async fn proposal_waits(conn: &mut SqliteConnection, proposal_id: i64) -> StoreResult<bool> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {} FROM proposals p WHERE p.id = ?1", waits_for_document()))).bind(proposal_id).fetch_one(conn).await?)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MissingFilter {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    /// Only payments proposed to be booked to this account.
    pub account_id: Option<i64>,
    /// Words that must all appear in the memo, the accounts or the bank line.
    pub text: Option<String>,
    pub limit: Option<i64>,
    /// How many of the newest to leave out, so that a long list can be read a part at a time.
    pub skip: i64,
}

/// A payment that is not posted yet and has no document.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MissingDocument {
    /// `uncategorized` (nobody has said what it is), `waiting` (only its document is missing), or
    /// `escalated` (the owner has a question to answer as well).
    pub status: String,
    pub proposal_id: Option<i64>,
    pub bank_transaction_id: Option<i64>,
    pub bank_account_id: Option<i64>,
    pub date: String,
    pub memo: String,
    /// The part of the payment that needs a document.
    pub amount_cents: i64,
    /// The accounts it is proposed for that call for one. Empty while it has no category.
    pub accounts: String,
    /// The bank's words for the payment, with the statement's details when known.
    pub bank_description: Option<String>,
    /// Kept documents, attached to nothing, in which this amount is printed.
    #[sqlx(default)]
    pub possible_documents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingReport {
    /// All that are missing under the filter, of which `items` may be only the first.
    pub count: i64,
    pub amount_cents: i64,
    /// The months of all of them, newest first.
    pub months: Vec<MonthCount>,
    /// From `skip` on, cut to `limit`.
    pub items: Vec<MissingDocument>,
}

/// A posted entry in an account that calls for documents, with none behind it. For the export: it is not work to do.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct UndocumentedEntry {
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    pub amount_cents: i64,
    pub accounts: String,
    pub bank_description: Option<String>,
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

impl Store {
    /// Payments not posted yet that call for a document and have none, newest first. Money out of a bank or card
    /// account counts while nobody has said what it is: its document is what would tell.
    pub async fn missing_documents(&self, company_id: i64, filter: &MissingFilter) -> StoreResult<MissingReport> {
        let rows: Vec<MissingDocument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT x.* FROM (SELECT CASE p.status WHEN 'escalated' THEN 'escalated' ELSE 'waiting' END AS status, p.id AS proposal_id,
                          t.id AS bank_transaction_id, t.bank_account_id, json_extract(p.payload, '$.entry_date') AS date, json_extract(p.payload, '$.memo') AS memo,
                          (SELECT SUM(json_extract(j.value, '$.amount_cents')) {lines}) AS amount_cents,
                          (SELECT group_concat(DISTINCT a.name) {lines}) AS accounts, {BANK_WORDS} AS bank_description
                   FROM proposals p LEFT JOIN bank_transactions t ON t.id = p.bank_transaction_id
                   WHERE p.company_id = ?1 AND {waits}
                     AND (?4 IS NULL OR EXISTS (SELECT 1 FROM json_each(p.payload, '$.lines') l WHERE json_extract(l.value, '$.account_id') = ?4))
                   UNION ALL
                   SELECT 'uncategorized', NULL, t.id, t.bank_account_id, t.posted_date, t.description, -t.amount_cents, '', {BANK_WORDS}
                   FROM bank_transactions t
                   WHERE t.company_id = ?1 AND ?4 IS NULL AND t.amount_cents < 0
                     AND (SELECT b.feed FROM bank_accounts b WHERE b.id = t.bank_account_id) = 'bank'
                     AND NOT EXISTS (SELECT 1 FROM proposals p WHERE p.bank_transaction_id = t.id AND p.status IN ('proposed', 'escalated', 'posted'))
                     AND NOT EXISTS (SELECT 1 FROM bank_matches m WHERE m.bank_transaction_id = t.id)
                     AND NOT EXISTS (SELECT 1 FROM bank_exclusions e WHERE e.bank_transaction_id = t.id)
                     AND {evidence} = 0) x
             WHERE (?2 IS NULL OR x.date >= ?2) AND (?3 IS NULL OR x.date <= ?3)
             ORDER BY x.date DESC, x.bank_transaction_id DESC, x.proposal_id DESC",
            lines = lines_needing_one(),
            waits = waits_for_document(),
            evidence = LINE_EVIDENCE.replace("{t}", "t.id")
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
        let (count, amount_cents, months) = (items.len() as i64, items.iter().map(|m| m.amount_cents).sum(), months(items.iter().map(|m| m.date.as_str())));
        let limit = filter.limit.unwrap_or(200).max(1).try_into().unwrap_or(usize::MAX);
        let mut items: Vec<MissingDocument> = items.into_iter().skip(filter.skip.max(0) as usize).take(limit).collect();
        let printed: HashMap<i64, i64> = sqlx::query_as::<_, (i64, i64)>(
            "SELECT j.value, COUNT(DISTINCT d.id) FROM documents d, json_each(d.facts, '$.amounts') j
             WHERE d.company_id = ?1 AND d.financial <> 'no' AND NOT EXISTS (SELECT 1 FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL)
             GROUP BY j.value",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect();
        for item in &mut items {
            item.possible_documents = printed.get(&item.amount_cents).copied().unwrap_or(0);
        }
        Ok(MissingReport { count, amount_cents, months, items })
    }

    /// Posted entries of a span of dates that have no document though their account calls for one, oldest first.
    pub(crate) async fn undocumented_entries(&self, company_id: i64, from: NaiveDate, to: NaiveDate) -> StoreResult<Vec<UndocumentedEntry>> {
        // An entry is left out when it was reversed, when its money moved through a processor's own feed
        // (whose records are the evidence), or when the owner once said it needs none.
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM (SELECT e.seq, e.entry_date, e.memo,
                          (SELECT COALESCE(SUM(l.amount_cents), 0) FROM journal_lines l JOIN accounts a ON a.id = l.account_id
                            WHERE l.entry_id = e.id AND l.amount_cents > 0 AND {NEEDS_DOCUMENT} = 1) AS amount_cents,
                          (SELECT COALESCE(group_concat(DISTINCT a.name), '') FROM journal_lines l JOIN accounts a ON a.id = l.account_id
                            WHERE l.entry_id = e.id AND l.amount_cents > 0 AND {NEEDS_DOCUMENT} = 1) AS accounts,
                          {BANK_WORDS} AS bank_description
                   FROM journal_entries e
                   LEFT JOIN bank_transactions t ON t.id = COALESCE(e.bank_transaction_id, (SELECT bm.bank_transaction_id FROM bank_matches bm WHERE bm.entry_id = e.id ORDER BY bm.bank_transaction_id LIMIT 1))
                   WHERE e.company_id = ?1 AND e.posted = 1 AND e.reverses_entry_id IS NULL AND e.entry_date BETWEEN ?2 AND ?3
                     AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
                     AND NOT EXISTS (SELECT 1 FROM document_waivers w WHERE w.entry_id = e.id AND w.removed_at IS NULL)
                     AND (t.id IS NULL OR (SELECT b.feed FROM bank_accounts b WHERE b.id = t.bank_account_id) = 'bank')
                     AND {evidence} = 0)
             WHERE amount_cents > 0 ORDER BY entry_date, seq",
            evidence = ENTRY_EVIDENCE.replace("{e}", "e.id")
        )))
        .bind(company_id)
        .bind(from.to_string())
        .bind(to.to_string())
        .fetch_all(&self.pool)
        .await?)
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
