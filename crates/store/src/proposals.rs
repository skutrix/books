//! The propose → review → post workflow. Nothing reaches the ledger or the
//! rule set except by a proposal being approved here.

use skutrix_books_core::ledger::{AccountDraft, BatchDraft, EntryDraft, LineDraft, SplitPart};
use skutrix_books_core::policy::{allowed, ensure, ensure_can_review, rejection_outcome, Action, Proposer};
use skutrix_books_core::question::{Choice, Question};
use skutrix_books_core::rules::RuleDraft;
use skutrix_books_core::statements::StatementReading;
use skutrix_books_core::{Actor, CoreError, ProposalKind, ProposalStatus, Role};
use chrono::NaiveDate;
use sqlx::SqliteConnection;

use crate::bank::apply_rules;
use crate::documents::{link_document, EvidenceTarget, LINE_EVIDENCE};
use crate::journal::{post_entry, post_entry_reversing};
use crate::missing::{proposal_waits, waits_for_document};
use crate::{not_found, now, EntryPage, Proposal, ProposalDetail, ProposalEvent, Store, StoreError, StoreResult};

/// Proposals `p` as they are listed. What follows narrows them down.
fn proposals_sql(narrow: &str) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(format!(
        "SELECT p.*, {} AS waits_for_document, t.label AS proposed_by_label, t.role AS proposed_by_role
         FROM proposals p JOIN api_tokens t ON t.id = p.proposed_by WHERE {narrow}",
        waits_for_document()
    ))
}

fn bad<T>(msg: impl Into<String>) -> StoreResult<T> {
    Err(StoreError::Core(CoreError::Invalid(msg.into())))
}

/// Turns the unique-index failure into a message that says what to do.
fn live_proposal_conflict(err: sqlx::Error) -> StoreError {
    match StoreError::from(err) {
        StoreError::Conflict(m) if m.contains("bank_transaction_id") => {
            StoreError::Conflict("this bank transaction already has a pending or posted proposal".into())
        }
        StoreError::Conflict(m) if m.contains("document_id") => StoreError::Conflict("this statement already has a reading that is approved or waits for a decision".into()),
        other => other,
    }
}

