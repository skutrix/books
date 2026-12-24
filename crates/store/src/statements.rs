//! Applying a bank statement to the books.
//!
//! The statement is read from the document's text by a fixed reader, or was read by an assistant and approved
//! by another, and must agree with itself before anything is touched. Its lines are then paired one to one with
//! the bank lines already imported; lines the books lack are imported, lines already there gain the statement's
//! details, and when the books agree with the closing balance the reconciliation is recorded.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use serde::Serialize;
use sha2::{Digest, Sha256};
use skutrix_books_core::bankcsv::ParsedRow;
use skutrix_books_core::money::format_cents;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::statements::{self, normal_reference, pair_lines, Listed, Statement, StatementReading, ASSISTANT};
use skutrix_books_core::{AccountSubtype, Actor, CoreError, Feed, ProposalKind};
use sqlx::{FromRow, SqliteConnection};

use crate::bank::{store_rows, Batch};
use crate::reconcile::Reconciliation;
use crate::{now, BankTransaction, DocumentDetail, ProposalDetail, Store, StoreError, StoreResult};

#[derive(Debug, Clone, Serialize)]
pub struct StatementOutcome {
    pub document: DocumentDetail,
    pub bank_account_id: i64,
    /// The fixed reader that knew the layout, or `assistant`.
    pub reader: String,
    pub period_start: String,
    pub period_end: String,
    pub opening_cents: i64,
    pub closing_cents: i64,
    /// Lines on the statement. Its balances and totals all agree, or nothing would have been done.
    pub lines: i64,
    /// Statement lines that were already in the books as bank lines.
    pub already_in_books: i64,
    /// Statement lines the books lacked, now imported as bank lines.
    pub imported: i64,
    /// Bank lines that gained the statement's details in this run.
    pub details_added: i64,
    /// Bank lines dated inside the period that the statement does not show. These need a look.
    pub not_on_statement: Vec<BankTransaction>,
    /// Set when the books agree with the statement's closing balance.
    pub reconciliation: Option<Reconciliation>,
    /// Why no reconciliation was recorded, when none was.
    pub reconciliation_note: String,
    /// The comparison with the books in full: what causes any difference, and what is still unfinished.
    pub check: crate::StatementCheck,
}

fn refuse<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(CoreError::Invalid(message.into()).into())
}

/// A bank line as pairing sees it.
#[derive(Debug, Clone, FromRow)]
pub(crate) struct Line {
    pub id: i64,
    pub posted_date: String,
    pub amount_cents: i64,
    pub external_id: Option<String>,
    pub description: String,
    /// The statement this line was already found on.
    pub document_id: Option<i64>,
}

pub(crate) const LINES: &str = "SELECT t.id, t.posted_date, t.amount_cents, t.external_id, t.description, d.document_id
     FROM bank_transactions t LEFT JOIN bank_line_details d ON d.bank_transaction_id = t.id WHERE t.bank_account_id = ?1 ORDER BY t.id";

/// Which bank line each line of a statement is.
pub(crate) struct Paired {
    pub lines: Vec<Option<i64>>,
    /// The first statement line that could be more than one bank line, if any.
    pub unclear: Option<usize>,
}

