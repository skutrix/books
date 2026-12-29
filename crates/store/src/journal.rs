//! Posting to and reading from the ledger.

use skutrix_books_core::ledger::{entry_hash, EntryDraft, LineDraft, GENESIS_HASH};
use skutrix_books_core::reports::{self, AccountTotal, BalanceSheet, ProfitAndLoss, ReportPeriods};
use skutrix_books_core::AccountType;
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::SqliteConnection;

use crate::register::{months, MonthCount, RegisterFilter};
use crate::{not_found, now, JournalEntry, JournalLine, Store, StoreResult, TrialBalanceRow};

#[derive(Debug, Clone, Serialize)]
pub struct ChainReport {
    pub entries: i64,
    pub ok: bool,
    pub problem: Option<String>,
}

/// Writes an entry and posts it. Must run inside the caller's transaction.
pub(crate) async fn post_entry(
    conn: &mut SqliteConnection,
    company_id: i64,
    draft: &EntryDraft,
    proposal_id: Option<i64>,
    bank_transaction_id: Option<i64>,
    actor_id: i64,
) -> StoreResult<i64> {
    post_entry_linked(conn, company_id, draft, proposal_id, bank_transaction_id, None, None, actor_id).await
}

/// As `post_entry`, optionally recording the entry this one cancels.
pub(crate) async fn post_entry_reversing(
    conn: &mut SqliteConnection,
    company_id: i64,
    draft: &EntryDraft,
    proposal_id: Option<i64>,
    bank_transaction_id: Option<i64>,
    reverses_entry_id: Option<i64>,
    actor_id: i64,
) -> StoreResult<i64> {
    post_entry_linked(conn, company_id, draft, proposal_id, bank_transaction_id, reverses_entry_id, None, actor_id).await
}