pub(crate) async fn add_event(conn: &mut SqliteConnection, proposal_id: i64, actor_id: i64, action: &str, note: &str) -> StoreResult<()> {
    sqlx::query("INSERT INTO proposal_events (proposal_id, at, actor_id, action, note) VALUES (?1, ?2, ?3, ?4, ?5)")
        .bind(proposal_id)
        .bind(now())
        .bind(actor_id)
        .bind(action)
        .bind(note)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn ensure_account(conn: &mut SqliteConnection, company_id: i64, account_id: i64) -> StoreResult<()> {
    let row: Option<(i64, bool)> = sqlx::query_as("SELECT company_id, is_active FROM accounts WHERE id = ?1")
        .bind(account_id)
        .fetch_optional(&mut *conn)
        .await?;
    match row {
        Some((owner, true)) if owner == company_id => Ok(()),
        Some((owner, false)) if owner == company_id => bad(format!("account {account_id} is inactive")),
        _ => bad(format!("account {account_id} does not exist in this company")),
    }
}

/// Checks a payload against the current books before it is stored or applied.
pub(crate) async fn validate_payload(
    conn: &mut SqliteConnection,
    company_id: i64,
    kind: ProposalKind,
    payload: &serde_json::Value,
    bank_transaction_id: Option<i64>,
) -> StoreResult<()> {
    match kind {
        ProposalKind::JournalEntry => {
            let draft: EntryDraft =
                serde_json::from_value(payload.clone()).map_err(|e| CoreError::Invalid(format!("journal entry payload: {e}")))?;
            draft.validate()?;
            for line in &draft.lines {
                ensure_account(conn, company_id, line.account_id).await?;
            }
            if let Some(target) = reversal_target(payload) {
                ensure_reversible(conn, company_id, target, &draft).await?;
            }
            crate::payments::ensure_proposed(conn, company_id, payload, bank_transaction_id).await?;
            if let Some(document_id) = receipt_of(payload) {
                ensure_receipt(conn, company_id, document_id, bank_transaction_id).await?;
            }
            if let Some(txn_id) = bank_transaction_id {
                let row: Option<(i64, i64, i64)> = sqlx::query_as(
                    "SELECT t.company_id, t.amount_cents, b.ledger_account_id
                     FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id WHERE t.id = ?1",
                )
                .bind(txn_id)
                .fetch_optional(&mut *conn)
                .await?;
                let Some((owner, amount, ledger_account)) = row else { return not_found(format!("bank transaction {txn_id}")) };
                if owner != company_id {
                    return not_found(format!("bank transaction {txn_id}"));
                }
                let matched: Option<i64> =
                    sqlx::query_scalar("SELECT entry_id FROM bank_matches WHERE bank_transaction_id = ?1").bind(txn_id).fetch_optional(&mut *conn).await?;
                if let Some(entry) = matched {
                    return Err(StoreError::Conflict(format!("this bank line is already in the ledger: it is linked to journal entry {entry}")));
                }
                let on_bank: i64 = draft.lines.iter().filter(|l| l.account_id == ledger_account).map(|l| l.amount_cents).sum();
                if on_bank != amount {
                    return bad(format!(
                        "the entry must move {amount} cents through the bank's ledger account {ledger_account} to match the bank transaction, but it moves {on_bank}"
                    ));
                }
            }
        }
        ProposalKind::Account => {
            if bank_transaction_id.is_some() {
                return bad("an account proposal cannot be tied to a bank transaction");
            }
            let draft: AccountDraft = serde_json::from_value(payload.clone()).map_err(|e| CoreError::Invalid(format!("account payload: {e}")))?;
            crate::setup::ensure_new_account(conn, company_id, &draft).await?;
        }
        ProposalKind::JournalBatch => {
            if bank_transaction_id.is_some() {
                return bad("a batch cannot be tied to a bank transaction");
            }
            let draft: BatchDraft = serde_json::from_value(payload.clone()).map_err(|e| CoreError::Invalid(format!("batch payload: {e}")))?;
            draft.validate()?;
            let mut seen = std::collections::HashSet::new();
            for line in draft.entries.iter().flat_map(|e| &e.lines) {
                if seen.insert(line.account_id) {
                    ensure_account(conn, company_id, line.account_id).await?;
                }
            }
        }
        ProposalKind::Rule => {
            if bank_transaction_id.is_some() {
                return bad("a rule proposal cannot be tied to a bank transaction");
            }
            let draft: RuleDraft = serde_json::from_value(payload.clone()).map_err(|e| CoreError::Invalid(format!("rule payload: {e}")))?;
            draft.validate()?;
            ensure_account(conn, company_id, draft.account_id).await?;
        }
        ProposalKind::StatementReading => {
            if bank_transaction_id.is_some() {
                return bad("a statement's reading cannot be tied to a bank transaction");
            }
            crate::statements::ensure_reading(conn, company_id, &reading_of(payload)?).await?;
        }
    }
    Ok(())
}

fn reading_of(payload: &serde_json::Value) -> StoreResult<StatementReading> {
    Ok(serde_json::from_value(payload.clone()).map_err(|e| CoreError::Invalid(format!("statement reading payload: {e}")))?)
}

/// The document a proposal is about: the statement that was read.
fn document_of(kind: ProposalKind, payload: &serde_json::Value) -> Option<i64> {
    payload.get("document_id").and_then(|v| v.as_i64()).filter(|_| kind == ProposalKind::StatementReading)
}

/// Holds an assistant to what it says about evidence: a reason that rests on an attached document needs one attached
/// to this bank line. The owner may write what they like.
async fn ensure_evidence(conn: &mut SqliteConnection, actor: &Actor, bank_transaction_id: Option<i64>, text: &str) -> StoreResult<()> {
    let Some(line) = bank_transaction_id else { return Ok(()) };
    if matches!(actor.role, Role::Human | Role::System) || !skutrix_books_core::claims::claims_attachment(text) {
        return Ok(());
    }
    let attached: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {}", LINE_EVIDENCE.replace("{t}", "?1")))).bind(line).fetch_one(conn).await?;
    if attached > 0 {
        return Ok(());
    }
    bad(format!(
        "your text says a document is attached, but none is attached to bank line {line}. If you found the document for this very payment, attach it first. If you mean another payment's document, say so and name it by number (\"document #12, for last month's charge\"). Otherwise give the reason without it"
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_proposal(
    conn: &mut SqliteConnection,
    company_id: i64,
    kind: ProposalKind,
    payload: &serde_json::Value,
    rationale: &str,
    bank_transaction_id: Option<i64>,
    origin_rule_id: Option<i64>,
    actor_id: i64,
) -> StoreResult<i64> {
    let id = sqlx::query(
        "INSERT INTO proposals (company_id, kind, status, payload, rationale, bank_transaction_id, origin_rule_id, proposed_by, proposed_at, document_id)
         VALUES (?1, ?2, 'proposed', ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )
    .bind(company_id)
    .bind(kind.as_str())
    .bind(payload.to_string())
    .bind(rationale)
    .bind(bank_transaction_id)
    .bind(origin_rule_id)
    .bind(actor_id)
    .bind(now())
    .bind(document_of(kind, payload))
    .execute(&mut *conn)
    .await
    .map_err(live_proposal_conflict)?
    .last_insert_rowid();
    add_event(conn, id, actor_id, "proposed", rationale).await?;
    Ok(id)
}

/// Marks a proposal posted and records who approved it.
pub(crate) async fn mark_posted(
    conn: &mut SqliteConnection,
    proposal_id: i64,
    reviewer_id: i64,
    note: &str,
    entry_id: Option<i64>,
    rule_id: Option<i64>,
) -> StoreResult<()> {
    sqlx::query(
        "UPDATE proposals SET status = 'posted', reviewed_by = ?1, reviewed_at = ?2, review_note = ?3, result_entry_id = ?4, result_rule_id = ?5
         WHERE id = ?6",
    )
    .bind(reviewer_id)
    .bind(now())
    .bind(note)
    .bind(entry_id)
    .bind(rule_id)
    .bind(proposal_id)
    .execute(&mut *conn)
    .await?;
    add_event(conn, proposal_id, reviewer_id, "approved", note).await
}

pub(crate) async fn set_review_outcome(conn: &mut SqliteConnection, id: i64, actor: &Actor, outcome: ProposalStatus, note: &str) -> StoreResult<()> {
    sqlx::query("UPDATE proposals SET status = ?1, reviewed_by = ?2, reviewed_at = ?3, review_note = ?4, question = NULL, choices = NULL WHERE id = ?5")
        .bind(outcome.as_str())
        .bind(actor.token_id)
        .bind(now())
        .bind(note)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    add_event(conn, id, actor.token_id, outcome.as_str(), note).await
}

/// How many earlier proposals about the same thing an agent reviewer turned
/// down: the same bank transaction, the same statement, or a rule with the same pattern.
///
/// Each agent run has its own token, so a later maker run cannot revise an
/// earlier run's rejected proposal and files a new one instead. Starting the
/// new proposal at this count keeps the limit of one revision: the next
/// rejection by a reviewer goes to the owner. A rejection by the owner does
/// not count, so the owner's decision starts the line afresh.
async fn earlier_agent_rejections(
    conn: &mut SqliteConnection,
    new_id: i64,
    company_id: i64,
    kind: ProposalKind,
    payload: &serde_json::Value,
    bank_transaction_id: Option<i64>,
) -> StoreResult<i64> {
    const TURNED_DOWN: &str = "p.id <> ?1 AND p.company_id = ?2 AND p.status IN ('rejected','withdrawn')
         AND EXISTS (SELECT 1 FROM api_tokens t WHERE t.id = p.reviewed_by AND t.role = 'reviewer')";
    let count = match (bank_transaction_id, kind) {
        (Some(txn), _) => {
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM proposals p WHERE {TURNED_DOWN} AND p.bank_transaction_id = ?3")))
                .bind(new_id)
                .bind(company_id)
                .bind(txn)
                .fetch_one(&mut *conn)
                .await?
        }
        (None, ProposalKind::Rule) => {
            let pattern = payload.get("pattern").and_then(|p| p.as_str()).unwrap_or_default().trim().to_lowercase();
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM proposals p WHERE {TURNED_DOWN} AND p.kind = 'rule' AND lower(trim(json_extract(p.payload, '$.pattern'))) = ?3"
            )))
            .bind(new_id)
            .bind(company_id)
            .bind(pattern)
            .fetch_one(&mut *conn)
            .await?
        }
        (None, ProposalKind::StatementReading) => {
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM proposals p WHERE {TURNED_DOWN} AND p.document_id = ?3")))
                .bind(new_id)
                .bind(company_id)
                .bind(document_of(kind, payload))
                .fetch_one(&mut *conn)
                .await?
        }
        // A free-standing journal entry has nothing to match an earlier one by.
        (None, _) => 0,
    };
    Ok(count)
}

/// The line that says what a bank line was for, when there is exactly one: the one an answer can move to another account.
async fn category_line(conn: &mut SqliteConnection, kind: ProposalKind, payload: &serde_json::Value, bank_transaction_id: Option<i64>) -> StoreResult<Option<usize>> {
    let (ProposalKind::JournalEntry, Some(txn)) = (kind, bank_transaction_id) else { return Ok(None) };
    let on_bank: i64 = sqlx::query_scalar("SELECT b.ledger_account_id FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id WHERE t.id = ?1")
        .bind(txn)
        .fetch_one(&mut *conn)
        .await?;
    let lines = payload.get("lines").and_then(|l| l.as_array()).map(Vec::as_slice).unwrap_or_default();
    let mut others = lines.iter().enumerate().filter(|(_, l)| l["account_id"].as_i64() != Some(on_bank)).map(|(i, _)| i);
    Ok(others.next().filter(|_| others.next().is_none()))
}

/// Books the proposal's bank line to another account and says so. `None` when it already is.
async fn change_category(conn: &mut SqliteConnection, p: &mut Loaded, account_id: i64) -> StoreResult<Option<String>> {
    let Some(line) = category_line(conn, p.kind, &p.payload, p.bank_transaction_id).await? else {
        return bad("the account can only be changed on an entry that books one bank line to one account");
    };
    let slot = &mut p.payload["lines"][line]["account_id"];
    let Some(before) = slot.as_i64().filter(|before| *before != account_id) else { return Ok(None) };
    *slot = account_id.into();
    crate::payments::forget_invoices(&mut p.payload);
    ensure_account(conn, p.company_id, account_id).await?;
    if category_line(conn, p.kind, &p.payload, p.bank_transaction_id).await?.is_none() {
        return bad("the category account cannot be the bank's own ledger account");
    }
    let mut names = Vec::new();
    for id in [account_id, before] {
        names.push(sqlx::query_scalar::<_, String>("SELECT code || ' ' || name FROM accounts WHERE id = ?1").bind(id).fetch_one(&mut *conn).await?);
    }
    Ok(Some(format!("Booked to {} instead of {}.", names[0], names[1])))
}

/// The entry a journal-entry proposal cancels, if it is a reversal.
fn reversal_target(payload: &serde_json::Value) -> Option<i64> {
    payload.get("reverses_entry_id").and_then(|v| v.as_i64())
}

/// The document an entry without a bank line is proposed from. It is attached to the entry when that is posted.
fn receipt_of(payload: &serde_json::Value) -> Option<i64> {
    payload.get("document_id").and_then(|v| v.as_i64())
}

async fn ensure_receipt(conn: &mut SqliteConnection, company_id: i64, document_id: i64, bank_transaction_id: Option<i64>) -> StoreResult<()> {
    if bank_transaction_id.is_some() {
        return bad("attach the document to the bank line with attach_document instead of naming it in the entry");
    }
    let attached: Option<i64> = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL) FROM documents d WHERE d.id = ?1 AND d.company_id = ?2",
    )
    .bind(document_id)
    .bind(company_id)
    .fetch_optional(conn)
    .await?;
    match attached {
        None => not_found(format!("document {document_id}")),
        Some(0) => Ok(()),
        Some(_) => bad("this document already supports a record, so the expense is in the books already"),
    }
}