/// Pairs each statement line with a bank line: by the bank's number where both have one, then with those already found on
/// this statement, then by amount and a nearby date where only one reading of it is possible.
pub(crate) fn pair(statement: &Statement, document_id: i64, lines: &[Line]) -> StoreResult<Paired> {
    let by_reference: HashMap<String, &Line> = lines.iter().filter_map(|l| Some((normal_reference(l.external_id.as_deref()?), l))).collect();
    let mut taken: HashSet<i64> = HashSet::new();
    let mut paired: Vec<Option<i64>> = vec![None; statement.lines.len()];
    for (i, s) in statement.lines.iter().enumerate() {
        let Some(found) = s.reference.as_ref().and_then(|r| by_reference.get(r)) else { continue };
        if found.amount_cents != s.amount_cents {
            return refuse(format!(
                "line {} on the statement is {} but the books have it as {} on {}: nothing was changed",
                s.reference.as_deref().unwrap_or(""),
                format_cents(s.amount_cents),
                format_cents(found.amount_cents),
                found.posted_date
            ));
        }
        taken.insert(found.id);
        paired[i] = Some(found.id);
    }
    let mut unclear = None;
    // With a number of its own, a statement line is not a bank line that has another. Without one it can be any.
    for (ours, numbered) in [(true, true), (true, false), (false, true), (false, false)] {
        let open: Vec<usize> = (0..statement.lines.len()).filter(|i| paired[*i].is_none() && statement.lines[*i].reference.is_some() == numbered).collect();
        let these: Vec<Listed> = open
            .iter()
            .map(|i| &statement.lines[*i])
            .map(|s| Listed { date: s.date, other_date: Some(s.printed_date), amount_cents: s.amount_cents, text: format!("{} {}", s.kind, s.details) })
            .collect();
        let mut ids = Vec::new();
        let mut those = Vec::new();
        for l in lines.iter().filter(|l| !taken.contains(&l.id) && if ours { l.document_id == Some(document_id) } else { l.document_id.is_none() } && (!numbered || l.external_id.is_none())) {
            let Ok(date) = NaiveDate::parse_from_str(&l.posted_date, "%Y-%m-%d") else { continue };
            // A line from outside the period belongs to another statement, however near.
            let printed_early = || these.iter().any(|t| t.other_date == Some(date) && t.amount_cents == l.amount_cents);
            if numbered || (date >= statement.period_start && date <= statement.period_end) || printed_early() {
                ids.push(l.id);
                those.push(Listed { date, other_date: None, amount_cents: l.amount_cents, text: l.description.clone() });
            }
        }
        let pairing = pair_lines(&these, &those);
        for (i, found) in open.iter().zip(&pairing.paired) {
            if let Some(j) = found {
                taken.insert(ids[*j]);
                paired[*i] = Some(ids[*j]);
            }
        }
        if let (false, Some(first)) = (ours, pairing.unclear.first()) {
            unclear = unclear.or(Some(open[*first]));
        }
    }
    Ok(Paired { lines: paired, unclear })
}

/// Refuses a statement one of whose lines could be several bank lines.
fn ensure_clear(statement: &Statement, paired: &Paired) -> StoreResult<()> {
    let Some(i) = paired.unclear else { return Ok(()) };
    let s = &statement.lines[i];
    refuse(format!(
        "the statement's line of {} on {} could be more than one of the bank lines of that amount around that day, so nothing was changed. Compare those bank lines with the statement: one of them may have come in twice",
        format_cents(s.amount_cents),
        s.printed_date
    ))
}

async fn lines_of(conn: &mut SqliteConnection, bank_account_id: i64) -> StoreResult<Vec<Line>> {
    Ok(sqlx::query_as(LINES).bind(bank_account_id).fetch_all(conn).await?)
}

/// What a document says as a statement: by the fixed reader that knows its layout, else by the reading that was approved.
pub(crate) async fn statement_of(conn: &mut SqliteConnection, document_id: i64, text: &str) -> StoreResult<Statement> {
    let fixed = statements::read(text);
    if fixed.as_ref().is_ok_and(|s| statements::check(s).is_empty()) {
        return Ok(fixed?);
    }
    let approved: Option<String> = sqlx::query_scalar("SELECT payload FROM proposals WHERE document_id = ?1 AND status = 'posted'").bind(document_id).fetch_optional(conn).await?;
    match approved {
        Some(payload) => {
            let reading: StatementReading = serde_json::from_str(&payload).map_err(|e| CoreError::Invalid(format!("stored reading: {e}")))?;
            Ok(reading.statement())
        }
        None => Ok(fixed?),
    }
}

/// Where one account's statement is to be placed.
pub(crate) struct Place<'a> {
    pub by: i64,
    pub company_id: i64,
    pub document_id: i64,
    pub filename: &'a str,
    pub bank_account_id: i64,
}

#[derive(Debug, Default)]
pub(crate) struct Placed {
    pub already_in_books: i64,
    pub imported: i64,
    pub details_added: i64,
    /// The bank line of every statement line.
    pub lines: Vec<i64>,
}