/// As `post_entry`, optionally recording the entry this one cancels or the entry it replaces.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_entry_linked(
    conn: &mut SqliteConnection,
    company_id: i64,
    draft: &EntryDraft,
    proposal_id: Option<i64>,
    bank_transaction_id: Option<i64>,
    reverses_entry_id: Option<i64>,
    corrects_entry_id: Option<i64>,
    actor_id: i64,
) -> StoreResult<i64> {
    draft.validate()?;
    let entry_id = sqlx::query(
        "INSERT INTO journal_entries (company_id, entry_date, memo, proposal_id, bank_transaction_id, reverses_entry_id, corrects_entry_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(company_id)
    .bind(draft.entry_date.format("%Y-%m-%d").to_string())
    .bind(&draft.memo)
    .bind(proposal_id)
    .bind(bank_transaction_id)
    .bind(reverses_entry_id)
    .bind(corrects_entry_id)
    .execute(&mut *conn)
    .await?
    .last_insert_rowid();

    for (i, line) in draft.lines.iter().enumerate() {
        sqlx::query("INSERT INTO journal_lines (entry_id, line_no, account_id, amount_cents, memo) VALUES (?1, ?2, ?3, ?4, ?5)")
            .bind(entry_id)
            .bind(i as i64 + 1)
            .bind(line.account_id)
            .bind(line.amount_cents)
            .bind(&line.memo)
            .execute(&mut *conn)
            .await?;
    }

    let last: Option<(i64, String)> =
        sqlx::query_as("SELECT seq, hash FROM journal_entries WHERE company_id = ?1 AND posted = 1 ORDER BY seq DESC LIMIT 1")
            .bind(company_id)
            .fetch_optional(&mut *conn)
            .await?;
    let (seq, prev_hash) = match last {
        Some((seq, hash)) => (seq + 1, hash),
        None => (1, GENESIS_HASH.to_string()),
    };
    let hash = entry_hash(&prev_hash, company_id, seq, draft);
    sqlx::query("UPDATE journal_entries SET posted = 1, seq = ?1, prev_hash = ?2, hash = ?3, posted_at = ?4, posted_by = ?5 WHERE id = ?6")
        .bind(seq)
        .bind(prev_hash)
        .bind(hash)
        .bind(now())
        .bind(actor_id)
        .bind(entry_id)
        .execute(&mut *conn)
        .await?;
    Ok(entry_id)
}

const LINES_SQL: &str = "SELECT l.entry_id, l.line_no, l.account_id, a.code AS account_code, a.name AS account_name, l.amount_cents, l.memo
     FROM journal_lines l JOIN accounts a ON a.id = l.account_id WHERE l.entry_id = ?1 ORDER BY l.line_no";

/// A posted entry with what refers to it: the entry that reverses it and its evidence.
fn entry_select() -> String {
    format!(
        "SELECT e.*, (SELECT r.id FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1) AS reversed_by_entry_id,
                (SELECT c.id FROM journal_entries c WHERE c.corrects_entry_id = e.id AND c.posted = 1) AS corrected_by_entry_id,
                {} AS documents FROM journal_entries e",
        crate::documents::ENTRY_EVIDENCE.replace("{e}", "e.id")
    )
}

/// Posted entries as the Journal page shows them.
#[derive(Debug, Clone, Serialize)]
pub struct JournalPage {
    /// How many entries there are in all, and how many the filter kept.
    pub all_entries: i64,
    pub shown_entries: i64,
    /// The months of the entries the filter kept, newest first.
    pub months: Vec<MonthCount>,
    /// Newest day first, from `skip` on. Cut to `limit`; `shown_entries` says how many there are.
    pub entries: Vec<JournalEntry>,
}

impl Store {
    /// Posted entries narrowed by the filter, whose words are looked for in the number, the memo, and the
    /// accounts and memos of the lines. `account_id` narrows to entries touching that account.
    pub async fn journal_page(&self, company_id: i64, account_id: Option<i64>, filter: &RegisterFilter, limit: i64) -> StoreResult<JournalPage> {
        let narrow = filter.narrow()?;
        // Every line first, light enough to look through them all; the entries on the page are then read in full.
        let lines: Vec<(i64, i64, String, String, i64, i64, String)> = sqlx::query_as(
            "SELECT e.id, e.seq, e.entry_date, e.memo, l.account_id, l.amount_cents, a.code || ' ' || a.name || ' ' || l.memo
             FROM journal_entries e JOIN journal_lines l ON l.entry_id = e.id JOIN accounts a ON a.id = l.account_id
             WHERE e.company_id = ?1 AND e.posted = 1 ORDER BY e.entry_date DESC, e.seq DESC, l.line_no",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let (mut all_entries, mut kept) = (0, Vec::new());
        for entry in lines.chunk_by(|a, b| a.0 == b.0) {
            all_entries += 1;
            let (id, seq, day, memo, ..) = &entry[0];
            let amounts: Vec<i64> = entry.iter().map(|l| l.5).collect();
            let text = entry.iter().fold(format!("#{seq} {memo}"), |text, l| format!("{text} {}", l.6));
            if account_id.is_none_or(|account| entry.iter().any(|l| l.4 == account)) && narrow.keeps(day, &amounts, &text) {
                kept.push((*id, day.as_str()));
            }
        }
        let shown_entries = kept.len() as i64;
        let months = months(kept.iter().map(|(_, day)| *day));
        let part: Vec<i64> = narrow.part(kept, limit).into_iter().map(|(id, _)| id).collect();
        let mut entries: Vec<JournalEntry> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{} WHERE e.id IN (SELECT value FROM json_each(?1)) ORDER BY e.entry_date DESC, e.seq DESC", entry_select())))
                .bind(serde_json::to_string(&part).expect("ids serialize"))
                .fetch_all(&self.pool)
                .await?;
        self.attach_lines(&mut entries).await?;
        Ok(JournalPage { all_entries, shown_entries, months, entries })
    }

    /// Posted entries, newest first. `account_id` narrows to entries touching that account.
    pub async fn journal(&self, company_id: i64, account_id: Option<i64>, limit: i64) -> StoreResult<Vec<JournalEntry>> {
        let mut entries: Vec<JournalEntry> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{ENTRY_SELECT}
             WHERE e.company_id = ?1 AND e.posted = 1
               AND (?2 IS NULL OR EXISTS (SELECT 1 FROM journal_lines l WHERE l.entry_id = e.id AND l.account_id = ?2))
             ORDER BY e.seq DESC LIMIT ?3",
            ENTRY_SELECT = entry_select()
        )))
        .bind(company_id)
        .bind(account_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        self.attach_lines(&mut entries).await?;
        Ok(entries)
    }

    pub async fn journal_entry(&self, id: i64) -> StoreResult<JournalEntry> {
        let entry: Option<JournalEntry> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{} WHERE e.id = ?1 AND e.posted = 1", entry_select())))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(entry) = entry else { return not_found(format!("journal entry {id}")) };
        let mut entries = vec![entry];
        self.attach_lines(&mut entries).await?;
        Ok(entries.remove(0))
    }

    async fn attach_lines(&self, entries: &mut [JournalEntry]) -> StoreResult<()> {
        for entry in entries.iter_mut() {
            entry.lines = sqlx::query_as::<_, JournalLine>(LINES_SQL).bind(entry.id).fetch_all(&self.pool).await?;
        }
        Ok(())
    }

    /// Balance of every account from posted entries dated on or before `as_of`.
    pub async fn trial_balance(&self, company_id: i64, as_of: Option<NaiveDate>) -> StoreResult<Vec<TrialBalanceRow>> {
        Ok(sqlx::query_as(
            "SELECT a.id AS account_id, a.code, a.name, a.type,
                    COALESCE((SELECT SUM(l.amount_cents) FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id
                              WHERE l.account_id = a.id AND e.posted = 1 AND (?2 IS NULL OR e.entry_date <= ?2)), 0) AS balance_cents
             FROM accounts a WHERE a.company_id = ?1 ORDER BY a.code",
        )
        .bind(company_id)
        .bind(as_of.map(|d| d.format("%Y-%m-%d").to_string()))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Each account's total from posted entries dated within the given bounds, either of which may be open.
    async fn account_totals(&self, company_id: i64, from: Option<NaiveDate>, to: Option<NaiveDate>) -> StoreResult<Vec<AccountTotal>> {
        let day = |d: Option<NaiveDate>| d.map(|d| d.format("%Y-%m-%d").to_string());
        let rows: Vec<(i64, String, String, String, i64)> = sqlx::query_as(
            "SELECT a.id, a.code, a.name, a.type,
                    COALESCE((SELECT SUM(l.amount_cents) FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id
                              WHERE l.account_id = a.id AND e.posted = 1
                                AND (?2 IS NULL OR e.entry_date >= ?2) AND (?3 IS NULL OR e.entry_date <= ?3)), 0)
             FROM accounts a WHERE a.company_id = ?1 ORDER BY a.code",
        )
        .bind(company_id)
        .bind(day(from))
        .bind(day(to))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(account_id, code, name, kind, cents)| Some(AccountTotal { account_id, code, name, kind: AccountType::parse(&kind)?, cents }))
            .collect())
    }

    /// Income and expenses for entries dated from `from` through `to`. Either bound may be left open.
    pub async fn profit_and_loss(&self, company_id: i64, from: Option<NaiveDate>, to: Option<NaiveDate>) -> StoreResult<ProfitAndLoss> {
        self.company(company_id).await?;
        if let (Some(from), Some(to)) = (from, to) {
            if from > to {
                return Err(skutrix_books_core::CoreError::Invalid("the period's start date is after its end date".into()).into());
            }
        }
        Ok(reports::profit_and_loss(from, to, &self.account_totals(company_id, from, to).await?))
    }

    /// The usual periods for a report made on `today`, by the company's fiscal year.
    pub async fn report_periods(&self, company_id: i64, today: NaiveDate) -> StoreResult<ReportPeriods> {
        Ok(reports::periods(today, self.company(company_id).await?.fiscal_year_end_month as u32))
    }

    /// What the company owns and owes at the end of `as_of`.
    pub async fn balance_sheet(&self, company_id: i64, as_of: NaiveDate) -> StoreResult<BalanceSheet> {
        let year_start = reports::year_start(as_of, self.company(company_id).await?.fiscal_year_end_month as u32);
        let balances = self.account_totals(company_id, None, Some(as_of)).await?;
        let year_to_date = self.account_totals(company_id, Some(year_start), Some(as_of)).await?;
        Ok(reports::balance_sheet(as_of, year_start, &balances, &year_to_date))
    }

    /// Recomputes the hash chain over the whole journal.
    pub async fn verify_chain(&self, company_id: i64) -> StoreResult<ChainReport> {
        let mut entries: Vec<JournalEntry> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{} WHERE e.company_id = ?1 AND e.posted = 1 ORDER BY e.seq ASC", entry_select())))
                .bind(company_id)
                .fetch_all(&self.pool)
                .await?;
        self.attach_lines(&mut entries).await?;
        let mut prev = GENESIS_HASH.to_string();
        let mut problem = None;
        for (i, entry) in entries.iter().enumerate() {
            let expected_seq = i as i64 + 1;
            let draft = EntryDraft {
                entry_date: NaiveDate::parse_from_str(&entry.entry_date, "%Y-%m-%d").unwrap_or_default(),
                memo: entry.memo.clone(),
                lines: entry
                    .lines
                    .iter()
                    .map(|l| LineDraft { account_id: l.account_id, amount_cents: l.amount_cents, memo: l.memo.clone() })
                    .collect(),
            };
            if entry.seq != expected_seq {
                problem = Some(format!("expected entry #{expected_seq} but found #{}: an entry is missing", entry.seq));
            } else if entry.prev_hash != prev {
                problem = Some(format!("entry #{} does not link to the entry before it", entry.seq));
            } else if entry.hash != entry_hash(&prev, company_id, entry.seq, &draft) {
                problem = Some(format!("entry #{} has been altered since it was posted", entry.seq));
            }
            if problem.is_some() {
                break;
            }
            prev = entry.hash.clone();
        }
        Ok(ChainReport { entries: entries.len() as i64, ok: problem.is_none(), problem })
    }
}