/// A reversal must mirror a posted entry of this company exactly, and an entry can be reversed once.
pub(crate) async fn ensure_reversible(conn: &mut SqliteConnection, company_id: i64, target: i64, draft: &EntryDraft) -> StoreResult<()> {
    let row: Option<(i64, Option<i64>, i64)> = sqlx::query_as(
        "SELECT e.company_id, e.reverses_entry_id,
                (SELECT COUNT(*) FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
         FROM journal_entries e WHERE e.id = ?1 AND e.posted = 1",
    )
    .bind(target)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((owner, is_reversal, reversed)) = row else { return not_found(format!("journal entry {target}")) };
    if owner != company_id {
        return not_found(format!("journal entry {target}"));
    }
    if is_reversal.is_some() {
        return bad("this entry is itself a reversal; to restore the original, post it again as a new entry");
    }
    if reversed > 0 {
        return Err(StoreError::Conflict("this entry has already been reversed".into()));
    }
    crate::invoices::ensure_not_of_invoice(conn, target).await?;
    let original: Vec<(i64, i64)> = sqlx::query_as("SELECT account_id, amount_cents FROM journal_lines WHERE entry_id = ?1 ORDER BY line_no")
        .bind(target)
        .fetch_all(&mut *conn)
        .await?;
    let mirrored: Vec<(i64, i64)> = draft.lines.iter().map(|l| (l.account_id, -l.amount_cents)).collect();
    if original != mirrored {
        return bad("a reversal must have the same lines as the entry it cancels, with every amount negated");
    }
    Ok(())
}

/// What an entry that the owner makes is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnEntryKind {
    ByHand,
    BankLine(i64),
    Opening,
}