/// Imports what the books lack of a statement, gives its details to the lines they have, and records what the document is.
pub(crate) async fn place(conn: &mut SqliteConnection, at: &Place<'_>, statement: &Statement) -> StoreResult<Placed> {
    let before = pair(statement, at.document_id, &lines_of(conn, at.bank_account_id).await?)?;
    ensure_clear(statement, &before)?;
    // Rows are keyed like the bank's own export where it numbers its lines, so a later export of the same lines adds nothing.
    let rows = statement.rows();
    let missing: Vec<&ParsedRow> = rows.iter().zip(&before.lines).filter(|(_, p)| p.is_none()).map(|(r, _)| r).collect();
    let already_in_books = (rows.len() - missing.len()) as i64;
    let mut imported = 0;
    if !missing.is_empty() {
        let label = format!("statement: {}", at.filename);
        let mut hasher = Sha256::new();
        for row in &missing {
            hasher.update(row.dedup_key.as_bytes());
        }
        let sha256 = hex::encode(hasher.finalize());
        let batch = Batch {
            imported_by: at.by,
            company_id: at.company_id,
            bank_account_id: at.bank_account_id,
            filename: &label,
            sha256: &sha256,
            document_id: Some(at.document_id),
            row_count: missing.len() as i64,
        };
        imported = store_rows(conn, &batch, &missing).await?.new_transactions;
    }
    let mut lines = Vec::with_capacity(rows.len());
    for ((s, row), found) in statement.lines.iter().zip(&rows).zip(&before.lines) {
        let line: Option<i64> = match found {
            Some(id) => Some(*id),
            None => sqlx::query_scalar("SELECT id FROM bank_transactions WHERE bank_account_id = ?1 AND dedup_key = ?2").bind(at.bank_account_id).bind(&row.dedup_key).fetch_optional(&mut *conn).await?,
        };
        let Some(line) = line.filter(|id| !lines.contains(id)) else {
            return refuse(format!("the statement's line of {} on {} could not be placed in the books", format_cents(s.amount_cents), s.date));
        };
        lines.push(line);
    }

    let mut details_added = 0;
    for ((s, line), found) in statement.lines.iter().zip(&lines).zip(&before.lines) {
        // A line that came from an assistant's reading already has these words as its description.
        let details = if found.is_none() && statement.reader == ASSISTANT { "" } else { &s.details };
        details_added += sqlx::query(
            "INSERT INTO bank_line_details (bank_transaction_id, document_id, statement_date, kind, details, added_by, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT (bank_transaction_id) DO NOTHING",
        )
        .bind(line)
        .bind(at.document_id)
        .bind(s.printed_date.to_string())
        .bind(&s.kind)
        .bind(details)
        .bind(at.by)
        .bind(now())
        .execute(&mut *conn)
        .await?
        .rows_affected() as i64;
    }
    // What the document is now follows from its own text.
    let (start, end) = (statement.period_start.to_string(), statement.period_end.to_string());
    sqlx::query(
        "UPDATE documents SET kind = 'statement', counterparty = ?2, period_start = ?3, period_end = ?4, document_date = ?4, amount_cents = ?5,
                bank_account_id = ?6, title = CASE WHEN title = '' THEN ?7 ELSE title END
         WHERE id = ?1",
    )
    .bind(at.document_id)
    .bind(&statement.issuer)
    .bind(&start)
    .bind(&end)
    .bind(statement.closing_cents)
    .bind(at.bank_account_id)
    .bind(format!("{} statement {start} to {end}", statement.issuer))
    .execute(&mut *conn)
    .await?;
    let note = format!(
        "{} lines, {} to {}, closing {}; {already_in_books} already in the books, {imported} imported, {details_added} given details",
        statement.lines.len(),
        format_cents(statement.opening_cents),
        format_cents(statement.closing_cents),
        format_cents(statement.closing_cents)
    );
    crate::documents::document_event(conn, at.document_id, at.by, "read as statement", &note).await?;
    // From here the statement is tracked: checked against the books now and again whenever they change.
    crate::stmtcheck::track_statement(conn, at.company_id, at.document_id, at.bank_account_id, &start, &end, statement.closing_cents).await?;
    Ok(Placed { already_in_books, imported, details_added, lines })
}

/// What fixed rules can tell a reviewer about an assistant's reading.
#[derive(Debug, Clone, Serialize)]
pub struct ReadingFacts {
    pub filename: String,
    pub bank_account_name: String,
    /// Whether the account is a card, where a negative balance is what is owed.
    pub card: bool,
    pub lines: usize,
    pub money_in_cents: i64,
    pub money_out_cents: i64,
    /// Amounts printed on the statement that the reading does not account for.
    pub unused_amounts: Vec<i64>,
}

