//! Bank imports and rule-driven categorization.

use std::collections::HashSet;

use skutrix_books_core::bankcsv::{CsvOptions, ParsedRow};
use skutrix_books_core::sources;
use skutrix_books_core::ledger::EntryDraft;
use skutrix_books_core::money::format_cents;
use skutrix_books_core::platforms::PlatformRole;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::rules::best_match;
use skutrix_books_core::statements::{pair_lines, Listed};
use skutrix_books_core::{Actor, CoreError, ProposalKind};
use chrono::NaiveDate;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

use crate::journal::post_entry;
use crate::platforms::{note_tax, settle_lines};
use crate::proposals::{insert_proposal, mark_posted};
use crate::register::{months, MonthCount};
use crate::{now, BankTransaction, RegisterFilter, Store, StoreResult, SYSTEM_TOKEN_ID};

/// Bank transactions with their categorization status.
/// `?1` company, `?2` status filter or NULL, `?3` id filter or NULL, `?4` limit, `?5` bank account or NULL.
/// Each line's entry and status are worked out once, in `q`, and not again for every column made from them.
pub(crate) const BANK_TRANSACTIONS_SQL: &str = "WITH q AS MATERIALIZED (
        SELECT t.id, (SELECT b.ledger_account_id FROM bank_accounts b WHERE b.id = t.bank_account_id) AS ledger_account_id, t.company_id, t.bank_account_id, t.posted_date, t.amount_cents, t.description, t.external_id,
               p.id AS proposal_id, x.reason AS excluded_reason, COALESCE(m.entry_id, (SELECT MAX(x.id) FROM journal_entries x WHERE x.bank_transaction_id = t.id AND x.posted = 1 AND x.reverses_entry_id IS NULL AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = x.id AND r.posted = 1)), p.result_entry_id) AS entry_id, sd.details AS details,
               (SELECT COUNT(DISTINCT dl.document_id) FROM document_links dl WHERE dl.removed_at IS NULL
                   AND (dl.bank_transaction_id = t.id OR dl.entry_id = COALESCE(m.entry_id, (SELECT MAX(x.id) FROM journal_entries x WHERE x.bank_transaction_id = t.id AND x.posted = 1 AND x.reverses_entry_id IS NULL AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = x.id AND r.posted = 1)), p.result_entry_id))) AS documents,
               CASE WHEN m.entry_id IS NOT NULL THEN 'matched' WHEN p.id IS NULL AND x.bank_transaction_id IS NOT NULL THEN 'excluded' WHEN p.id IS NULL THEN 'uncategorized'
                    WHEN p.status = 'posted' THEN 'posted' ELSE 'pending' END AS status
        FROM bank_transactions t
        LEFT JOIN proposals p ON p.bank_transaction_id = t.id AND p.status IN ('proposed','escalated','posted')
        LEFT JOIN bank_matches m ON m.bank_transaction_id = t.id
        LEFT JOIN bank_exclusions x ON x.bank_transaction_id = t.id
        LEFT JOIN bank_line_details sd ON sd.bank_transaction_id = t.id
        WHERE t.company_id = ?1 AND (?3 IS NULL OR t.id = ?3) AND (?5 IS NULL OR t.bank_account_id = ?5))
     SELECT q.*,
        (SELECT w.amount_cents FROM line_taxes w WHERE w.bank_transaction_id = q.id AND w.role = 'taxes') AS collected_tax_cents,
        (SELECT e.memo FROM journal_entries e WHERE e.id = q.entry_id) AS entry_memo,
        CASE WHEN q.status = 'uncategorized' THEN (SELECT u.entry_id FROM bank_match_removals u WHERE u.bank_transaction_id = q.id ORDER BY u.id DESC LIMIT 1) END AS unlinked_entry_id,
        (SELECT NULLIF(ep.payee, '') FROM entry_payees ep WHERE ep.entry_id = q.entry_id ORDER BY ep.id DESC LIMIT 1) AS set_payee,
        (SELECT d.counterparty FROM document_links dl JOIN documents d ON d.id = dl.document_id
          WHERE dl.removed_at IS NULL AND d.counterparty <> '' AND (dl.entry_id = q.entry_id OR dl.bank_transaction_id = q.id) ORDER BY dl.id LIMIT 1) AS document_payee,
        CASE WHEN q.entry_id IS NOT NULL THEN
               (SELECT group_concat(label, '; ') FROM (SELECT DISTINCT a.code || ' ' || a.name AS label FROM journal_lines l JOIN accounts a ON a.id = l.account_id
                 WHERE l.entry_id = q.entry_id AND l.account_id <> q.ledger_account_id))
             ELSE
               (SELECT group_concat(label, '; ') FROM (SELECT DISTINCT a.code || ' ' || a.name AS label FROM proposals pp, json_each(pp.payload, '$.lines') j
                  JOIN accounts a ON a.id = json_extract(j.value, '$.account_id')
                 WHERE pp.id = q.proposal_id AND pp.kind = 'journal_entry' AND a.id <> q.ledger_account_id))
        END AS category
     FROM q WHERE ?2 IS NULL OR status = ?2
     ORDER BY posted_date DESC, id DESC LIMIT ?4";