struct LineToBook {
    date: NaiveDate,
    amount_cents: i64,
    description: String,
    ledger_account_id: i64,
}

struct Loaded {
    company_id: i64,
    kind: ProposalKind,
    status: ProposalStatus,
    payload: serde_json::Value,
    bank_transaction_id: Option<i64>,
    revision: i64,
    proposer: Proposer,
}

async fn load(conn: &mut SqliteConnection, id: i64) -> StoreResult<Loaded> {
    type Row = (i64, String, String, String, Option<i64>, i64, i64, Option<String>);
    let row: Option<Row> = sqlx::query_as(
        "SELECT p.company_id, p.kind, p.status, p.payload, p.bank_transaction_id, p.revision, p.proposed_by, t.job_id
         FROM proposals p JOIN api_tokens t ON t.id = p.proposed_by WHERE p.id = ?1",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((company_id, kind, status, payload, bank_transaction_id, revision, token_id, job_id)) = row else {
        return not_found(format!("proposal {id}"));
    };
    Ok(Loaded {
        company_id,
        kind: ProposalKind::parse(&kind).ok_or_else(|| CoreError::Invalid(format!("unknown proposal kind {kind}")))?,
        status: ProposalStatus::parse(&status).ok_or_else(|| CoreError::Invalid(format!("unknown proposal status {status}")))?,
        payload: serde_json::from_str(&payload).map_err(|e| CoreError::Invalid(format!("stored payload: {e}")))?,
        bank_transaction_id,
        revision,
        proposer: Proposer { token_id, job_id },
    })
}

