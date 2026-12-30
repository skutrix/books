//! Where each bank statement stands against the books, and why when they disagree.
//!
//! The comparison and the list of what is wrong are worked out by fixed rules from the
//! statement's own lines. Agents act on that list; they do not decide whether the books agree.

use std::collections::HashMap;

use skutrix_books_core::money::format_cents;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::statements::StatementLine;
use skutrix_books_core::{Actor, CoreError};
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};

use crate::reconcile::{account_entries, ledger_account_of};
use crate::{not_found, now, Store, StoreResult};

/// One thing that stands between a statement and the books.
#[derive(Debug, Clone, Serialize)]
pub struct StatementFinding {
    /// `missing_line`, `amount_differs`, `not_on_statement`, `before_period`, `unexplained`, `stale_entry`,
    /// or for open items `not_booked`, `awaiting_review`, `booked_later`, `not_at_bank`.
    pub kind: &'static str,
    pub text: String,
    /// How much of the difference this accounts for; zero for open items.
    pub effect_cents: i64,
    pub bank_transaction_id: Option<i64>,
    pub entry_id: Option<i64>,
    pub proposal_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub(crate) struct Tracked {
    pub document_id: i64,
    pub company_id: i64,
    pub bank_account_id: i64,
    pub period_start: String,
    pub period_end: String,
    pub closing_cents: i64,
    pub status: String,
    pub difference_cents: i64,
    pub attempts: i64,
    pub explanation: String,
    pub reconciliation_id: Option<i64>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatementCheck {
    pub document_id: i64,
    pub filename: String,
    pub bank_account_id: i64,
    pub bank_account_name: String,
    pub period_start: String,
    pub period_end: String,
    pub opening_cents: i64,
    pub closing_cents: i64,
    /// `open`, `waiting` (a proposed fix awaits review), `escalated` (the owner must look) or `reconciled`.
    pub status: String,
    /// How many times an agent has tried to fix it.
    pub attempts: i64,
    /// What an agent reported about it, for the owner.
    pub explanation: String,
    /// What the statement should close at according to the books.
    pub expected_closing_cents: i64,
    /// The ledger's balance for the account at the statement's end, including entries the bank has not shown.
    pub ledger_balance_cents: i64,
    /// Statement closing balance less the expected one. Zero means the books agree.
    pub difference_cents: i64,
    /// What the statement should open at according to the books, and how far off that is.
    pub expected_opening_cents: i64,
    pub opening_difference_cents: i64,
    /// What causes the difference. Their effects add up to it.
    pub findings: Vec<StatementFinding>,
    /// Lines that do not cause a difference but are unfinished: not yet booked, awaiting review, or in the books and not at the bank.
    pub open_items: Vec<StatementFinding>,
    /// The state in one or two plain sentences.
    pub summary: String,
    pub reconciliation_id: Option<i64>,
    pub updated_at: String,
}

const TRACKED: &str = "SELECT document_id, company_id, bank_account_id, period_start, period_end, closing_cents, status, difference_cents, attempts,
        explanation, reconciliation_id, updated_at FROM statement_reconciliations";

/// An entry the bank has not shown this many days before a statement ends was never at the bank.
const STALE_DAYS: i64 = 10;

fn refuse<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(CoreError::Invalid(message.into()).into())
}

fn name(line: &StatementLine) -> String {
    let who = if line.details.is_empty() { line.kind.as_str() } else { line.details.as_str() };
    format!("{} of {} ({who})", line.date, format_cents(line.amount_cents))
}

fn finding(kind: &'static str, text: String, effect_cents: i64) -> StatementFinding {
    StatementFinding { kind, text, effect_cents, bank_transaction_id: None, entry_id: None, proposal_id: None }
}

/// Starts or updates the tracking of a statement that has just been read.
pub(crate) async fn track_statement(conn: &mut SqliteConnection, company_id: i64, document_id: i64, bank_account_id: i64, start: &str, end: &str, closing_cents: i64) -> StoreResult<()> {
    sqlx::query(
        "INSERT INTO statement_reconciliations (document_id, company_id, bank_account_id, period_start, period_end, closing_cents, status, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', ?7)
         ON CONFLICT (document_id) DO UPDATE SET period_start = ?4, period_end = ?5, closing_cents = ?6",
    )
    .bind(document_id)
    .bind(company_id)
    .bind(bank_account_id)
    .bind(start)
    .bind(end)
    .bind(closing_cents)
    .bind(now())
    .execute(conn)
    .await?;
    Ok(())
}

impl Store {
    pub(crate) async fn tracked(&self, company_id: i64, document_id: i64) -> StoreResult<Tracked> {
        let row: Option<Tracked> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{TRACKED} WHERE company_id = ?1 AND document_id = ?2")))
            .bind(company_id)
            .bind(document_id)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => Ok(row),
            None => not_found(format!("a statement read from document {document_id}; read it into a bank account first")),
        }
    }