/// One bank account's lines as its page shows them.
#[derive(Debug, Clone, Serialize)]
pub struct BankLines {
    /// How many lines the account has in each view, whatever the filter keeps.
    pub review: i64,
    pub posted: i64,
    pub excluded: i64,
    /// How many of the view's lines the filter kept, and their sum.
    pub shown_lines: i64,
    pub shown_total_cents: i64,
    /// The months of the lines the filter kept, newest first.
    pub months: Vec<MonthCount>,
    /// Newest first, from `skip` on. Cut to `limit`; `shown_lines` says how many there are.
    pub lines: Vec<BankTransaction>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportSummary {
    pub batch_id: i64,
    pub rows_in_file: i64,
    pub new_transactions: i64,
    pub duplicates_skipped: i64,
    /// Linked to entries that were already in the ledger, such as history brought over from another system.
    pub matched: i64,
    /// Posted automatically, by an approved rule or by the accounts chosen for a payment platform.
    pub auto_posted: i64,
    /// Lines of this account still waiting for someone to propose a category.
    pub uncategorized: i64,
}

/// How many of an account's lines nobody has dealt with.
async fn open_lines(conn: &mut sqlx::SqliteConnection, bank_account_id: i64) -> StoreResult<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM bank_transactions t WHERE t.bank_account_id = ?1 AND {} AND {}", crate::platforms::OPEN, crate::platforms::SETTLED_OR_LATE)))
        .bind(bank_account_id)
        .fetch_one(conn)
        .await?)
}

/// Books every uncategorized bank transaction that an active rule matches. An expense that still lacks its document is
/// only proposed. A line whose rule was turned down once is left for someone to categorize.
/// Returns how many entries were posted. Runs inside the caller's transaction.
/// Lines of a payment platform that has been set up follow the accounts chosen for it, not the rules.
pub(crate) async fn apply_rules(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<i64> {
    let rules: Vec<(i64, String, i64, String)> = sqlx::query_as(
        "SELECT r.id, r.pattern, r.account_id, r.memo FROM rules r JOIN accounts a ON a.id = r.account_id
         WHERE r.company_id = ?1 AND r.is_active = 1 AND a.is_active = 1 ORDER BY r.id",
    )
    .bind(company_id)
    .fetch_all(&mut *conn)
    .await?;
    if rules.is_empty() {
        return Ok(0);
    }
    let locked_through: Option<String> =
        sqlx::query_scalar("SELECT locked_through FROM companies WHERE id = ?1").bind(company_id).fetch_one(&mut *conn).await?;
    let pending: Vec<(i64, String, i64, String, i64)> = sqlx::query_as(
        "SELECT t.id, t.posted_date, t.amount_cents, t.description, b.ledger_account_id
         FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id
         WHERE t.company_id = ?1 AND NOT EXISTS (
               SELECT 1 FROM proposals p WHERE p.bank_transaction_id = t.id AND p.status IN ('proposed','escalated','posted'))
               AND NOT EXISTS (SELECT 1 FROM bank_matches m WHERE m.bank_transaction_id = t.id)
               AND NOT EXISTS (SELECT 1 FROM bank_exclusions x WHERE x.bank_transaction_id = t.id)
               AND NOT EXISTS (SELECT 1 FROM platform_settings s WHERE s.bank_account_id = t.bank_account_id)
               AND NOT EXISTS (SELECT 1 FROM proposals p WHERE p.bank_transaction_id = t.id AND p.origin_rule_id IS NOT NULL AND p.status IN ('rejected','withdrawn'))
         ORDER BY t.posted_date, t.id",
    )
    .bind(company_id)
    .fetch_all(&mut *conn)
    .await?;

    let of_invoices = crate::payments::unclear_deposits(conn, company_id).await?;

    let mut posted = 0;
    for (txn_id, date, amount, description, ledger_account) in pending {
        if of_invoices.contains(&txn_id) {
            continue;
        }
        let Some(index) = best_match(&description, rules.iter().map(|r| r.1.as_str())) else { continue };
        let (rule_id, pattern, account_id, rule_memo) = &rules[index];
        // Locked periods and self-referencing rules are left for a person or agent to handle.
        if locked_through.as_deref().is_some_and(|lock| date.as_str() <= lock) || *account_id == ledger_account {
            continue;
        }
        let entry_date = NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|e| CoreError::Invalid(format!("stored date: {e}")))?;
        let memo = if rule_memo.is_empty() { description.clone() } else { format!("{description} ({rule_memo})") };
        let draft = EntryDraft::for_bank_transaction(entry_date, memo, ledger_account, *account_id, amount);
        let payload = serde_json::to_value(&draft).expect("draft serializes");
        let rationale = format!("Matched rule #{rule_id} \"{pattern}\"");
        let proposal_id =
            insert_proposal(conn, company_id, ProposalKind::JournalEntry, &payload, &rationale, Some(txn_id), Some(*rule_id), SYSTEM_TOKEN_ID).await?;
        // The rule says what it is. An expense then waits for its document like any other.
        if crate::missing::proposal_waits(conn, proposal_id).await? {
            continue;
        }
        let entry_id = post_entry(conn, company_id, &draft, Some(proposal_id), Some(txn_id), SYSTEM_TOKEN_ID).await?;
        mark_posted(conn, proposal_id, SYSTEM_TOKEN_ID, "auto-posted by rule", Some(entry_id), None).await?;
        posted += 1;
    }
    Ok(posted)
}