impl Store {
    pub(crate) async fn propose(
        &self,
        actor: &Actor,
        company_id: i64,
        kind: ProposalKind,
        payload: serde_json::Value,
        rationale: &str,
        bank_transaction_id: Option<i64>,
    ) -> StoreResult<ProposalDetail> {
        ensure(actor, Action::Propose)?;
        if rationale.trim().is_empty() {
            return bad("a rationale is required: say why this is the right treatment");
        }
        self.company(company_id).await?;
        let id = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            validate_payload(&mut tx, company_id, kind, &payload, bank_transaction_id).await?;
            ensure_evidence(&mut tx, actor, bank_transaction_id, rationale).await?;
            let id = insert_proposal(&mut tx, company_id, kind, &payload, rationale.trim(), bank_transaction_id, None, actor.token_id).await?;
            let earlier = earlier_agent_rejections(&mut tx, id, company_id, kind, &payload, bank_transaction_id).await?;
            if earlier > 0 {
                sqlx::query("UPDATE proposals SET revision = ?1 WHERE id = ?2").bind(earlier).bind(id).execute(&mut *tx).await?;
            }
            tx.commit().await?;
            id
        };
        self.proposal(id).await
    }

    pub async fn propose_journal_entry(
        &self,
        actor: &Actor,
        company_id: i64,
        draft: &EntryDraft,
        rationale: &str,
        bank_transaction_id: Option<i64>,
    ) -> StoreResult<ProposalDetail> {
        let payload = serde_json::to_value(draft).expect("draft serializes");
        self.propose(actor, company_id, ProposalKind::JournalEntry, payload, rationale, bank_transaction_id).await
    }

    /// What an entry for a bank line is made from. Refused for a line the owner keeps out of the books.
    async fn line_to_book(&self, company_id: i64, bank_transaction_id: i64) -> StoreResult<LineToBook> {
        let row: Option<(i64, String, i64, String, i64)> = sqlx::query_as(
            "SELECT t.company_id, t.posted_date, t.amount_cents, t.description, b.ledger_account_id
             FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id WHERE t.id = ?1",
        )
        .bind(bank_transaction_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((_, date, amount_cents, description, ledger_account_id)) = row.filter(|(owner, ..)| *owner == company_id) else {
            return not_found(format!("bank transaction {bank_transaction_id}"));
        };
        let excluded: Option<i64> = sqlx::query_scalar("SELECT 1 FROM bank_exclusions WHERE bank_transaction_id = ?1").bind(bank_transaction_id).fetch_optional(&self.pool).await?;
        if excluded.is_some() {
            return bad("the owner has excluded this line from the books; it is not to be categorized");
        }
        let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|e| CoreError::Invalid(format!("stored date: {e}")))?;
        Ok(LineToBook { date, amount_cents, description, ledger_account_id })
    }

    /// Proposes the two-line entry that books a bank transaction against `account_id`.
    pub async fn propose_categorization(
        &self,
        actor: &Actor,
        company_id: i64,
        bank_transaction_id: i64,
        account_id: i64,
        memo: Option<&str>,
        rationale: &str,
    ) -> StoreResult<ProposalDetail> {
        let line = self.line_to_book(company_id, bank_transaction_id).await?;
        if account_id == line.ledger_account_id {
            return bad("the category account cannot be the bank's own ledger account");
        }
        let memo = memo.map(str::trim).filter(|m| !m.is_empty()).map(String::from).unwrap_or(line.description);
        let draft = EntryDraft::for_bank_transaction(line.date, memo, line.ledger_account_id, account_id, line.amount_cents);
        self.propose_journal_entry(actor, company_id, &draft, rationale, Some(bank_transaction_id)).await
    }

    /// Proposes an entry that cancels a posted entry: the same lines with every amount negated.
    /// `entry_date` defaults to the original's date; use a later date when the original's period is locked.
    pub async fn propose_reversal(&self, actor: &Actor, entry_id: i64, entry_date: Option<NaiveDate>, rationale: &str) -> StoreResult<ProposalDetail> {
        let original = self.journal_entry(entry_id).await?;
        let date = match entry_date {
            Some(date) => date,
            None => NaiveDate::parse_from_str(&original.entry_date, "%Y-%m-%d").map_err(|e| CoreError::Invalid(format!("stored date: {e}")))?,
        };
        let draft = EntryDraft {
            entry_date: date,
            memo: format!("Reversal of entry #{} ({}): {}", original.seq, original.entry_date, original.memo),
            lines: original.lines.iter().map(|l| LineDraft { account_id: l.account_id, amount_cents: -l.amount_cents, memo: l.memo.clone() }).collect(),
        };
        let mut payload = serde_json::to_value(&draft).expect("draft serializes");
        payload["reverses_entry_id"] = entry_id.into();
        self.propose(actor, original.company_id, ProposalKind::JournalEntry, payload, rationale, None).await
    }

    pub async fn propose_account(&self, actor: &Actor, company_id: i64, draft: &AccountDraft, rationale: &str) -> StoreResult<ProposalDetail> {
        let payload = serde_json::to_value(draft).expect("account serializes");
        self.propose(actor, company_id, ProposalKind::Account, payload, rationale, None).await
    }

    /// Proposes many journal entries to be reviewed and posted together, all or none.
    pub async fn propose_journal_batch(&self, actor: &Actor, company_id: i64, draft: &BatchDraft, rationale: &str) -> StoreResult<ProposalDetail> {
        let payload = serde_json::to_value(draft).expect("batch serializes");
        self.propose(actor, company_id, ProposalKind::JournalBatch, payload, rationale, None).await
    }

    pub async fn propose_rule(&self, actor: &Actor, company_id: i64, draft: &RuleDraft, rationale: &str) -> StoreResult<ProposalDetail> {
        let payload = serde_json::to_value(draft).expect("rule serializes");
        self.propose(actor, company_id, ProposalKind::Rule, payload, rationale, None).await
    }

    /// Replaces a rejected proposal's content and sends it back for review.
    pub async fn revise_proposal(&self, actor: &Actor, id: i64, payload: serde_json::Value, rationale: &str) -> StoreResult<ProposalDetail> {
        ensure(actor, Action::Propose)?;
        if rationale.trim().is_empty() {
            return bad("a rationale is required: say what changed and why");
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let p = load(&mut tx, id).await?;
            if actor.role != Role::Human && actor.token_id != p.proposer.token_id {
                return Err(CoreError::Forbidden("only the session that made a proposal may revise it".into()).into());
            }
            if p.status != ProposalStatus::Rejected {
                return bad(format!("only rejected proposals can be revised; this one is '{}'", p.status));
            }
            if document_of(p.kind, &payload) != document_of(p.kind, &p.payload) {
                return bad("a revised reading must be of the same document");
            }
            validate_payload(&mut tx, p.company_id, p.kind, &payload, p.bank_transaction_id).await?;
            ensure_evidence(&mut tx, actor, p.bank_transaction_id, rationale).await?;
            sqlx::query(
                "UPDATE proposals SET status = 'proposed', payload = ?1, rationale = ?2, revision = revision + 1,
                        reviewed_by = NULL, reviewed_at = NULL, review_note = NULL, question = NULL, choices = NULL WHERE id = ?3",
            )
            .bind(payload.to_string())
            .bind(rationale.trim())
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(live_proposal_conflict)?;
            add_event(&mut tx, id, actor.token_id, "revised", rationale.trim()).await?;
            tx.commit().await?;
        }
        self.proposal(id).await
    }

    pub async fn withdraw_proposal(&self, actor: &Actor, id: i64, note: &str) -> StoreResult<ProposalDetail> {
        ensure(actor, Action::Propose)?;
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let p = load(&mut tx, id).await?;
            if actor.role != Role::Human && actor.token_id != p.proposer.token_id {
                return Err(CoreError::Forbidden("only the session that made a proposal may withdraw it".into()).into());
            }
            if matches!(p.status, ProposalStatus::Posted | ProposalStatus::Withdrawn) {
                return bad(format!("a '{}' proposal cannot be withdrawn", p.status));
            }
            sqlx::query("UPDATE proposals SET status = 'withdrawn' WHERE id = ?1").bind(id).execute(&mut *tx).await?;
            add_event(&mut tx, id, actor.token_id, "withdrawn", note).await?;
            tx.commit().await?;
        }
        self.proposal(id).await
    }

    /// Posts an entry the owner made.
    pub async fn record_journal_entry(&self, actor: &Actor, company_id: i64, draft: &EntryDraft, reason: &str) -> StoreResult<EntryPage> {
        self.record_own_entry(actor, company_id, draft, reason, OwnEntryKind::ByHand).await
    }

    /// Posts a bank line that the owner divided over several accounts.
    pub async fn record_split(&self, actor: &Actor, company_id: i64, bank_transaction_id: i64, parts: &[SplitPart], memo: &str, reason: &str) -> StoreResult<EntryPage> {
        ensure(actor, Action::Administer)?;
        let line = self.line_to_book(company_id, bank_transaction_id).await?;
        let memo = Some(memo.trim()).filter(|m| !m.is_empty()).map_or(line.description, String::from);
        let draft = EntryDraft::for_split_transaction(line.date, memo, line.ledger_account_id, line.amount_cents, parts)?;
        self.record_own_entry(actor, company_id, &draft, reason, OwnEntryKind::BankLine(bank_transaction_id)).await
    }

    /// The proposal that keeps the reason is written and approved in the same transaction, so an entry that
    /// cannot be posted leaves nothing behind for someone to review.
    pub(crate) async fn record_own_entry(&self, actor: &Actor, company_id: i64, draft: &EntryDraft, reason: &str, kind: OwnEntryKind) -> StoreResult<EntryPage> {
        ensure(actor, Action::Administer)?;
        let reason = reason.trim();
        if reason.is_empty() {
            return bad("say why this entry is needed; the reason is kept with it");
        }
        let bank_transaction_id = if let OwnEntryKind::BankLine(id) = kind { Some(id) } else { None };
        let mut payload = serde_json::to_value(draft).expect("draft serializes");
        if kind == OwnEntryKind::Opening {
            payload[crate::opening::MARK] = true.into();
        }
        let entry_id = {
            let _guard = self.write.lock().await;
            // Read under the lock, so that the period cannot be closed in between.
            if let Some(through) = self.company(company_id).await?.locked_through {
                if draft.entry_date.format("%Y-%m-%d").to_string() <= through {
                    let instead = match kind {
                        OwnEntryKind::ByHand => "; choose a later date",
                        OwnEntryKind::BankLine(_) => "; this bank line is from a closed period",
                        OwnEntryKind::Opening => "; opening balances have to be set before a period is locked",
                    };
                    return bad(format!("the books are locked through {through}, so nothing can be posted on {}{instead}", draft.entry_date));
                }
            }
            let mut tx = self.begin_write().await?;
            if kind == OwnEntryKind::Opening {
                crate::opening::ensure_can_open(&mut tx, company_id, draft.entry_date).await?;
            }
            validate_payload(&mut tx, company_id, ProposalKind::JournalEntry, &payload, bank_transaction_id).await?;
            let id = insert_proposal(&mut tx, company_id, ProposalKind::JournalEntry, &payload, reason, bank_transaction_id, None, actor.token_id).await?;
            let entry_id = post_entry(&mut tx, company_id, draft, Some(id), bank_transaction_id, actor.token_id).await?;
            mark_posted(&mut tx, id, actor.token_id, "Entered and approved by the owner", Some(entry_id), None).await?;
            // The new entry may be the other side of a line already imported.
            crate::reconcile::auto_match_company(&mut tx, company_id).await?;
            tx.commit().await?;
            entry_id
        };
        self.entry_page(company_id, entry_id).await
    }

    /// Approves a proposal and applies it in the same transaction.
    pub async fn approve_proposal(&self, actor: &Actor, id: i64, note: &str) -> StoreResult<ProposalDetail> {
        self.approve(actor, id, note, None).await
    }

    /// Approves a proposal, booked to `account_id` instead of the proposed account if one is given.
    async fn approve(&self, actor: &Actor, id: i64, note: &str, account_id: Option<i64>) -> StoreResult<ProposalDetail> {
        let mut statement = None;
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let mut p = load(&mut tx, id).await?;
            ensure_can_review(actor, &p.proposer, p.status)?;
            let mut note = note.to_string();
            if let Some(account_id) = account_id {
                if let Some(change) = change_category(&mut tx, &mut p, account_id).await? {
                    sqlx::query("UPDATE proposals SET payload = ?1 WHERE id = ?2").bind(p.payload.to_string()).bind(id).execute(&mut *tx).await?;
                    note = if note.is_empty() { change } else { format!("{note}\n\n{change}") };
                }
            }
            let note = note.as_str();
            // The books may have changed since the proposal was made.
            validate_payload(&mut tx, p.company_id, p.kind, &p.payload, p.bank_transaction_id).await?;
            ensure_evidence(&mut tx, actor, p.bank_transaction_id, note).await?;
            if !allowed(actor.role, Action::PostWithoutDocument) && proposal_waits(&mut tx, id).await? {
                return Err(CoreError::Forbidden(
                    "this expense has no invoice or receipt yet, and only the owner may post it without one. Leave it as it is: it is listed among the missing documents, and comes back for review once its document is attached".into(),
                )
                .into());
            }
            match p.kind {
                ProposalKind::JournalEntry => {
                    let reverses = reversal_target(&p.payload);
                    let receipt = receipt_of(&p.payload);
                    let draft: EntryDraft = serde_json::from_value(p.payload.clone()).map_err(|e| CoreError::Invalid(e.to_string()))?;
                    let entry_id = post_entry_reversing(&mut tx, p.company_id, &draft, Some(id), p.bank_transaction_id, reverses, actor.token_id).await?;
                    crate::payments::record_proposed(&mut tx, p.company_id, &p.payload, p.bank_transaction_id, entry_id, actor.token_id).await?;
                    mark_posted(&mut tx, id, actor.token_id, note, Some(entry_id), None).await?;
                    if let Some(document_id) = receipt {
                        link_document(&mut tx, p.proposer.token_id, document_id, EvidenceTarget::Entry(entry_id), "The document this entry was proposed from.").await?;
                    }
                    // The new entry may be the other side of a line already imported from another account.
                    crate::reconcile::auto_match_company(&mut tx, p.company_id).await?;
                }
                ProposalKind::Account => {
                    let draft: AccountDraft = serde_json::from_value(p.payload).map_err(|e| CoreError::Invalid(e.to_string()))?;
                    crate::setup::insert_account(&mut tx, p.company_id, &draft).await?;
                    mark_posted(&mut tx, id, actor.token_id, note, None, None).await?;
                }
                ProposalKind::JournalBatch => {
                    let mut draft: BatchDraft = serde_json::from_value(p.payload).map_err(|e| CoreError::Invalid(e.to_string()))?;
                    // Oldest first, keeping the given order within a day, so the ledger reads in date order.
                    draft.entries.sort_by_key(|e| e.entry_date);
                    for entry in &draft.entries {
                        post_entry(&mut tx, p.company_id, entry, Some(id), None, actor.token_id).await?;
                    }
                    mark_posted(&mut tx, id, actor.token_id, note, None, None).await?;
                }
                ProposalKind::Rule => {
                    let draft: RuleDraft = serde_json::from_value(p.payload).map_err(|e| CoreError::Invalid(e.to_string()))?;
                    let rule_id = sqlx::query(
                        "INSERT INTO rules (company_id, pattern, account_id, memo, proposal_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )
                    .bind(p.company_id)
                    .bind(skutrix_books_core::rules::normalize(&draft.pattern))
                    .bind(draft.account_id)
                    .bind(&draft.memo)
                    .bind(id)
                    .bind(now())
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| match StoreError::from(e) {
                        StoreError::Conflict(m) if m.contains("rules.") => StoreError::Conflict("a rule with this pattern already exists".into()),
                        other => other,
                    })?
                    .last_insert_rowid();
                    mark_posted(&mut tx, id, actor.token_id, note, None, Some(rule_id)).await?;
                    apply_rules(&mut tx, p.company_id).await?;
                }
                ProposalKind::StatementReading => {
                    let reading = reading_of(&p.payload)?;
                    crate::statements::place_reading(&mut tx, actor.token_id, p.company_id, &reading).await?;
                    mark_posted(&mut tx, id, actor.token_id, note, None, None).await?;
                    statement = Some(reading.document_id);
                }
            }
            tx.commit().await?;
        }
        if let Some(document_id) = statement {
            self.file_document(document_id).await?;
        }
        self.proposal(id).await
    }

    /// Rejects a proposal. An agent's second rejection of the same proposal
    /// escalates it to a human instead.
    pub async fn reject_proposal(&self, actor: &Actor, id: i64, note: &str) -> StoreResult<ProposalDetail> {
        if note.trim().is_empty() {
            return bad("a note is required: say what is wrong so it can be fixed");
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let p = load(&mut tx, id).await?;
            ensure_can_review(actor, &p.proposer, p.status)?;
            let outcome = if actor.role == Role::Human { ProposalStatus::Rejected } else { rejection_outcome(p.revision) };
            set_review_outcome(&mut tx, id, actor, outcome, note.trim()).await?;
            // A statement whose reading the owner turns down is not read again unless they ask for it.
            if let (Role::Human, Some(document_id)) = (actor.role, document_of(p.kind, &p.payload)) {
                sqlx::query("UPDATE documents SET checked_at = ?2, checked_by = ?3 WHERE id = ?1").bind(document_id).bind(now()).bind(actor.token_id).execute(&mut *tx).await?;
            }
            tx.commit().await?;
        }
        let proposal = self.proposal(id).await?;
        // Read once more, now with the reviewer's note. A second refusal is the owner's to decide, so this ends.
        if proposal.reading.is_some() && proposal.proposal.status == ProposalStatus::Rejected.as_str() {
            self.queue_document_look(proposal.proposal.company_id).await?;
        }
        Ok(proposal)
    }

    /// Hands a proposal to a human without deciding it, with a question to answer if there is one.
    pub async fn escalate_proposal(&self, actor: &Actor, id: i64, note: &str, question: Option<&Question>) -> StoreResult<ProposalDetail> {
        if note.trim().is_empty() {
            return bad("a note is required: say what the human needs to decide");
        }
        if let Some(question) = question {
            question.validate()?;
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let p = load(&mut tx, id).await?;
            if p.status != ProposalStatus::Proposed {
                return bad(format!("only proposals awaiting review can be escalated; this one is '{}'", p.status));
            }
            ensure_can_review(actor, &p.proposer, p.status)?;
            set_review_outcome(&mut tx, id, actor, ProposalStatus::Escalated, note.trim()).await?;
            if let Some(question) = question {
                for account_id in question.choices.iter().filter_map(|c| c.account_id) {
                    // A choice that could not be carried out is refused now, while the reviewer can still fix it.
                    let mut tried = load(&mut tx, id).await?;
                    if change_category(&mut tx, &mut tried, account_id).await?.is_none() {
                        return bad(format!("account {account_id} is the one already proposed; leave account_id out of that choice"));
                    }
                }
                let choices: Vec<Choice> = question.choices.iter().map(|c| Choice { label: c.label.trim().into(), ..c.clone() }).collect();
                sqlx::query("UPDATE proposals SET question = ?1, choices = ?2 WHERE id = ?3")
                    .bind(question.text.trim())
                    .bind(serde_json::to_string(&choices).expect("choices serialize"))
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                let mut asked = question.text.trim().to_string();
                for choice in &choices {
                    asked += &format!("\n- {}", choice.label);
                }
                add_event(&mut tx, id, actor.token_id, "asked", &asked).await?;
            }
            tx.commit().await?;
        }
        self.proposal(id).await
    }

    /// The owner's answer to an escalated proposal: one of the reviewer's choices, an account to book it to
    /// instead, or words alone. Words, and choices marked so, go back to the agents; the others post.
    pub async fn answer_proposal(&self, actor: &Actor, id: i64, choice: Option<usize>, account_id: Option<i64>, note: &str) -> StoreResult<ProposalDetail> {
        ensure(actor, Action::DecideEscalation)?;
        let asked = self.proposal(id).await?.proposal;
        if asked.status != ProposalStatus::Escalated.as_str() {
            return bad(format!("only an escalated proposal can be answered; this one is '{}'", asked.status));
        }
        let note = note.trim();
        let (account_id, send_back, text) = match (choice, account_id) {
            (Some(_), Some(_)) => return bad("answer with a choice or an account, not both"),
            (Some(i), None) => {
                let Some(c) = asked.choices.as_ref().and_then(|c| c.get(i)) else { return bad("that is not one of the choices any more; reload the page") };
                (c.account_id, c.send_back, if note.is_empty() { c.label.clone() } else { format!("{}\n\n{note}", c.label) })
            }
            (None, Some(account)) => (Some(account), false, note.to_string()),
            (None, None) => (None, true, note.to_string()),
        };
        if !send_back {
            return self.approve(actor, id, &text, account_id).await;
        }
        if text.is_empty() {
            return bad("write an answer");
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            // The owner's answer starts the line afresh, so a reviewer can again turn the proposal down once.
            let sent = sqlx::query(
                "UPDATE proposals SET status = 'proposed', revision = 0, reviewed_by = NULL, reviewed_at = NULL, review_note = NULL, question = NULL, choices = NULL
                 WHERE id = ?1 AND status = 'escalated'",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if sent.rows_affected() == 0 {
                return Err(StoreError::Conflict("this proposal has been decided in the meantime".into()));
            }
            add_event(&mut tx, id, actor.token_id, "answered", &text).await?;
            tx.commit().await?;
        }
        if asked.document_id.is_some() {
            self.queue_review(asked.company_id).await?;
        }
        self.proposal(id).await
    }

    pub async fn proposals(&self, company_id: i64, status: Option<ProposalStatus>, limit: i64) -> StoreResult<Vec<Proposal>> {
        Ok(sqlx::query_as(proposals_sql("p.company_id = ?1 AND (?2 IS NULL OR p.status = ?2) ORDER BY p.id DESC LIMIT ?3"))
            .bind(company_id)
            .bind(status.map(|s| s.as_str()))
            .bind(limit)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn proposal(&self, id: i64) -> StoreResult<ProposalDetail> {
        let proposal: Option<Proposal> = sqlx::query_as(proposals_sql("p.id = ?1")).bind(id).fetch_optional(&self.pool).await?;
        let Some(proposal) = proposal else { return not_found(format!("proposal {id}")) };
        let events: Vec<ProposalEvent> = sqlx::query_as(
            "SELECT e.id, e.at, e.actor_id, t.label AS actor_label, t.role AS actor_role, e.action, e.note
             FROM proposal_events e JOIN api_tokens t ON t.id = e.actor_id WHERE e.proposal_id = ?1 ORDER BY e.id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let bank_transaction = match proposal.bank_transaction_id {
            Some(txn) => self.bank_transaction(proposal.company_id, txn).await?,
            None => None,
        };
        let category_account_id = match ProposalKind::parse(&proposal.kind) {
            Some(kind) => {
                let mut conn = self.pool.acquire().await?;
                category_line(&mut conn, kind, &proposal.payload, proposal.bank_transaction_id).await?.and_then(|line| proposal.payload["lines"][line]["account_id"].as_i64())
            }
            None => None,
        };
        let reading = match proposal.document_id {
            Some(_) => Some(crate::statements::reading_facts(&mut *self.pool.acquire().await?, proposal.company_id, &proposal.payload).await?),
            None => None,
        };
        Ok(ProposalDetail { proposal, events, bank_transaction, category_account_id, reading })
    }
}