/// The document and account a reading names, if they exist in this company.
async fn reading_parts(conn: &mut SqliteConnection, company_id: i64, reading: &StatementReading) -> StoreResult<(String, Option<String>, Option<i64>, String, String, bool)> {
    let document: Option<(String, Option<String>, Option<i64>)> =
        sqlx::query_as("SELECT filename, text, bank_account_id FROM documents WHERE id = ?1 AND company_id = ?2").bind(reading.document_id).bind(company_id).fetch_optional(&mut *conn).await?;
    let Some((filename, text, known_account)) = document else { return crate::not_found(format!("document {}", reading.document_id)) };
    let account: Option<(String, String, Option<String>)> =
        sqlx::query_as("SELECT b.name, b.feed, a.subtype FROM bank_accounts b JOIN accounts a ON a.id = b.ledger_account_id WHERE b.id = ?1 AND b.company_id = ?2")
            .bind(reading.bank_account_id)
            .bind(company_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((name, feed, subtype)) = account else { return crate::not_found(format!("bank account {}", reading.bank_account_id)) };
    Ok((filename, text, known_account, name, feed, subtype.as_deref() == Some(AccountSubtype::CreditCard.as_str())))
}

/// Holds an assistant's reading to the document and the books. Nothing about it is taken on trust: it is asked when the
/// reading is proposed and again when it is approved.
pub(crate) async fn ensure_reading(conn: &mut SqliteConnection, company_id: i64, reading: &StatementReading) -> StoreResult<()> {
    let (_, text, known_account, _, feed, card) = reading_parts(conn, company_id, reading).await?;
    if feed != Feed::Bank.as_str() {
        return refuse("statements can only be read into a bank account, not a payment processor's balance");
    }
    if known_account.is_some_and(|known| known != reading.bank_account_id) {
        return refuse("this document is already recorded as a statement of another account");
    }
    let Some(text) = text else {
        return refuse("this document has no text to check a reading against, as with a scan or a photo. Ask the owner for the bank's own PDF, or for the bank's CSV file of the same months");
    };
    if statements::read(&text).is_ok_and(|s| statements::check(&s).is_empty()) {
        return refuse("a fixed reader knows this statement's layout; use read_statement");
    }
    let read_before: Option<i64> = sqlx::query_scalar("SELECT 1 FROM statement_reconciliations WHERE document_id = ?1").bind(reading.document_id).fetch_optional(&mut *conn).await?;
    if read_before.is_some() {
        return Err(StoreError::Conflict("this statement has already been read into the books".into()));
    }
    let problems = reading.check(&text, card);
    if !problems.is_empty() {
        return refuse(format!("the reading does not hold against the statement: {}", problems.join("; ")));
    }
    // One statement may end on the day the next begins.
    let overlapping: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT document_id, period_start, period_end FROM statement_reconciliations WHERE bank_account_id = ?1 AND period_start < ?3 AND period_end > ?2 ORDER BY period_start LIMIT 1",
    )
    .bind(reading.bank_account_id)
    .bind(reading.period_start.to_string())
    .bind(reading.period_end.to_string())
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((other, start, end)) = overlapping {
        return Err(StoreError::Conflict(format!("document #{other} is already the account's statement for {start} to {end}, which overlaps this one")));
    }
    let statement = reading.statement();
    let paired = pair(&statement, reading.document_id, &lines_of(conn, reading.bank_account_id).await?)?;
    ensure_clear(&statement, &paired)
}

/// Imports the lines of a reading that has just been approved.
pub(crate) async fn place_reading(conn: &mut SqliteConnection, by: i64, company_id: i64, reading: &StatementReading) -> StoreResult<()> {
    let filename: String = sqlx::query_scalar("SELECT filename FROM documents WHERE id = ?1").bind(reading.document_id).fetch_one(&mut *conn).await?;
    let at = Place { by, company_id, document_id: reading.document_id, filename: &filename, bank_account_id: reading.bank_account_id };
    place(conn, &at, &reading.statement()).await?;
    Ok(())
}