/// Where a set of lines came from.
pub(crate) struct Batch<'a> {
    pub imported_by: i64,
    pub company_id: i64,
    pub bank_account_id: i64,
    pub filename: &'a str,
    pub sha256: &'a str,
    /// The statement they were read from, when it was one.
    pub document_id: Option<i64>,
    /// Lines the source held, those already in the books included.
    pub row_count: i64,
}

/// Stores the rows whose key is not known yet, then links and books what can be handled without a person.
pub(crate) async fn store_rows(conn: &mut SqliteConnection, batch: &Batch<'_>, rows: &[&ParsedRow]) -> StoreResult<ImportSummary> {
    let batch_id = sqlx::query(
        "INSERT INTO import_batches (company_id, bank_account_id, filename, file_sha256, row_count, new_count, duplicate_count, imported_by, imported_at, document_id)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, ?6, ?7, ?8)",
    )
    .bind(batch.company_id)
    .bind(batch.bank_account_id)
    .bind(batch.filename)
    .bind(batch.sha256)
    .bind(batch.row_count)
    .bind(batch.imported_by)
    .bind(now())
    .bind(batch.document_id)
    .execute(&mut *conn)
    .await?
    .last_insert_rowid();

    let mut new_count = 0i64;
    for row in rows {
        let inserted = sqlx::query(
            "INSERT INTO bank_transactions (company_id, bank_account_id, batch_id, dedup_key, external_id, posted_date, amount_cents, description, raw, kind)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (bank_account_id, dedup_key) DO NOTHING",
        )
        .bind(batch.company_id)
        .bind(batch.bank_account_id)
        .bind(batch_id)
        .bind(&row.dedup_key)
        .bind(&row.external_id)
        .bind(row.posted_date.format("%Y-%m-%d").to_string())
        .bind(row.amount_cents)
        .bind(&row.description)
        .bind(row.raw.to_string())
        .bind(row.kind.map(|k| k.as_str()))
        .execute(&mut *conn)
        .await?;
        if inserted.rows_affected() == 1 {
            new_count += 1;
            if let Some(tax) = row.collected_tax_cents.filter(|t| *t != 0) {
                note_tax(conn, inserted.last_insert_rowid(), tax, PlatformRole::Taxes).await?;
            }
        }
    }
    let duplicates = batch.row_count - new_count;
    sqlx::query("UPDATE import_batches SET new_count = ?1, duplicate_count = ?2 WHERE id = ?3").bind(new_count).bind(duplicates).bind(batch_id).execute(&mut *conn).await?;
    let (matched, auto_posted) = settle_lines(conn, batch.company_id).await?;
    let uncategorized = open_lines(conn, batch.bank_account_id).await?;
    Ok(ImportSummary { batch_id, rows_in_file: batch.row_count, new_transactions: new_count, duplicates_skipped: duplicates, matched, auto_posted, uncategorized })
}

