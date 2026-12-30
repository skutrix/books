//! Linking bank lines to entries already in the ledger, and checking the
//! books against a statement balance.

use std::collections::HashMap;

use skutrix_books_core::money::format_cents;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError, LineKind};
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};

use crate::opening::OPENING_ENTRIES;
use crate::{not_found, now, BankTransaction, Store, StoreError, StoreResult, SYSTEM_TOKEN_ID};

/// A line and an entry this many days apart or fewer are linked without being asked, when nothing else fits either.
const AUTO_MATCH_DAYS: i64 = 3;
/// The furthest apart a line and an entry can be and still be linked by hand.
pub const MATCH_WINDOW_DAYS: i64 = 10;

/// A posted entry that moves money through an imported account's ledger account.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct AccountEntry {
    pub(crate) id: i64,
    pub(crate) seq: i64,
    pub(crate) entry_date: String,
    pub(crate) memo: String,
    /// Net movement on the ledger account, positive for money in.
    pub(crate) amount_cents: i64,
    /// Date of the bank line this entry is linked to, if any. For opening balances, their own date.
    pub(crate) bank_date: Option<String>,
    /// Reversed entries and their reversals cancel out and are never linked to a bank line.
    pub(crate) reversed: bool,
    other_accounts: Option<String>,
    /// The money moves between two imported accounts.
    transfer: bool,
}

/// `?1` ledger account, `?2` bank account.
/// Opening balances have no line at the bank, but the bank had that money on their day.
fn account_entries_sql() -> String {
    format!("SELECT e.id, e.seq, e.entry_date, e.memo, SUM(l.amount_cents) AS amount_cents,
        COALESCE((SELECT t.posted_date FROM bank_transactions t
          WHERE t.bank_account_id = ?2
            AND (t.id = e.bank_transaction_id
                 OR t.id = (SELECT m.bank_transaction_id FROM bank_matches m WHERE m.entry_id = e.id AND m.bank_account_id = ?2))),
                 CASE WHEN e.id IN {OPENING_ENTRIES} THEN e.entry_date END) AS bank_date,
        (e.reverses_entry_id IS NOT NULL
         OR EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)) AS reversed,
        (SELECT group_concat(a.code || ' ' || a.name, ', ') FROM journal_lines o JOIN accounts a ON a.id = o.account_id
          WHERE o.entry_id = e.id AND o.account_id <> ?1) AS other_accounts,
        EXISTS (SELECT 1 FROM journal_lines o JOIN bank_accounts b ON b.ledger_account_id = o.account_id WHERE o.entry_id = e.id AND o.account_id <> ?1) AS transfer
     FROM journal_entries e JOIN journal_lines l ON l.entry_id = e.id
     WHERE e.posted = 1 AND l.account_id = ?1
     GROUP BY e.id HAVING SUM(l.amount_cents) <> 0
     ORDER BY e.entry_date, e.seq")
}

pub(crate) async fn account_entries(conn: &mut SqliteConnection, ledger_account_id: i64, bank_account_id: i64) -> StoreResult<Vec<AccountEntry>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(account_entries_sql())).bind(ledger_account_id).bind(bank_account_id).fetch_all(&mut *conn).await?)
}

fn day(text: &str) -> StoreResult<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|e| CoreError::Invalid(format!("stored date {text:?}: {e}")).into())
}

fn days_apart(a: &str, b: &str) -> StoreResult<i64> {
    Ok((day(a)? - day(b)?).num_days().abs())
}

pub(crate) async fn ledger_account_of(conn: &mut SqliteConnection, bank_account_id: i64) -> StoreResult<(i64, i64)> {
    let row: Option<(i64, i64)> = sqlx::query_as("SELECT company_id, ledger_account_id FROM bank_accounts WHERE id = ?1")
        .bind(bank_account_id)
        .fetch_optional(&mut *conn)
        .await?;
    match row {
        Some(found) => Ok(found),
        None => not_found(format!("bank account {bank_account_id}")),
    }
}

/// Lines of this account that have neither a live proposal nor a match: (id, date, amount, kind).
async fn open_lines(conn: &mut SqliteConnection, bank_account_id: i64) -> StoreResult<Vec<(i64, String, i64, Option<String>)>> {
    Ok(sqlx::query_as(
        "SELECT t.id, t.posted_date, t.amount_cents, t.kind FROM bank_transactions t
         WHERE t.bank_account_id = ?1
           AND NOT EXISTS (SELECT 1 FROM proposals p WHERE p.bank_transaction_id = t.id AND p.status IN ('proposed','escalated','posted'))
           AND NOT EXISTS (SELECT 1 FROM bank_matches m WHERE m.bank_transaction_id = t.id)
               AND NOT EXISTS (SELECT 1 FROM bank_exclusions x WHERE x.bank_transaction_id = t.id)
         ORDER BY t.posted_date, t.id",
    )
    .bind(bank_account_id)
    .fetch_all(&mut *conn)
    .await?)
}