    /// Compares one statement with the books and lists what stands between them. Changes nothing.
    async fn diagnose(&self, row: &Tracked) -> StoreResult<StatementCheck> {
        let detail = self.document(row.company_id, row.document_id).await?;
        let Some(text) = detail.text.as_deref() else { return refuse("the statement's document has no text") };
        let (statement, bank_lines) = {
            let mut conn = self.pool.acquire().await?;
            let statement = crate::statements::statement_of(&mut conn, row.document_id, text).await?;
            let bank_lines: Vec<crate::statements::Line> = sqlx::query_as(crate::statements::LINES).bind(row.bank_account_id).fetch_all(&mut *conn).await?;
            (statement, bank_lines)
        };
        let bank = row.bank_account_id;
        let bank_account_name: String = sqlx::query_scalar("SELECT name FROM bank_accounts WHERE id = ?1").bind(bank).fetch_one(&self.pool).await?;

        let closing = self.reconciliation_report(row.company_id, bank, statement.period_end, Some(statement.closing_cents)).await?;
        let day_before = statement.period_start.pred_opt().unwrap_or(statement.period_start);
        let opening = self.reconciliation_report(row.company_id, bank, day_before, Some(statement.opening_cents)).await?;
        let difference_cents = closing.difference_cents.unwrap_or(0);
        let opening_difference_cents = opening.difference_cents.unwrap_or(0);

        let lines = self.bank_transactions_of(row.company_id, Some(bank), None, -1).await?;
        let paired = crate::statements::pair(&statement, row.document_id, &bank_lines)?.lines;
        let by_id: HashMap<i64, &crate::BankTransaction> = lines.iter().map(|t| (t.id, t)).collect();
        let entries = {
            let mut conn = self.pool.acquire().await?;
            let (_, ledger_account) = ledger_account_of(&mut conn, bank).await?;
            account_entries(&mut conn, ledger_account, bank).await?
        };
        let entry_by_id: HashMap<i64, _> = entries.iter().map(|e| (e.id, e)).collect();
        let (start, end) = (statement.period_start.to_string(), statement.period_end.to_string());

        let mut findings = Vec::new();
        let mut open_items = Vec::new();
        let mut stale_entries = Vec::new();
        if opening_difference_cents != 0 && opening.expected_statement_cents == 0 && bank_lines.iter().all(|l| l.posted_date >= start) {
            findings.push(finding(
                "before_period",
                format!(
                    "The books have nothing for this account from before {start}, when the bank says it stood at {}. Import the earlier months, or enter that balance as the opening balance under Accounts, dated the day before. If opening balances are set already, correct their entry.",
                    format_cents(statement.opening_cents)
                ),
                opening_difference_cents,
            ));
        } else if opening_difference_cents != 0 {
            findings.push(finding(
                "before_period",
                format!(
                    "The books and the bank already disagree by {} before this statement starts: it opens at {} but the books expect {}. The cause is dated before {start}; the statements for earlier months will show it.",
                    format_cents(opening_difference_cents),
                    format_cents(statement.opening_cents),
                    format_cents(opening.expected_statement_cents)
                ),
                opening_difference_cents,
            ));
        }
        for (s, line) in statement.lines.iter().zip(&paired) {
            let Some(t) = line.and_then(|id| by_id.get(&id)) else {
                findings.push(finding("missing_line", format!("The statement's line {} is not among the books' bank lines. Read the statement again to import it.", name(s)), s.amount_cents));
                continue;
            };
            let item = |kind: &'static str, text: String, effect: i64| StatementFinding {
                kind,
                text,
                effect_cents: effect,
                bank_transaction_id: Some(t.id),
                entry_id: t.entry_id,
                proposal_id: t.proposal_id,
            };
            match (t.status.as_str(), t.entry_id) {
                ("uncategorized", _) => open_items.push(item("not_booked", format!("The line {} is not booked yet: it needs a category.", name(s)), 0)),
                ("excluded", _) => open_items.push(item("not_booked", format!("The line {} was excluded from the books, but the statement shows it.", name(s)), 0)),
                ("pending", _) => open_items.push(item("awaiting_review", format!("The line {} has a proposal awaiting a decision.", name(s)), 0)),
                (_, Some(entry)) => match entry_by_id.get(&entry) {
                    Some(e) if e.amount_cents != t.amount_cents => findings.push(item(
                        "amount_differs",
                        format!(
                            "The bank shows {} but entry #{} dated {} books {} for it. The entry needs correcting by {}.",
                            name(s),
                            e.seq,
                            e.entry_date,
                            format_cents(e.amount_cents),
                            format_cents(t.amount_cents - e.amount_cents)
                        ),
                        t.amount_cents - e.amount_cents,
                    )),
                    Some(e) if e.entry_date > end => {
                        open_items.push(item("booked_later", format!("The line {} is booked as entry #{} dated {}, after the statement ends.", name(s), e.seq, e.entry_date), 0))
                    }
                    Some(_) => {}
                    // The entry no longer moves this account: it was reversed, or never touched it.
                    None => open_items.push(item("not_booked", format!("The line {} is linked to an entry that does not move this account, so it is not in the books.", name(s)), 0)),
                },
                _ => {}
            }
        }
        let on_statement: std::collections::HashSet<i64> = paired.iter().flatten().copied().collect();
        for t in lines.iter().filter(|t| t.posted_date >= start && t.posted_date <= end && !on_statement.contains(&t.id)) {
            findings.push(StatementFinding {
                kind: "not_on_statement",
                text: format!(
                    "The books have a bank line on {} of {} ({}) that the statement does not show. It may have been imported twice or into the wrong account.",
                    t.posted_date,
                    format_cents(t.amount_cents),
                    t.details.as_deref().filter(|d| !d.is_empty()).unwrap_or(&t.description)
                ),
                effect_cents: -t.amount_cents,
                bank_transaction_id: Some(t.id),
                entry_id: t.entry_id,
                proposal_id: t.proposal_id,
            });
        }
        // An entry the bank has not shown within a few days of the period's end is not a payment in transit: the bank never had it.
        let stale_before = (statement.period_end - chrono::Duration::days(STALE_DAYS)).to_string();
        for e in entries.iter().filter(|e| !e.reversed && e.bank_date.is_none() && e.entry_date >= start && e.entry_date <= end) {
            let stale = e.entry_date <= stale_before;
            let memo = if e.memo.is_empty() { "no memo" } else { e.memo.as_str() };
            let text = if stale {
                format!(
                    "Entry #{} dated {} moves {} through this account ({memo}) but the statement has no such line. The books are off by that amount: it is a duplicate of a booked line, or belongs to another account.",
                    e.seq,
                    e.entry_date,
                    format_cents(e.amount_cents)
                )
            } else {
                format!("Entry #{} dated {} moves {} through this account ({memo}) and the bank had not shown it by the statement's end. It may appear on the next statement.", e.seq, e.entry_date, format_cents(e.amount_cents))
            };
            let item = StatementFinding { kind: if stale { "stale_entry" } else { "not_at_bank" }, text, effect_cents: 0, bank_transaction_id: None, entry_id: Some(e.id), proposal_id: None };
            if stale {
                stale_entries.push(item);
            } else {
                open_items.push(item);
            }
        }
        let explained: i64 = findings.iter().map(|f| f.effect_cents).sum();
        if difference_cents != explained {
            findings.push(finding(
                "unexplained",
                format!("{} of the difference is not accounted for by any single line. A bank line from before this statement may be missing from the books.", format_cents(difference_cents - explained)),
                difference_cents - explained,
            ));
        }