/// Which rows of an export are lines the books already took from a statement. Such a line has no number of the bank's, so it
/// is told by amount and day, and only among the lines of the statement whose period the row falls in: the statement lists
/// everything in its period, and a row from outside it is another line.
async fn lines_from_statements(conn: &mut SqliteConnection, bank_account_id: i64, rows: &[ParsedRow]) -> StoreResult<HashSet<usize>> {
    let lines: Vec<(i64, String, String, String, String, i64, String)> = sqlx::query_as(
        "SELECT s.document_id, s.period_start, s.period_end, t.posted_date, d.statement_date, t.amount_cents, t.description
         FROM bank_transactions t JOIN import_batches b ON b.id = t.batch_id JOIN bank_line_details d ON d.bank_transaction_id = t.id
         JOIN statement_reconciliations s ON s.document_id = b.document_id
         WHERE t.bank_account_id = ?1 AND t.external_id IS NULL ORDER BY s.period_start, t.id",
    )
    .bind(bank_account_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut found = HashSet::new();
    if lines.is_empty() {
        return Ok(found);
    }
    let known: HashSet<String> = sqlx::query_scalar("SELECT dedup_key FROM bank_transactions WHERE bank_account_id = ?1").bind(bank_account_id).fetch_all(&mut *conn).await?.into_iter().collect();
    for statement in lines.chunk_by(|a, b| a.0 == b.0) {
        let (start, end) = (day(&statement[0].1)?, day(&statement[0].2)?);
        let mut theirs = Vec::with_capacity(statement.len());
        for (_, _, _, posted, printed, amount_cents, text) in statement {
            theirs.push(Listed { date: day(posted)?, other_date: Some(day(printed)?), amount_cents: *amount_cents, text: text.clone() });
        }
        let within: Vec<usize> = (0..rows.len())
            .filter(|i| {
                let row = &rows[*i];
                let printed_early = theirs.iter().any(|l| l.other_date == Some(row.posted_date) && l.amount_cents == row.amount_cents);
                !found.contains(i) && !known.contains(&row.dedup_key) && ((row.posted_date >= start && row.posted_date <= end) || printed_early)
            })
            .collect();
        let ours: Vec<Listed> = within.iter().map(|i| Listed { date: rows[*i].posted_date, other_date: None, amount_cents: rows[*i].amount_cents, text: rows[*i].description.clone() }).collect();
        let pairing = pair_lines(&ours, &theirs);
        if let Some(i) = pairing.unclear.first() {
            return Err(CoreError::Invalid(format!(
                "the line of {} on {} could be any of several lines of that amount that the statement for {start} to {end} brought in, so nothing was imported. Import a file without that line, or one that starts after {end}",
                format_cents(ours[*i].amount_cents),
                ours[*i].date
            ))
            .into());
        }
        found.extend(within.iter().zip(&pairing.paired).filter(|(_, p)| p.is_some()).map(|(i, _)| *i));
    }
    Ok(found)
}

fn day(stored: &str) -> StoreResult<NaiveDate> {
    NaiveDate::parse_from_str(stored, "%Y-%m-%d").map_err(|e| CoreError::Invalid(format!("stored date: {e}")).into())
}

impl Store {
    /// Imports a bank CSV. Rows already imported are skipped, so overlapping
    /// exports are safe. Rule-matched rows are posted; the rest wait for a proposal.
    pub async fn import_bank_csv(
        &self,
        actor: &Actor,
        company_id: i64,
        bank_account_id: i64,
        filename: &str,
        csv_text: &str,
        options: &CsvOptions,
    ) -> StoreResult<ImportSummary> {
        ensure(actor, Action::Propose)?;
        let feed = self.feed_of(company_id, bank_account_id).await?;
        let name: String = sqlx::query_scalar("SELECT name FROM bank_accounts WHERE id = ?1").bind(bank_account_id).fetch_one(&self.pool).await?;
        let (start, settings) = self.platform_reading(company_id, bank_account_id).await?;
        let mut rows = sources::read_file(feed, &name, csv_text, &CsvOptions { settings, ..options.clone() })?;
        rows.retain(|r| start.is_none_or(|start| r.posted_date >= start));
        self.set_aside_known_taxes(bank_account_id, &mut rows).await?;

        let sha256 = hex::encode(Sha256::digest(csv_text.as_bytes()));
        self.import_rows(actor.token_id, company_id, bank_account_id, filename, &sha256, &rows).await
    }

    /// Imports lines an API connector pulled for an account. `label` says where
    /// they came from, in place of a file name. The caller answers for the rows
    /// being of the account's feed.
    pub async fn import_synced_rows(&self, actor: &Actor, company_id: i64, bank_account_id: i64, label: &str, rows: &[ParsedRow]) -> StoreResult<ImportSummary> {
        ensure(actor, Action::Propose)?;
        self.feed_of(company_id, bank_account_id).await?;
        // A sync re-reads the last few days, so most rows are usually known. Keep only the new
        // ones, and leave no import record behind when there are none.
        let mut rows = rows.to_vec();
        self.set_aside_known_taxes(bank_account_id, &mut rows).await?;
        let known: std::collections::HashSet<String> =
            sqlx::query_scalar("SELECT dedup_key FROM bank_transactions WHERE bank_account_id = ?1").bind(bank_account_id).fetch_all(&self.pool).await?.into_iter().collect();
        let (start, _) = self.platform_reading(company_id, bank_account_id).await?;
        let wanted: Vec<&ParsedRow> = rows.iter().filter(|r| start.is_none_or(|start| r.posted_date >= start)).collect();
        let fresh: Vec<ParsedRow> = wanted.iter().filter(|r| !known.contains(&r.dedup_key)).map(|r| (*r).clone()).collect();
        let already = (wanted.len() - fresh.len()) as i64;
        if fresh.is_empty() {
            // Nothing new, but lines from earlier syncs may now have an entry to be linked to.
            let (matched, auto_posted, uncategorized) = {
                let _guard = self.write.lock().await;
                let mut tx = self.begin_write().await?;
                let (matched, auto_posted) = settle_lines(&mut tx, company_id).await?;
                let open = open_lines(&mut tx, bank_account_id).await?;
                tx.commit().await?;
                (matched, auto_posted, open)
            };
            return Ok(ImportSummary { batch_id: 0, rows_in_file: already, new_transactions: 0, duplicates_skipped: already, matched, auto_posted, uncategorized });
        }
        let mut hasher = Sha256::new();
        for row in &fresh {
            hasher.update(row.dedup_key.as_bytes());
        }
        let mut summary = self.import_rows(actor.token_id, company_id, bank_account_id, label, &hex::encode(hasher.finalize()), &fresh).await?;
        summary.rows_in_file += already;
        summary.duplicates_skipped += already;
        Ok(summary)
    }

    /// Stores rows that are new, then links and books what can be handled without a person.
    async fn import_rows(&self, imported_by: i64, company_id: i64, bank_account_id: i64, filename: &str, sha256: &str, rows: &[ParsedRow]) -> StoreResult<ImportSummary> {
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        let from_statement = lines_from_statements(&mut tx, bank_account_id, rows).await?;
        let new: Vec<&ParsedRow> = rows.iter().enumerate().filter(|(i, _)| !from_statement.contains(i)).map(|(_, r)| r).collect();
        let batch = Batch { imported_by, company_id, bank_account_id, filename, sha256, document_id: None, row_count: rows.len() as i64 };
        let summary = store_rows(&mut tx, &batch, &new).await?;
        tx.commit().await?;
        Ok(summary)
    }

    /// `status` is `uncategorized`, `pending`, `posted`, or `matched`.
    pub async fn bank_transactions(&self, company_id: i64, status: Option<&str>, limit: i64) -> StoreResult<Vec<BankTransaction>> {
        self.bank_transactions_of(company_id, None, status, limit).await
    }

    /// As `bank_transactions`, for one bank account when `bank_account_id` is given.
    pub async fn bank_transactions_of(
        &self,
        company_id: i64,
        bank_account_id: Option<i64>,
        status: Option<&str>,
        limit: i64,
    ) -> StoreResult<Vec<BankTransaction>> {
        if let Some(s) = status {
            if !["uncategorized", "pending", "posted", "matched", "excluded"].contains(&s) {
                return Err(CoreError::Invalid(format!("unknown status {s:?}; use uncategorized, pending, posted, matched, or excluded")).into());
            }
        }
        let lines: Vec<BankTransaction> = sqlx::query_as(BANK_TRANSACTIONS_SQL)
            .bind(company_id)
            .bind(status)
            .bind(None::<i64>)
            .bind(limit)
            .bind(bank_account_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(lines.into_iter().map(BankTransaction::named).collect())
    }

    /// One bank account's lines in a view, narrowed by the filter: `review` for what is not in the books yet,
    /// `posted` for what is, `excluded` for what the owner keeps out.
    pub async fn bank_lines(&self, company_id: i64, bank_account_id: i64, view: &str, filter: &RegisterFilter, limit: i64) -> StoreResult<BankLines> {
        let view_of = |status: &str| match status {
            "uncategorized" | "pending" => "review",
            "excluded" => "excluded",
            _ => "posted",
        };
        if !["review", "posted", "excluded"].contains(&view) {
            return Err(CoreError::Invalid(format!("unknown view {view:?}; use review, posted, or excluded")).into());
        }
        let narrow = filter.narrow()?;
        let mut lines = self.bank_transactions_of(company_id, Some(bank_account_id), None, -1).await?;
        let count = |v: &str| lines.iter().filter(|t| view_of(&t.status) == v).count() as i64;
        let (review, posted, excluded) = (count("review"), count("posted"), count("excluded"));
        lines.retain(|t| {
            let text = [t.name.as_str(), &t.payee, &t.description, t.details.as_deref().unwrap_or(""), t.category.as_deref().unwrap_or("")].join(" ");
            view_of(&t.status) == view && narrow.keeps(&t.posted_date, &[t.amount_cents], &text)
        });
        let (shown_lines, shown_total_cents) = (lines.len() as i64, lines.iter().map(|t| t.amount_cents).sum());
        let months = months(lines.iter().map(|t| t.posted_date.as_str()));
        Ok(BankLines { review, posted, excluded, shown_lines, shown_total_cents, months, lines: narrow.part(lines, limit) })
    }

    /// Keeps a line out of the books, or with `reason: None` puts it back for categorizing.
    /// Only a line that is neither booked nor in review can be excluded. The owner decides this.
    pub async fn exclude_bank_transaction(&self, actor: &skutrix_books_core::Actor, company_id: i64, id: i64, reason: Option<&str>) -> StoreResult<BankTransaction> {
        skutrix_books_core::policy::ensure(actor, skutrix_books_core::policy::Action::Administer)?;
        let Some(line) = self.bank_transaction(company_id, id).await? else { return crate::not_found(format!("bank transaction {id}")) };
        let _guard = self.write.lock().await;
        match reason.map(str::trim) {
            Some("") => return Err(CoreError::Invalid("say why the line is kept out of the books, such as that it is a duplicate".into()).into()),
            Some(reason) => {
                if line.status != "uncategorized" {
                    return Err(CoreError::Invalid("only a line that is not yet booked or in review can be excluded".into()).into());
                }
                sqlx::query("INSERT INTO bank_exclusions (bank_transaction_id, reason, excluded_by, excluded_at) VALUES (?1, ?2, ?3, ?4)")
                    .bind(id)
                    .bind(reason)
                    .bind(actor.token_id)
                    .bind(now())
                    .execute(&self.pool)
                    .await?;
            }
            None => {
                sqlx::query("DELETE FROM bank_exclusions WHERE bank_transaction_id = ?1").bind(id).execute(&self.pool).await?;
            }
        }
        drop(_guard);
        Ok(self.bank_transaction(company_id, id).await?.expect("the line was just read"))
    }

    pub(crate) async fn bank_transaction(&self, company_id: i64, id: i64) -> StoreResult<Option<BankTransaction>> {
        Ok(sqlx::query_as::<_, BankTransaction>(BANK_TRANSACTIONS_SQL)
            .bind(company_id)
            .bind(None::<String>)
            .bind(id)
            .bind(1i64)
            .bind(None::<i64>)
            .fetch_optional(&self.pool)
            .await?
            .map(BankTransaction::named))
    }
}