async fn insert_match(conn: &mut SqliteConnection, txn_id: i64, entry_id: i64, bank_account_id: i64, by: i64, note: &str) -> StoreResult<()> {
    sqlx::query("INSERT INTO bank_matches (bank_transaction_id, entry_id, bank_account_id, matched_by, matched_at, note) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
        .bind(txn_id)
        .bind(entry_id)
        .bind(bank_account_id)
        .bind(by)
        .bind(now())
        .bind(note)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Takes an entry that is about to be reversed off the bank lines linked to it, so that they can be booked again.
/// The removed links are kept on record.
pub(crate) async fn unlink_entry(conn: &mut SqliteConnection, actor: &Actor, entry_id: i64) -> StoreResult<()> {
    sqlx::query(
        "INSERT INTO bank_match_removals (bank_transaction_id, entry_id, note, removed_by, removed_at)
         SELECT bank_transaction_id, entry_id, note, ?2, ?3 FROM bank_matches WHERE entry_id = ?1",
    )
    .bind(entry_id)
    .bind(actor.token_id)
    .bind(now())
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM bank_matches WHERE entry_id = ?1").bind(entry_id).execute(conn).await?;
    Ok(())
}

/// Whether a line of this kind can be the same money as an entry: on a payment platform a payout is a
/// transfer to the bank and a sale, fee, refund or tax never is, however equal the amounts.
fn same_sort(kind: Option<&str>, transfer: bool) -> bool {
    match kind.and_then(LineKind::parse) {
        Some(LineKind::Payout) => transfer,
        Some(LineKind::Sale | LineKind::Refund | LineKind::Fee | LineKind::Tax | LineKind::WithheldTax) => !transfer,
        Some(LineKind::Adjustment) | None => true,
    }
}

/// Links open bank lines to entries already in the ledger when the pairing is
/// beyond doubt: same amount, a few days apart at most, and nothing else could
/// take either one's place. Returns how many lines were linked.
pub(crate) async fn auto_match(conn: &mut SqliteConnection, bank_account_id: i64) -> StoreResult<i64> {
    let (_, ledger_account) = ledger_account_of(conn, bank_account_id).await?;
    let lines = open_lines(conn, bank_account_id).await?;
    if lines.is_empty() {
        return Ok(0);
    }
    let entries: Vec<AccountEntry> =
        account_entries(conn, ledger_account, bank_account_id).await?.into_iter().filter(|e| e.bank_date.is_none() && !e.reversed).collect();

    // Pair what agrees on the exact day first, then widen a day at a time. Two
    // equal sales on consecutive days then go to their own days' entries
    // instead of being held back because each could be either.
    let mut pairs: Vec<(i64, i64)> = Vec::new();
    let mut line_taken = vec![false; lines.len()];
    let mut entry_taken = vec![false; entries.len()];
    for window in 0..=AUTO_MATCH_DAYS {
        // For every open line, the open entries it could be.
        let mut partners: Vec<Vec<usize>> = Vec::with_capacity(lines.len());
        for (l, line) in lines.iter().enumerate() {
            let mut fitting = Vec::new();
            if !line_taken[l] {
                for (e, entry) in entries.iter().enumerate() {
                    if !entry_taken[e] && line.2 == entry.amount_cents && same_sort(line.3.as_deref(), entry.transfer) && days_apart(&line.1, &entry.entry_date)? <= window {
                        fitting.push(e);
                    }
                }
            }
            partners.push(fitting);
        }
        // Lines that could be exactly the same entries form a group. A group is
        // settled when it has as many lines as entries and no line outside it
        // could be one of those entries. A group of several, such as two equal
        // charges, must also share one date, so that the pairing cannot matter.
        let mut groups: HashMap<&[usize], Vec<usize>> = HashMap::new();
        for (index, fitting) in partners.iter().enumerate() {
            if !fitting.is_empty() {
                groups.entry(fitting.as_slice()).or_default().push(index);
            }
        }
        let mut settled = Vec::new();
        for (fitting, group) in groups {
            let contested = partners.iter().enumerate().any(|(i, other)| !group.contains(&i) && other.iter().any(|e| fitting.contains(e)));
            let same_day = group.iter().all(|i| lines[*i].1 == lines[group[0]].1)
                && fitting.iter().all(|e| entries[*e].entry_date == entries[fitting[0]].entry_date);
            if group.len() == fitting.len() && !contested && (group.len() == 1 || same_day) {
                settled.extend(group.iter().copied().zip(fitting.iter().copied()));
            }
        }
        for (l, e) in settled {
            line_taken[l] = true;
            entry_taken[e] = true;
            pairs.push((lines[l].0, entries[e].id));
        }
    }
    pairs.sort();
    for (txn_id, entry_id) in &pairs {
        insert_match(conn, *txn_id, *entry_id, bank_account_id, SYSTEM_TOKEN_ID, "Linked on import: same amount and date, and nothing else fits").await?;
    }
    Ok(pairs.len() as i64)
}

/// Runs `auto_match` for every imported account of a company. A transfer
/// between two of them is booked from one side's line and then linked to the
/// other side's line here, whichever file came first.
pub(crate) async fn auto_match_company(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<i64> {
    let accounts: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM bank_accounts WHERE company_id = ?1 ORDER BY id").bind(company_id).fetch_all(&mut *conn).await?;
    let mut linked = 0;
    for bank_account_id in accounts {
        linked += auto_match(conn, bank_account_id).await?;
    }
    Ok(linked)
}

/// An entry a bank line could be linked to.
#[derive(Debug, Clone, Serialize)]
pub struct MatchCandidate {
    pub entry_id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    pub amount_cents: i64,
    pub days_apart: i64,
    /// The accounts on the other side of the entry.
    pub other_accounts: String,
}

/// An entry on the account's ledger account that the bank had not shown by the statement date.
#[derive(Debug, Clone, Serialize)]
pub struct UnclearedLine {
    pub entry_id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    pub amount_cents: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Reconciliation {
    pub id: i64,
    pub bank_account_id: i64,
    pub statement_date: String,
    pub statement_balance_cents: i64,
    pub ledger_balance_cents: i64,
    pub note: String,
    pub recorded_by: i64,
    pub recorded_by_label: String,
    pub recorded_at: String,
}

/// The books compared with the bank at the end of one day.
///
/// The statement should show the ledger balance, less what is in the books
/// but not yet at the bank, plus what is at the bank but not yet in the books.
/// That only holds when every bank line since the account was opened has been
/// imported or was brought over in the books' history.
#[derive(Debug, Clone, Serialize)]
pub struct ReconciliationReport {
    pub bank_account_id: i64,
    pub as_of: String,
    pub ledger_balance_cents: i64,
    pub in_books_not_at_bank: Vec<UnclearedLine>,
    pub in_books_not_at_bank_cents: i64,
    pub at_bank_not_in_books: Vec<BankTransaction>,
    pub at_bank_not_in_books_cents: i64,
    pub expected_statement_cents: i64,
    pub statement_balance_cents: Option<i64>,
    /// Statement balance less the expected balance; zero means the books agree.
    pub difference_cents: Option<i64>,
    /// The dates of the first and last imported lines, so gaps in the imports can be seen.
    pub imported_from: Option<String>,
    pub imported_through: Option<String>,
    pub last_recorded: Option<Reconciliation>,
}

const RECONCILIATIONS_SQL: &str = "SELECT r.id, r.bank_account_id, r.statement_date, r.statement_balance_cents, r.ledger_balance_cents, r.note,
        r.recorded_by, k.label AS recorded_by_label, r.recorded_at
     FROM reconciliations r JOIN api_tokens k ON k.id = r.recorded_by
     WHERE r.bank_account_id = ?1 ORDER BY r.statement_date DESC, r.id DESC";

impl Store {
    /// Entries a bank line could be linked to: same amount on the account's
    /// ledger account, within `MATCH_WINDOW_DAYS`, and not linked already. Closest first.
    pub async fn match_candidates(&self, company_id: i64, bank_transaction_id: i64) -> StoreResult<Vec<MatchCandidate>> {
        let Some(txn) = self.bank_transaction(company_id, bank_transaction_id).await? else {
            return not_found(format!("bank transaction {bank_transaction_id}"));
        };
        let mut conn = self.pool.acquire().await?;
        let (_, ledger_account) = ledger_account_of(&mut conn, txn.bank_account_id).await?;
        let mut found = Vec::new();
        for entry in account_entries(&mut conn, ledger_account, txn.bank_account_id).await? {
            if entry.bank_date.is_some() || entry.reversed || entry.amount_cents != txn.amount_cents {
                continue;
            }
            let apart = days_apart(&txn.posted_date, &entry.entry_date)?;
            if apart <= MATCH_WINDOW_DAYS {
                found.push(MatchCandidate {
                    entry_id: entry.id,
                    seq: entry.seq,
                    entry_date: entry.entry_date,
                    memo: entry.memo,
                    amount_cents: entry.amount_cents,
                    days_apart: apart,
                    other_accounts: entry.other_accounts.unwrap_or_default(),
                });
            }
        }
        found.sort_by_key(|c| (c.days_apart, c.seq));
        Ok(found)
    }

    /// Links a bank line to an entry that is already in the ledger, so the line
    /// is not booked a second time. The ledger does not change.
    pub async fn match_bank_transaction(
        &self,
        actor: &Actor,
        company_id: i64,
        bank_transaction_id: i64,
        entry_id: i64,
        note: &str,
    ) -> StoreResult<BankTransaction> {
        ensure(actor, Action::Propose)?;
        let _guard = self.write.lock().await;
        let Some(txn) = self.bank_transaction(company_id, bank_transaction_id).await? else {
            return not_found(format!("bank transaction {bank_transaction_id}"));
        };
        if txn.status != "uncategorized" {
            return Err(StoreError::Conflict(format!("this bank line is already {}", txn.status)));
        }
        if !self.match_candidates(company_id, bank_transaction_id).await?.iter().any(|c| c.entry_id == entry_id) {
            return Err(CoreError::Invalid(format!(
                "entry {entry_id} cannot be linked to this bank line: it must be a posted entry that moves {} through the same account within {MATCH_WINDOW_DAYS} days of {}, and not be linked to another line",
                format_cents(txn.amount_cents),
                txn.posted_date
            ))
            .into());
        }
        let mut tx = self.begin_write().await?;
        insert_match(&mut tx, bank_transaction_id, entry_id, txn.bank_account_id, actor.token_id, note.trim()).await?;
        tx.commit().await?;
        Ok(self.bank_transaction(company_id, bank_transaction_id).await?.expect("the line was just read"))
    }

    /// Removes a link, so the bank line needs a category again. Only the owner can do this.
    pub async fn unmatch_bank_transaction(&self, actor: &Actor, company_id: i64, bank_transaction_id: i64) -> StoreResult<BankTransaction> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let Some(txn) = self.bank_transaction(company_id, bank_transaction_id).await? else {
            return not_found(format!("bank transaction {bank_transaction_id}"));
        };
        if txn.status != "matched" {
            return Err(StoreError::Conflict("this bank line is not linked to an entry".into()));
        }
        // The removed link is kept on record, so it can be put back.
        let mut tx = self.begin_write().await?;
        sqlx::query(
            "INSERT INTO bank_match_removals (bank_transaction_id, entry_id, note, removed_by, removed_at)
             SELECT bank_transaction_id, entry_id, note, ?2, ?3 FROM bank_matches WHERE bank_transaction_id = ?1",
        )
        .bind(bank_transaction_id)
        .bind(actor.token_id)
        .bind(now())
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM bank_matches WHERE bank_transaction_id = ?1").bind(bank_transaction_id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(self.bank_transaction(company_id, bank_transaction_id).await?.expect("the line was just read"))
    }

    /// Compares the books with the bank at the end of `as_of`. Give the
    /// statement's closing balance to see whether they agree.
    pub async fn reconciliation_report(
        &self,
        company_id: i64,
        bank_account_id: i64,
        as_of: NaiveDate,
        statement_balance_cents: Option<i64>,
    ) -> StoreResult<ReconciliationReport> {
        let mut conn = self.pool.acquire().await?;
        let (owner, ledger_account) = ledger_account_of(&mut conn, bank_account_id).await?;
        if owner != company_id {
            return not_found(format!("bank account {bank_account_id}"));
        }
        let as_of = as_of.format("%Y-%m-%d").to_string();
        let entries = account_entries(&mut conn, ledger_account, bank_account_id).await?;
        let entry_dates: HashMap<i64, &str> = entries.iter().map(|e| (e.id, e.entry_date.as_str())).collect();

        let in_books: Vec<&AccountEntry> = entries.iter().filter(|e| e.entry_date <= as_of).collect();
        let ledger_balance_cents: i64 = in_books.iter().map(|e| e.amount_cents).sum();
        let in_books_not_at_bank: Vec<UnclearedLine> = in_books
            .iter()
            .filter(|e| e.bank_date.as_deref().is_none_or(|d| d > as_of.as_str()))
            .map(|e| UnclearedLine { entry_id: e.id, seq: e.seq, entry_date: e.entry_date.clone(), memo: e.memo.clone(), amount_cents: e.amount_cents })
            .collect();

        let lines: Vec<BankTransaction> = sqlx::query_as(crate::bank::BANK_TRANSACTIONS_SQL)
            .bind(company_id)
            .bind(None::<String>)
            .bind(None::<i64>)
            .bind(-1i64)
            .bind(bank_account_id)
            .fetch_all(&mut *conn)
            .await?;
        let imported_from = lines.iter().map(|t| t.posted_date.clone()).min();
        let imported_through = lines.iter().map(|t| t.posted_date.clone()).max();
        let at_bank_not_in_books: Vec<BankTransaction> = lines
            .into_iter()
            .map(BankTransaction::named)
            .filter(|t| t.posted_date <= as_of)
            .filter(|t| match (t.status.as_str(), t.entry_id) {
                ("posted" | "matched", Some(entry)) => entry_dates.get(&entry).is_none_or(|d| *d > as_of.as_str()),
                _ => true,
            })
            .collect();

        let in_books_not_at_bank_cents: i64 = in_books_not_at_bank.iter().map(|l| l.amount_cents).sum();
        let at_bank_not_in_books_cents: i64 = at_bank_not_in_books.iter().map(|t| t.amount_cents).sum();
        let expected_statement_cents = ledger_balance_cents - in_books_not_at_bank_cents + at_bank_not_in_books_cents;
        let last_recorded: Option<Reconciliation> = sqlx::query_as(RECONCILIATIONS_SQL).bind(bank_account_id).fetch_optional(&mut *conn).await?;
        Ok(ReconciliationReport {
            bank_account_id,
            as_of,
            ledger_balance_cents,
            in_books_not_at_bank,
            in_books_not_at_bank_cents,
            at_bank_not_in_books,
            at_bank_not_in_books_cents,
            expected_statement_cents,
            statement_balance_cents,
            difference_cents: statement_balance_cents.map(|s| s - expected_statement_cents),
            imported_from,
            imported_through,
            last_recorded,
        })
    }

    /// Records that the books agree with a statement. Refused unless they do.
    pub async fn record_reconciliation(
        &self,
        actor: &Actor,
        company_id: i64,
        bank_account_id: i64,
        as_of: NaiveDate,
        statement_balance_cents: i64,
        note: &str,
    ) -> StoreResult<Reconciliation> {
        ensure(actor, Action::Propose)?;
        self.record_reconciliation_by(actor.token_id, company_id, bank_account_id, as_of, statement_balance_cents, note).await
    }

    /// As `record_reconciliation`, for a caller that has already been checked.
    pub(crate) async fn record_reconciliation_by(
        &self,
        recorded_by: i64,
        company_id: i64,
        bank_account_id: i64,
        as_of: NaiveDate,
        statement_balance_cents: i64,
        note: &str,
    ) -> StoreResult<Reconciliation> {
        let _guard = self.write.lock().await;
        let report = self.reconciliation_report(company_id, bank_account_id, as_of, Some(statement_balance_cents)).await?;
        if report.difference_cents != Some(0) {
            return Err(CoreError::Invalid(format!(
                "the books do not agree with the statement: the statement shows {} but the books expect {}, a difference of {}",
                format_cents(statement_balance_cents),
                format_cents(report.expected_statement_cents),
                format_cents(statement_balance_cents - report.expected_statement_cents)
            ))
            .into());
        }
        let id = sqlx::query(
            "INSERT INTO reconciliations (company_id, bank_account_id, statement_date, statement_balance_cents, ledger_balance_cents, note, recorded_by, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(company_id)
        .bind(bank_account_id)
        .bind(&report.as_of)
        .bind(statement_balance_cents)
        .bind(report.ledger_balance_cents)
        .bind(note.trim())
        .bind(recorded_by)
        .bind(now())
        .execute(&self.pool)
        .await?
        .last_insert_rowid();
        let all = self.reconciliations(company_id, bank_account_id).await?;
        Ok(all.into_iter().find(|r| r.id == id).expect("the reconciliation was just recorded"))
    }

    pub async fn reconciliations(&self, company_id: i64, bank_account_id: i64) -> StoreResult<Vec<Reconciliation>> {
        let mut conn = self.pool.acquire().await?;
        if ledger_account_of(&mut conn, bank_account_id).await?.0 != company_id {
            return not_found(format!("bank account {bank_account_id}"));
        }
        Ok(sqlx::query_as(RECONCILIATIONS_SQL).bind(bank_account_id).fetch_all(&mut *conn).await?)
    }
}