        // Entries the bank never had do not move the bank's side, so they come after what explains the difference.
        findings.extend(stale_entries);

        let summary = if difference_cents == 0 && findings.is_empty() {
            let unfinished = if open_items.is_empty() { String::new() } else { format!(" {} line(s) are still unfinished.", open_items.len()) };
            format!("The books agree with the statement's closing balance of {}.{unfinished}", format_cents(statement.closing_cents))
        } else {
            let bank_side = if difference_cents == 0 {
                format!("The bank lines add up to the statement's closing balance of {}", format_cents(statement.closing_cents))
            } else {
                format!(
                    "The statement closes at {} but the bank lines in the books add up to {}, a difference of {}",
                    format_cents(statement.closing_cents),
                    format_cents(closing.expected_statement_cents),
                    format_cents(difference_cents)
                )
            };
            format!("{bank_side}. {} thing(s) need fixing; the ledger shows {} for this account at the statement's end.", findings.len(), format_cents(closing.ledger_balance_cents))
        };
        Ok(StatementCheck {
            document_id: row.document_id,
            filename: detail.document.filename.clone(),
            bank_account_id: bank,
            bank_account_name,
            period_start: start,
            period_end: end,
            opening_cents: statement.opening_cents,
            closing_cents: statement.closing_cents,
            status: row.status.clone(),
            attempts: row.attempts,
            explanation: row.explanation.clone(),
            expected_closing_cents: closing.expected_statement_cents,
            ledger_balance_cents: closing.ledger_balance_cents,
            difference_cents,
            expected_opening_cents: opening.expected_statement_cents,
            opening_difference_cents,
            findings,
            open_items,
            summary,
            reconciliation_id: row.reconciliation_id,
            updated_at: row.updated_at.clone(),
        })
    }

    async fn set_status(&self, row: &Tracked, by: i64, status: &str, check: &StatementCheck, reconciliation_id: Option<i64>, event: Option<(&str, &str)>) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        sqlx::query(
            "UPDATE statement_reconciliations SET status = ?2, difference_cents = ?3, reconciliation_id = COALESCE(?4, reconciliation_id), updated_at = ?5,
                    attempts = CASE WHEN ?2 = 'reconciled' THEN 0 ELSE attempts END,
                    explanation = CASE WHEN ?2 = 'reconciled' THEN '' ELSE explanation END
             WHERE document_id = ?1",
        )
        .bind(row.document_id)
        .bind(status)
        .bind(check.difference_cents)
        .bind(reconciliation_id)
        .bind(if event.is_some() { now() } else { row.updated_at.clone() })
        .execute(&mut *tx)
        .await?;
        if let Some((action, note)) = event {
            crate::documents::document_event(&mut tx, row.document_id, by, action, note).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Checks one statement again and moves it on: reconciled when the books agree, open again when a fix
    /// that was awaited has been decided and they still do not.
    async fn refresh(&self, row: Tracked, by: i64) -> StoreResult<StatementCheck> {
        let mut check = self.diagnose(&row).await?;
        let agrees = check.difference_cents == 0 && check.findings.is_empty();
        let status = if agrees {
            "reconciled"
        } else if row.status == "waiting" {
            let undecided: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proposals WHERE company_id = ?1 AND status = 'proposed'").bind(row.company_id).fetch_one(&self.pool).await?;
            if undecided == 0 { "open" } else { "waiting" }
        } else if row.status == "reconciled" {
            "open"
        } else {
            row.status.as_str()
        };
        if status == row.status && check.difference_cents == row.difference_cents {
            return Ok(check);
        }
        let mut reconciliation_id = None;
        let event = match (row.status.as_str(), status) {
            (_, "reconciled") => {
                let end = chrono::NaiveDate::parse_from_str(&row.period_end, "%Y-%m-%d").map_err(|e| CoreError::Invalid(e.to_string()))?;
                let known = self.reconciliations(row.company_id, row.bank_account_id).await?.into_iter().find(|r| r.statement_date == row.period_end);
                let recorded = match known {
                    Some(known) => known,
                    None => {
                        let note = format!("Statement document #{}: {}", row.document_id, check.filename);
                        self.record_reconciliation_by(by, row.company_id, row.bank_account_id, end, check.closing_cents, &note).await?
                    }
                };
                reconciliation_id = Some(recorded.id);
                Some(("reconciled", check.summary.clone()))
            }
            ("reconciled", _) => Some(("no longer reconciles", check.summary.clone())),
            ("waiting", "open") => Some(("still not reconciled", "The proposed fix has been decided and the books still disagree.".to_string())),
            _ => None,
        };
        self.set_status(&row, by, status, &check, reconciliation_id, event.as_ref().map(|(a, n)| (*a, n.as_str()))).await?;
        check.status = status.to_string();
        check.reconciliation_id = reconciliation_id.or(row.reconciliation_id);
        Ok(check)
    }

    /// Every statement read so far with where it stands, newest period first.
    pub async fn statement_reconciliations(&self, company_id: i64, bank_account_id: Option<i64>, status: Option<&str>) -> StoreResult<Vec<StatementCheck>> {
        if let Some(s) = status {
            if !["open", "waiting", "escalated", "reconciled"].contains(&s) {
                return refuse(format!("unknown status {s:?}; use open, waiting, escalated or reconciled"));
            }
        }
        let rows: Vec<Tracked> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{TRACKED} WHERE company_id = ?1 AND (?2 IS NULL OR bank_account_id = ?2) ORDER BY period_end DESC, document_id DESC"
        )))
        .bind(company_id)
        .bind(bank_account_id)
        .fetch_all(&self.pool)
        .await?;
        let mut checks = Vec::new();
        for row in rows {
            let check = self.refresh(row, crate::SYSTEM_TOKEN_ID).await?;
            if status.is_none_or(|s| s == check.status) {
                checks.push(check);
            }
        }
        Ok(checks)
    }

    /// How many statements disagree with the books and wait for an agent.
    pub(crate) async fn statements_to_fix(&self, company_id: i64) -> StoreResult<i64> {
        Ok(self.statement_reconciliations(company_id, None, Some("open")).await?.len() as i64)
    }

    /// Checks a statement against the books now, and records the reconciliation if they agree.
    pub async fn reconcile_statement(&self, actor: &Actor, company_id: i64, document_id: i64) -> StoreResult<StatementCheck> {
        ensure(actor, Action::Propose)?;
        let row = self.tracked(company_id, document_id).await?;
        self.refresh(row, actor.token_id).await
    }

    /// An agent's account of a statement that does not reconcile: either a fix is proposed and awaits
    /// review (`waiting`), or the owner must look (`escalated`). A second wait becomes an escalation.
    pub async fn report_statement(&self, actor: &Actor, company_id: i64, document_id: i64, outcome: &str, explanation: &str) -> StoreResult<StatementCheck> {
        ensure(actor, Action::Propose)?;
        let explanation = explanation.trim();
        if explanation.is_empty() {
            return refuse("an explanation is required: say what is missing or wrong, and what you did about it");
        }
        let row = self.tracked(company_id, document_id).await?;
        let check = self.refresh(row, actor.token_id).await?;
        let row = self.tracked(company_id, document_id).await?;
        let (status, note) = match (row.status.as_str(), outcome) {
            ("reconciled", _) => return refuse("this statement reconciles now; there is nothing to report"),
            ("escalated", _) => return refuse("this statement is already with the owner"),
            (_, "escalated") => ("escalated", explanation.to_string()),
            (_, "waiting") if row.attempts >= 1 => ("escalated", format!("{explanation} (An earlier fix did not make the books agree, so this goes to the owner.)")),
            (_, "waiting") => ("waiting", explanation.to_string()),
            _ => return refuse("outcome must be 'waiting' (a fix is proposed and awaits review) or 'escalated' (the owner must look)"),
        };
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            sqlx::query("UPDATE statement_reconciliations SET status = ?2, explanation = ?3, attempts = attempts + 1, difference_cents = ?4, updated_at = ?5 WHERE document_id = ?1")
                .bind(document_id)
                .bind(status)
                .bind(&note)
                .bind(check.difference_cents)
                .bind(now())
                .execute(&mut *tx)
                .await?;
            let action = if status == "escalated" { "reconciliation escalated" } else { "reconciliation fix proposed" };
            crate::documents::document_event(&mut tx, document_id, actor.token_id, action, &note).await?;
            tx.commit().await?;
        }
        let row = self.tracked(company_id, document_id).await?;
        self.diagnose(&row).await
    }

    /// The owner hands an escalated statement back to the agents, with what to do differently.
    pub async fn reopen_statement(&self, actor: &Actor, company_id: i64, document_id: i64, note: &str) -> StoreResult<StatementCheck> {
        ensure(actor, Action::Administer)?;
        let row = self.tracked(company_id, document_id).await?;
        if row.status == "reconciled" {
            return refuse("this statement reconciles; there is nothing to send back");
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            sqlx::query("UPDATE statement_reconciliations SET status = 'open', attempts = 0, explanation = ?2, updated_at = ?3 WHERE document_id = ?1")
                .bind(document_id)
                .bind(if note.trim().is_empty() { row.explanation.clone() } else { format!("Owner: {}", note.trim()) })
                .bind(now())
                .execute(&mut *tx)
                .await?;
            crate::documents::document_event(&mut tx, document_id, actor.token_id, "reconciliation sent back to agents", note.trim()).await?;
            tx.commit().await?;
        }
        let row = self.tracked(company_id, document_id).await?;
        self.refresh(row, actor.token_id).await
    }
}