/// The facts a reviewer gets with a reading.
pub(crate) async fn reading_facts(conn: &mut SqliteConnection, company_id: i64, payload: &serde_json::Value) -> StoreResult<ReadingFacts> {
    let reading: StatementReading = serde_json::from_value(payload.clone()).map_err(|e| CoreError::Invalid(format!("stored reading: {e}")))?;
    let (filename, text, _, bank_account_name, _, card) = reading_parts(conn, company_id, &reading).await?;
    let sum = |wanted: fn(&i64) -> bool| reading.lines.iter().map(|l| l.amount_cents).filter(wanted).sum();
    Ok(ReadingFacts {
        filename,
        bank_account_name,
        card,
        lines: reading.lines.len(),
        money_in_cents: sum(|a| *a > 0),
        money_out_cents: sum(|a| *a < 0),
        unused_amounts: text.map(|t| reading.unused_amounts(&t)).unwrap_or_default(),
    })
}

impl Store {
    /// Proposes what an assistant read from a statement whose layout no fixed reader knows. Its lines are imported once a
    /// different session has compared the reading with the document and approved it. That review is queued here.
    pub async fn propose_statement_reading(&self, actor: &Actor, company_id: i64, reading: &StatementReading, rationale: &str) -> StoreResult<ProposalDetail> {
        let payload = serde_json::to_value(reading).expect("reading serializes");
        let proposal = self.propose(actor, company_id, ProposalKind::StatementReading, payload, rationale, None).await?;
        self.queue_review(company_id).await?;
        Ok(proposal)
    }

    /// Reads a kept document as a statement of a bank account and brings the books in line with it.
    /// Safe to repeat: a second run finds everything already done.
    pub async fn read_statement(&self, actor: &Actor, company_id: i64, document_id: i64, bank_account_id: Option<i64>) -> StoreResult<StatementOutcome> {
        ensure(actor, Action::Propose)?;
        let detail = self.document(company_id, document_id).await?;
        let Some(text) = detail.text.as_deref() else {
            return refuse("this document has no text that can be read directly, as with a scan or a photo, so it cannot be read as a statement");
        };
        let statement = statement_of(&mut *self.pool.acquire().await?, document_id, text).await?;
        let problems = statements::check(&statement);
        if !problems.is_empty() {
            return refuse(format!("the statement does not agree with itself, so nothing was changed: {}", problems.join("; ")));
        }
        let Some(bank_account_id) = bank_account_id.or(detail.document.bank_account_id) else {
            return refuse("say which bank account this is a statement of (bank_account_id)");
        };
        if self.feed_of(company_id, bank_account_id).await? != Feed::Bank {
            return refuse("statements can only be read into a bank account, not a payment processor's balance");
        }
        if detail.document.bank_account_id.is_some_and(|known| known != bank_account_id) {
            return refuse("this document is already recorded as a statement of another account");
        }

        let at = Place { by: actor.token_id, company_id, document_id, filename: &detail.document.filename, bank_account_id };
        let placed = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let placed = place(&mut tx, &at, &statement).await?;
            tx.commit().await?;
            placed
        };
        let (start, end) = (statement.period_start.to_string(), statement.period_end.to_string());
        self.file_document(document_id).await?;

        let on_statement: HashSet<i64> = placed.lines.iter().copied().collect();
        let not_on_statement: Vec<BankTransaction> = self
            .bank_transactions_of(company_id, Some(bank_account_id), None, -1)
            .await?
            .into_iter()
            .filter(|t| t.posted_date >= start && t.posted_date <= end && !on_statement.contains(&t.id))
            .collect();

        let check = self.reconcile_statement(actor, company_id, document_id).await?;
        let reconciliation = match check.reconciliation_id {
            Some(id) if check.status == "reconciled" => self.reconciliations(company_id, bank_account_id).await?.into_iter().find(|r| r.id == id),
            _ => None,
        };
        let reconciliation_note = if reconciliation.is_some() { "the books agree with the statement".to_string() } else { format!("not reconciled: {}", check.summary) };

        Ok(StatementOutcome {
            document: self.document(company_id, document_id).await?,
            bank_account_id,
            reader: statement.reader,
            period_start: start,
            period_end: end,
            opening_cents: statement.opening_cents,
            closing_cents: statement.closing_cents,
            lines: statement.lines.len() as i64,
            already_in_books: placed.already_in_books,
            imported: placed.imported,
            details_added: placed.details_added,
            not_on_statement,
            reconciliation,
            reconciliation_note,
            check,
        })
    }
}
