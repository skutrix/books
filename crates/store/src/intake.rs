//! The one way in for documents, whoever brings them: a person choosing files, an agent, a job
//! that downloads from a vendor's site, a connector reading an API.
//!
//! Each file is checked, read by fixed rules, and routed:
//! - not a kind of file that can be kept, or plainly not a financial document: turned away;
//! - the same file as one already kept: turned away, pointing at the first;
//! - a bank statement in a known layout: read into its account and reconciled;
//! - an invoice, receipt or vendor statement: attached to the payment it supports, when one
//!   payment fits by amount, date and name. Otherwise it waits, and is tried again as records
//!   arrive, until some months after its date.
//!
//! What the rules cannot decide (a scan, a photo, an odd layout) is left for an agent or the
//! owner to look at. Nothing here uses a model.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use skutrix_books_core::docfacts::{self, Facts, Financial};
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::similarity;
use skutrix_books_core::{doctext, Actor, CoreError, DocumentKind, Feed, Role};
use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;

use crate::documents::{document_event, Document, EvidenceTarget, NewDocument};
use crate::register::{months, MonthCount};
use crate::{not_found, now, Store, StoreError, StoreResult, SYSTEM_TOKEN_ID};

/// How long after its date an unattached document is still tried against new records.
pub const MATCH_DAYS: i64 = 92;
/// A vendor's statement can cover many payments, but not any number.
const MAX_STATEMENT_LINKS: usize = 12;

/// Whether postings to account `a` are expected to have a document behind them.
pub(crate) const NEEDS_DOCUMENT: &str = "COALESCE(a.needs_document, CASE WHEN a.type = 'expense'
        AND lower(a.name) NOT LIKE '%fee%' AND lower(a.name) NOT LIKE '%bank charge%' AND lower(a.name) NOT LIKE '%interest%'
        AND lower(a.name) NOT LIKE '%depreciation%' AND lower(a.name) NOT LIKE '%amortization%' AND lower(a.name) NOT LIKE '%adjustment%'
        AND lower(a.name) NOT LIKE '%payroll%' AND lower(a.name) NOT LIKE '%wages%' AND lower(a.name) NOT LIKE '%salar%' THEN 1 ELSE 0 END)";

/// The entry a bank line `t` is in the books as now, if any.
const ENTRY_OF_LINE: &str = "COALESCE((SELECT je.id FROM journal_entries je WHERE je.bank_transaction_id = t.id AND je.posted = 1 AND je.reverses_entry_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = je.id AND r.posted = 1) ORDER BY je.id DESC LIMIT 1),
        (SELECT bm.entry_id FROM bank_matches bm WHERE bm.bank_transaction_id = t.id))";

#[derive(Debug, Clone, Default)]
pub struct IntakeOptions {
    /// Attach to this record, with this note, whatever the rules would match.
    pub attach: Option<(EvidenceTarget, String)>,
    /// Keep a file the rules call not financial. Only the owner may.
    pub keep_anyway: bool,
    /// For a bank statement: the account it is of, when that cannot be told from the statement.
    pub bank_account_id: Option<i64>,
    /// Leave no record of a file that is turned away. For sources that offer many files
    /// on their own, such as a mailbox, where a list of everything not kept would bury the rest.
    pub quiet: bool,
}

/// What became of one file that was offered.
#[derive(Debug, Clone, Serialize)]
pub struct IntakeOutcome {
    pub filename: String,
    /// `kept`, `duplicate` or `rejected`.
    pub result: &'static str,
    /// Why, in words.
    pub reason: String,
    /// The document kept, or for a duplicate the one already kept.
    pub document: Option<Document>,
    /// The records it was attached to, in words.
    pub matched: Vec<String>,
    /// For a bank statement, what reading it did.
    pub statement: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Rejection {
    pub id: i64,
    pub filename: String,
    pub size_bytes: i64,
    pub source: String,
    pub cause: String,
    pub reason: String,
    pub document_id: Option<i64>,
    pub rejected_by_label: String,
    pub rejected_at: String,
}

/// A record a document might support, with why.
#[derive(Debug, Clone, Serialize)]
pub struct DocumentCandidate {
    pub entry_id: Option<i64>,
    pub bank_transaction_id: Option<i64>,
    pub date: String,
    pub amount_cents: i64,
    pub description: String,
    /// `reference` when a number quoted in the record is printed in the document, `name` when the payee's name is, else `amount`.
    pub strength: &'static str,
    pub why: String,
    /// Documents already attached to the record.
    pub documents: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct DocumentSearch {
    /// Words to look for. Exact words rank first, then documents that are merely alike.
    pub text: Option<String>,
    /// The document's date, or the end of its period, on or after this day.
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub kind: Option<DocumentKind>,
    /// Documents in which this amount is printed.
    pub amount_cents: Option<i64>,
    /// `matched`, `looking`, `unmatched`, `needs_look`, `no_charge`, `unread`, `in_review`, `filed` or `set_aside`.
    pub state: Option<String>,
    pub limit: Option<i64>,
    /// How many of the documents found to leave out, so that a long list can be read a part at a time.
    pub skip: i64,
}

/// Kept documents as the Documents page shows them.
#[derive(Debug, Clone, Serialize)]
pub struct DocumentPage {
    /// How many documents there are in each state, whatever is searched for.
    pub counts: BTreeMap<String, i64>,
    /// How many were found.
    pub shown_documents: i64,
    /// The months of the ones found, newest first. Empty when they are only alike, since the closest then come first.
    pub months: Vec<MonthCount>,
    /// All that were found, in order. Only given with the first part.
    pub ids: Vec<i64>,
    /// From `skip` on, cut to `limit`.
    pub documents: Vec<DocumentHit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocumentHit {
    #[serde(flatten)]
    pub document: Document,
    /// Higher is closer. Only comparable within one search.
    pub score: f32,
    /// True when the words themselves were found, false when the document is only alike.
    pub exact: bool,
    /// Where the words were found.
    pub snippet: String,
}

/// A file as it was offered, for the record of what was turned away.
struct Offered {
    company_id: i64,
    filename: String,
    sha256: String,
    size: i64,
    source: String,
    source_detail: String,
    by: i64,
    quiet: bool,
}

/// A record on the books' side of matching.
struct Record {
    target: EvidenceTarget,
    date: NaiveDate,
    amounts: Vec<i64>,
    text: String,
    needs_document: bool,
    kinds: Vec<String>,
}

struct Candidate<'a> {
    record: &'a Record,
    amount: i64,
    class: u8,
    distance: i64,
    why: String,
    /// The payee's name word found in the document, when that is what agreed.
    name: Option<String>,
}

fn money(cents: i64) -> String {
    format!("{}{}.{:02}", if cents < 0 { "-" } else { "" }, cents.abs() / 100, cents.abs() % 100)
}

fn parse_day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok()
}

fn matchable(kind: &str) -> bool {
    matches!(kind, "invoice" | "receipt" | "billing_statement")
}

/// The words of a search, each as a quoted prefix, so that nothing typed is taken as search syntax.
fn fts_query(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| format!("\"{}\"*", w.to_lowercase())).collect::<Vec<_>>().join(" OR ")
}

impl Store {
    /// Takes in one file. An error means nothing could be decided (no such company, not allowed);
    /// a file that is turned away is an ordinary outcome, recorded and returned.
    pub async fn intake_document(&self, actor: &Actor, company_id: i64, new: NewDocument, options: IntakeOptions) -> StoreResult<IntakeOutcome> {
        ensure(actor, Action::Propose)?;
        let company: Option<String> = sqlx::query_scalar("SELECT name FROM companies WHERE id = ?1").bind(company_id).fetch_optional(&self.pool).await?;
        let Some(company) = company else { return not_found(format!("company {company_id}")) };
        let filename = new.filename.trim().rsplit(['/', '\\']).next().unwrap_or_default().to_string();
        if filename.is_empty() {
            return Err(CoreError::Invalid("a file name is required".into()).into());
        }
        let size = new.bytes.len() as i64;
        let sha256 = hex::encode(Sha256::digest(&new.bytes));
        let offered = Offered { company_id, filename: filename.clone(), sha256: sha256.clone(), size, source: new.source.clone(), source_detail: new.source_detail.trim().to_string(), by: actor.token_id, quiet: options.quiet };

        let media_type = match doctext::media_type(&new.bytes) {
            Ok(media_type) => media_type,
            Err(e) => return self.turn_away(&offered, "unsupported", e.to_string(), None).await,
        };
        if let Some(id) = self.document_with_hash(company_id, &sha256).await? {
            let known = self.document(company_id, id).await?.document;
            let mut matched = Vec::new();
            if let Some((target, note)) = &options.attach {
                match self.attach_document(actor, company_id, id, *target, note).await {
                    Ok(detail) => matched = detail.links.iter().filter(|l| l.removed_at.is_none()).map(|l| l.target.clone()).collect(),
                    Err(StoreError::Conflict(_)) => {}
                    Err(other) => return Err(other),
                }
            }
            let reason = format!("this exact file is already kept as document #{} ({}), added {}", known.id, known.filename, &known.added_at[..10]);
            let known = self.document(company_id, id).await?.document;
            let mut outcome = self.turn_away(&offered, "duplicate", reason, Some(known)).await?;
            outcome.matched = matched;
            return Ok(outcome);
        }

        // A copy of an invoice this company sent, such as one that comes back by mail, is no document from a vendor.
        if let Some(number) = self.own_invoice(company_id, &sha256).await? {
            return self.turn_away(&offered, "own_invoice", format!("this is your own {number}, which is kept under Invoices"), None).await;
        }

        // The owner deleted this very file. A mailbox that is read again does not bring it back; someone adding it by hand does.
        if options.quiet {
            let deleted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM document_deletions WHERE company_id = ?1 AND sha256 = ?2").bind(company_id).bind(&sha256).fetch_one(&self.pool).await?;
            if deleted > 0 {
                return self.turn_away(&offered, "deleted_before", "the owner deleted this file before".to_string(), None).await;
            }
        }

        let bytes = new.bytes.clone();
        let text = tokio::task::spawn_blocking(move || doctext::extract_text(media_type, &bytes))
            .await
            .map_err(|e| CoreError::Invalid(format!("the file could not be read: {e}")))?;
        let today = chrono::Utc::now().date_naive();
        let reading = docfacts::read(text.as_deref(), &company, today);
        let declared = new.description.kind.is_some();
        if reading.financial == Financial::No && !(options.keep_anyway && actor.role == Role::Human) {
            return self.turn_away(&offered, "not_financial", format!("this does not look like a financial document: {}", reading.reason), None).await;
        }

        let description = new.description.clone();
        let added = self.add_document_with(actor, company_id, new, Some(text)).await?;
        let id = added.document.id;
        let kind = description.kind.unwrap_or(reading.kind);
        // Someone who says what a document is has looked at it; the rules alone leave a doubtful one for a look.
        let financial = if reading.financial == Financial::Yes || declared || options.keep_anyway { "yes" } else { "unclear" };
        let date = description.document_date.or(reading.document_date);
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            sqlx::query(
                "UPDATE documents SET financial = ?2, facts = ?3, kind = ?4, counterparty = CASE WHEN counterparty = '' THEN ?5 ELSE counterparty END,
                        document_date = COALESCE(document_date, ?6), amount_cents = COALESCE(amount_cents, ?7), match_until = ?8,
                        nothing_due = CASE WHEN amount_cents IS NULL THEN ?9 ELSE amount_cents = 0 END WHERE id = ?1",
            )
            .bind(id)
            .bind(financial)
            .bind(serde_json::to_string(&reading.facts).unwrap_or_default())
            .bind(kind.as_str())
            .bind(reading.counterparty.as_deref().unwrap_or(""))
            .bind(date.map(|d| d.to_string()))
            .bind(reading.total_cents)
            .bind((date.unwrap_or(today) + Duration::days(MATCH_DAYS)).to_string())
            .bind(reading.nothing_due)
            .execute(&mut *tx)
            .await?;
            document_event(&mut tx, id, SYSTEM_TOKEN_ID, "read by rules", &reading.reason).await?;
            index_document(&mut tx, id).await?;
            tx.commit().await?;
        }
        self.file_document(id).await?;

        let mut matched = Vec::new();
        let mut statement = None;
        if let Some((target, note)) = &options.attach {
            self.attach_document(actor, company_id, id, *target, note).await?;
        } else if kind == DocumentKind::Statement {
            let text = text_of(&self.pool, id).await?;
            let known_layout = text.as_deref().is_some_and(|t| skutrix_books_core::statements::read(t).is_ok_and(|s| skutrix_books_core::statements::check(&s).is_empty()));
            statement = Some(if known_layout {
                match self.statement_account(company_id, text.as_deref(), options.bank_account_id).await? {
                    Some(bank_account_id) => match self.read_statement(actor, company_id, id, Some(bank_account_id)).await {
                        Ok(done) => format!(
                            "read as a statement of {} to {}: {} line(s), {} already in the books, {} added; {}",
                            done.period_start, done.period_end, done.lines, done.already_in_books, done.imported, done.reconciliation_note
                        ),
                        Err(e) => format!("kept, but not read as a statement: {e}"),
                    },
                    None => "kept, but not read as a statement: say which bank account it is of (read_statement with bank_account_id)".to_string(),
                }
            } else if text.is_some() {
                if let Some(bank_account_id) = options.bank_account_id {
                    self.feed_of(company_id, bank_account_id).await?;
                    sqlx::query("UPDATE documents SET bank_account_id = COALESCE(bank_account_id, ?2) WHERE id = ?1").bind(id).bind(bank_account_id).execute(&self.pool).await?;
                }
                "kept. No fixed reader can read it, so an assistant has to, and another has to check what it read before any line comes in".to_string()
            } else {
                "kept, but it has no text to read, as with a scan. Download the statement from the bank as a PDF, or import the bank's CSV file".to_string()
            });
        } else if financial == "yes" && matchable(kind.as_str()) {
            matched = self.match_document(company_id, id).await?;
        }
        let document = self.document(company_id, id).await?.document;
        let reason = match document.state.as_str() {
            "matched" => "kept and attached to the record it supports".to_string(),
            "needs_look" => format!("kept, but someone has to look at it: {}", reading.reason),
            "looking" => "kept; no record fits it yet, so it will be tried again as records arrive".to_string(),
            "no_charge" => "kept; nothing was due on it, so there is no payment to attach it to".to_string(),
            "unread" => "kept; an assistant has to read it".to_string(),
            "unmatched" => "kept; no record fits it, and its date is too far back for it to be tried again automatically".to_string(),
            _ => "kept".to_string(),
        };
        Ok(IntakeOutcome { filename, result: "kept", reason, document: Some(document), matched, statement })
    }

    async fn turn_away(&self, offered: &Offered, cause: &'static str, reason: String, document: Option<Document>) -> StoreResult<IntakeOutcome> {
        let result = if cause == "duplicate" { "duplicate" } else { "rejected" };
        if offered.quiet {
            return Ok(IntakeOutcome { filename: offered.filename.clone(), result, reason, document, matched: Vec::new(), statement: None });
        }
        sqlx::query(
            "INSERT INTO document_rejections (company_id, filename, sha256, size_bytes, source, source_detail, cause, reason, document_id, rejected_by, rejected_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )
        .bind(offered.company_id)
        .bind(&offered.filename)
        .bind(&offered.sha256)
        .bind(offered.size)
        .bind(&offered.source)
        .bind(&offered.source_detail)
        .bind(cause)
        .bind(&reason)
        .bind(document.as_ref().map(|d| d.id))
        .bind(offered.by)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(IntakeOutcome { filename: offered.filename.clone(), result, reason, document, matched: Vec::new(), statement: None })
    }

    /// The bank account a statement is of: the one named, else the only one whose name carries the statement's account ending, else the only bank account.
    async fn statement_account(&self, company_id: i64, text: Option<&str>, named: Option<i64>) -> StoreResult<Option<i64>> {
        if named.is_some() {
            return Ok(named);
        }
        let accounts: Vec<(i64, String)> = sqlx::query_as(
            "SELECT b.id, b.name || ' ' || COALESCE((SELECT a.name FROM accounts a WHERE a.id = b.ledger_account_id), '') FROM bank_accounts b WHERE b.company_id = ?1 AND b.feed = ?2",
        )
        .bind(company_id)
        .bind(Feed::Bank.as_str())
        .fetch_all(&self.pool)
        .await?;
        let ending = text.and_then(|t| skutrix_books_core::statements::read(t).ok()).and_then(|s| s.account_ending);
        let by_ending: Vec<i64> = accounts.iter().filter(|(_, name)| ending.as_deref().is_some_and(|e| !e.is_empty() && name.contains(e))).map(|(id, _)| *id).collect();
        Ok(match (by_ending.as_slice(), accounts.as_slice()) {
            ([one], _) => Some(*one),
            ([], [(only, _)]) => Some(*only),
            _ => None,
        })
    }

    /// Files that were offered and turned away, newest first.
    pub async fn document_rejections(&self, company_id: i64, limit: i64) -> StoreResult<Vec<Rejection>> {
        Ok(sqlx::query_as(
            "SELECT r.id, r.filename, r.size_bytes, r.source, r.cause, r.reason, r.document_id,
                    (SELECT t.label FROM api_tokens t WHERE t.id = r.rejected_by) AS rejected_by_label, r.rejected_at
             FROM document_rejections r WHERE r.company_id = ?1 ORDER BY r.id DESC LIMIT ?2",
        )
        .bind(company_id)
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Asks of documents kept before the rules could tell whether nothing was due on them. Run when the books are opened.
    pub(crate) async fn find_free_documents(&self) -> StoreResult<()> {
        let unasked: Vec<(i64, String, Option<String>, bool)> = sqlx::query_as(
            "SELECT d.id, c.name, d.text,
                    -- What someone said about a document stands, and one attached to a record has its payment.
                    d.financial <> 'no' AND d.kind IN ('invoice','receipt','billing_statement')
                      AND NOT EXISTS (SELECT 1 FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL)
                      AND NOT (COALESCE(d.amount_cents, 0) <> 0 AND EXISTS (SELECT 1 FROM document_events e WHERE e.document_id = d.id AND e.action = 'described'))
             FROM documents d JOIN companies c ON c.id = d.company_id WHERE d.nothing_due IS NULL ORDER BY d.id",
        )
        .fetch_all(&self.pool)
        .await?;
        if unasked.is_empty() {
            return Ok(());
        }
        let today = chrono::Utc::now().date_naive();
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        for (id, company, text, open) in unasked {
            let free = open && docfacts::read(text.as_deref(), &company, today).nothing_due;
            // The total kept until now was a guess at a figure printed in passing.
            sqlx::query("UPDATE documents SET nothing_due = ?2, amount_cents = CASE WHEN ?2 THEN 0 ELSE amount_cents END, financial = CASE WHEN ?2 THEN 'yes' ELSE financial END WHERE id = ?1")
                .bind(id)
                .bind(free)
                .execute(&mut *tx)
                .await?;
            if free {
                document_event(&mut tx, id, SYSTEM_TOKEN_ID, "read by rules", "nothing was due on it, so there is no payment to look for").await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Reads and indexes documents kept before the rules could read them. Run when the books are opened.
    #[allow(clippy::type_complexity)]
    pub(crate) async fn read_unread_documents(&self) -> StoreResult<()> {
        let unread: Vec<(i64, String, Option<String>, String, Option<String>, String)> = sqlx::query_as(
            "SELECT d.id, c.name, d.text, d.kind, d.document_date, d.added_at FROM documents d JOIN companies c ON c.id = d.company_id WHERE d.facts IS NULL ORDER BY d.id",
        )
        .fetch_all(&self.pool)
        .await?;
        let today = chrono::Utc::now().date_naive();
        for (id, company, text, kind, date, added_at) in unread {
            let reading = docfacts::read(text.as_deref(), &company, today);
            let date = date.as_deref().and_then(parse_day).or(reading.document_date).or(parse_day(&added_at)).unwrap_or(today);
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            // What was already said about these documents stands; only what is missing is filled in.
            sqlx::query(
                "UPDATE documents SET facts = ?2, kind = CASE WHEN kind = 'other' THEN ?3 ELSE kind END,
                        counterparty = CASE WHEN counterparty = '' THEN ?4 ELSE counterparty END, match_until = ?5,
                        financial = CASE WHEN ?6 = 'other' AND ?7 THEN 'unclear' ELSE 'yes' END WHERE id = ?1",
            )
            .bind(id)
            .bind(serde_json::to_string(&reading.facts).unwrap_or_default())
            .bind(reading.kind.as_str())
            .bind(reading.counterparty.as_deref().unwrap_or(""))
            .bind((date + Duration::days(MATCH_DAYS)).to_string())
            .bind(&kind)
            .bind(reading.financial != Financial::Yes)
            .execute(&mut *tx)
            .await?;
            index_document(&mut tx, id).await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// Brings the search index and the retry window in line after a document's description changed, and tries to match it.
    pub(crate) async fn document_changed(&self, company_id: i64, id: i64) -> StoreResult<()> {
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            sqlx::query("UPDATE documents SET match_until = date(COALESCE(document_date, period_end, substr(added_at, 1, 10)), ?2) WHERE id = ?1")
                .bind(id)
                .bind(format!("+{MATCH_DAYS} days"))
                .execute(&mut *tx)
                .await?;
            index_document(&mut tx, id).await?;
            tx.commit().await?;
        }
        self.file_document(id).await?;
        let document = self.document(company_id, id).await?.document;
        if document.financial == "yes" && document.attached_to == 0 && matchable(&document.kind) {
            self.match_document(company_id, id).await?;
        }
        Ok(())
    }

    /// Records what a person or an agent concluded on looking at a document.
    /// `financial` keeps it; `not_financial` sets it aside; `no_record_found` says it is what it seems but no record fits it yet;
    /// `nothing_due` says that no payment will come for it.
    pub async fn review_document(&self, actor: &Actor, company_id: i64, id: i64, outcome: &str, note: &str) -> StoreResult<crate::documents::DocumentDetail> {
        ensure(actor, Action::Propose)?;
        let document = self.document(company_id, id).await?.document;
        if note.trim().is_empty() {
            return Err(CoreError::Invalid("a note is required: say what the document is and how you can tell".into()).into());
        }
        let financial = match outcome {
            "financial" | "no_record_found" | "nothing_due" => "yes",
            "not_financial" => "no",
            _ => return Err(CoreError::Invalid("outcome must be financial, not_financial, no_record_found or nothing_due".into()).into()),
        };
        if financial == "no" && document.attached_to > 0 {
            return Err(StoreError::Conflict("this document is attached to a record as its evidence, so it cannot be set aside".into()));
        }
        if outcome == "nothing_due" && document.attached_to > 0 {
            return Err(StoreError::Conflict("this document is attached to a record as its evidence, so something was paid on it".into()));
        }
        if outcome == "nothing_due" && !matchable(&document.kind) {
            return Err(CoreError::Invalid("only an invoice, a receipt or a vendor's statement can have nothing due; say what kind it is first".into()).into());
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            sqlx::query("UPDATE documents SET financial = ?2, checked_at = ?3, checked_by = ?4, nothing_due = ?5 WHERE id = ?1")
                .bind(id)
                .bind(financial)
                .bind(now())
                .bind(actor.token_id)
                .bind(outcome == "nothing_due")
                .execute(&mut *tx)
                .await?;
            let action = match outcome {
                "not_financial" => "set aside as not financial",
                "no_record_found" => "looked at: no record fits yet",
                "nothing_due" => "marked as having nothing due",
                _ => "confirmed as financial",
            };
            document_event(&mut tx, id, actor.token_id, action, note.trim()).await?;
            tx.commit().await?;
        }
        if financial == "yes" {
            self.document_changed(company_id, id).await?;
        }
        self.document(company_id, id).await
    }

    /// Every record a document could be attached to automatically, for one company.
    #[allow(clippy::type_complexity)]
    async fn records(&self, company_id: i64) -> StoreResult<Vec<Record>> {
        let lines: Vec<(i64, String, i64, String, Option<i64>, Option<bool>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT x.id, x.posted_date, x.amount_cents,
                    x.words || ' ' || COALESCE((SELECT e.memo FROM journal_entries e WHERE e.id = x.entry_id), '') || ' '
                            || COALESCE((SELECT group_concat(l.memo, ' ') FROM journal_lines l WHERE l.entry_id = x.entry_id), ''),
                    x.entry_id,
                    (SELECT MAX({NEEDS_DOCUMENT}) FROM journal_lines l JOIN accounts a ON a.id = l.account_id WHERE l.entry_id = x.entry_id AND l.amount_cents > 0)
             FROM (SELECT t.id, t.posted_date, t.amount_cents, t.description || ' ' || COALESCE(sd.details, '') AS words, {ENTRY_OF_LINE} AS entry_id
                   FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id
                   LEFT JOIN bank_line_details sd ON sd.bank_transaction_id = t.id
                   WHERE t.company_id = ?1 AND b.feed = 'bank' AND t.amount_cents < 0) x"
        )))
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let mut records: Vec<Record> = Vec::new();
        for (id, date, amount, text, entry, needs) in lines {
            let Some(date) = parse_day(&date) else { continue };
            // A line not yet in the books may well need a document; one booked to fees or the like does not.
            let needs_document = entry.is_none() || needs.unwrap_or(false);
            records.push(Record { target: EvidenceTarget::BankLine(id), date, amounts: vec![amount.abs()], text, needs_document, kinds: Vec::new() });
        }

        // Entries that no bank line stands behind: paid from outside the business's accounts, or from before the bank's records begin.
        let entries: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT e.id, e.entry_date, e.memo || ' ' || COALESCE((SELECT group_concat(l.memo, ' ') FROM journal_lines l WHERE l.entry_id = e.id), '')
             FROM journal_entries e
             WHERE e.company_id = ?1 AND e.posted = 1 AND e.reverses_entry_id IS NULL AND e.bank_transaction_id IS NULL
               AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
               AND NOT EXISTS (SELECT 1 FROM bank_matches bm WHERE bm.entry_id = e.id)",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let debits: Vec<(i64, i64, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT l.entry_id, l.amount_cents, {NEEDS_DOCUMENT} FROM journal_lines l JOIN accounts a ON a.id = l.account_id
             JOIN journal_entries e ON e.id = l.entry_id WHERE e.company_id = ?1 AND e.posted = 1 AND l.amount_cents > 0"
        )))
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let mut by_entry: HashMap<i64, (Vec<i64>, bool)> = HashMap::new();
        for (entry, amount, needs) in debits {
            let slot = by_entry.entry(entry).or_default();
            slot.0.push(amount);
            slot.1 |= needs;
        }
        for (id, date, text) in entries {
            let (Some(date), Some((amounts, needs))) = (parse_day(&date), by_entry.remove(&id)) else { continue };
            records.push(Record { target: EvidenceTarget::Entry(id), date, amounts, text, needs_document: needs, kinds: Vec::new() });
        }

        let attached: Vec<(Option<i64>, Option<i64>, String)> = sqlx::query_as(
            "SELECT l.entry_id, l.bank_transaction_id, d.kind FROM document_links l JOIN documents d ON d.id = l.document_id WHERE d.company_id = ?1 AND l.removed_at IS NULL",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let mut kinds: HashMap<EvidenceTarget, Vec<String>> = HashMap::new();
        for (entry, line, kind) in attached {
            let target = match (entry, line) {
                (Some(entry), _) => EvidenceTarget::Entry(entry),
                (_, Some(line)) => EvidenceTarget::BankLine(line),
                _ => continue,
            };
            kinds.entry(target).or_default().push(kind);
        }
        for record in &mut records {
            record.kinds = kinds.remove(&record.target).unwrap_or_default();
        }
        Ok(records)
    }

    /// The records a document could support, strongest first. `strict` leaves out those where nothing but the amount agrees.
    async fn candidates_among<'a>(&self, company_id: i64, id: i64, records: &'a [Record], strict: bool) -> StoreResult<(Document, Vec<Candidate<'a>>)> {
        let document = self.document(company_id, id).await?.document;
        if document.state == "no_charge" {
            return Ok((document, Vec::new()));
        }
        let (facts, text, company): (Option<String>, Option<String>, String) =
            sqlx::query_as("SELECT d.facts, d.text, c.name FROM documents d JOIN companies c ON c.id = d.company_id WHERE d.id = ?1").bind(id).fetch_one(&self.pool).await?;
        let facts: Facts = facts.as_deref().and_then(|f| serde_json::from_str(f).ok()).unwrap_or_default();
        let whole_period = document.kind == "billing_statement";
        // A document that names its total supports a payment of that total, not of any figure printed in it (a list price,
        // a line item). One that names none, or a statement covering many payments, is matched on every amount it prints.
        let mut amounts: BTreeSet<i64> = match facts.total_cents {
            Some(total) if !whole_period => BTreeSet::from([total]),
            _ => facts.amounts.clone(),
        };
        amounts.extend(document.amount_cents.map(i64::abs));
        let stated = document.document_date.as_deref().and_then(parse_day);
        let mut dates: Vec<NaiveDate> = facts.dates.iter().copied().collect();
        dates.extend(stated);
        dates.extend([document.period_start.as_deref().and_then(parse_day), document.period_end.as_deref().and_then(parse_day)].into_iter().flatten());
        if amounts.is_empty() || dates.is_empty() {
            return Ok((document, Vec::new()));
        }
        let squeezed = docfacts::squeeze(&format!("{} {} {} {}", text.as_deref().unwrap_or(""), document.counterparty, document.title, document.filename));
        let own = docfacts::name_words(&company);
        // Records this document was taken off are not offered again.
        let removed: HashSet<EvidenceTarget> = sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
            // Taken off an entry is taken off the bank line behind it too: that is the record the rules go by.
            "WITH gone AS (SELECT entry_id, bank_transaction_id FROM document_links WHERE document_id = ?1 AND removed_at IS NOT NULL)
             SELECT entry_id, bank_transaction_id FROM gone
             UNION SELECT NULL, e.bank_transaction_id FROM gone JOIN journal_entries e ON e.id = gone.entry_id WHERE e.bank_transaction_id IS NOT NULL
             UNION SELECT NULL, m.bank_transaction_id FROM gone JOIN bank_matches m ON m.entry_id = gone.entry_id",
        )
            .bind(id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .filter_map(|(entry, line)| entry.map(EvidenceTarget::Entry).or(line.map(EvidenceTarget::BankLine)))
            .collect();
        let (first, last) = (*dates.iter().min().expect("not empty"), *dates.iter().max().expect("not empty"));

        let mut found = Vec::new();
        for record in records {
            let Some(mut amount) = record.amounts.iter().copied().find(|a| amounts.contains(a)) else { continue };
            if removed.contains(&record.target) {
                continue;
            }
            let reference = docfacts::references(&record.text).into_iter().find(|r| squeezed.contains(r.as_str()));
            let name = docfacts::name_words(&record.text).into_iter().filter(|w| !own.contains(w)).find(|w| squeezed.contains(w.as_str()));
            let class = if reference.is_some() { 3 } else if name.is_some() { 2 } else { 1 };
            if strict && class == 1 {
                continue;
            }
            // How many days the payment is after the document's date; a statement of a period is judged against the period.
            let (ahead, behind) = if class == 3 { (60, 10) } else { (45, 3) };
            let mut anchor = "the document's date";
            let mut penalty = 0;
            let mut settles = false;
            let days = if whole_period {
                let closing = facts.closing_cents.filter(|c| *c > 0 && record.amounts.contains(c));
                if record.date < first - Duration::days(1) {
                    continue;
                } else if record.date > last + Duration::days(5) {
                    // After the period, the one payment a statement supports is the one that settles its ending balance.
                    let (Some(closing), true) = (closing, class >= 2 && record.date <= last + Duration::days(ahead)) else { continue };
                    amount = closing;
                    settles = true;
                    (record.date - last).num_days()
                } else {
                    0
                }
            } else {
                // Counted from the document's date. A later date printed in it (a due date, a "paid on") may be the day of
                // payment, so a payment right at one counts as well, a little behind one at the document's own date.
                let from_stated = stated.map(|d| (record.date - d).num_days()).filter(|d| (-behind..=ahead).contains(d));
                let from_later = dates
                    .iter()
                    .filter(|d| stated.is_none_or(|s| **d > s))
                    .map(|d| (record.date - *d).num_days())
                    .filter(|d| if stated.is_some() { (-behind..=5).contains(d) } else { (-behind..=ahead).contains(d) })
                    .min_by_key(|d| d.abs());
                match (from_stated, from_later) {
                    (Some(a), Some(b)) if b.abs() + 2 >= a.abs() => {
                        let _ = b;
                        a
                    }
                    (Some(a), None) => a,
                    (_, Some(b)) => {
                        anchor = "a date printed in the document";
                        // The document's own date is the better guide where both fit.
                        penalty = 2;
                        b
                    }
                    (None, None) => continue,
                }
            };
            let seen = match (&reference, &name) {
                (Some(reference), _) => format!("its number {reference} is printed in the document"),
                (None, Some(name)) => format!("the name \"{name}\" is in the document"),
                _ => "only the amount agrees".to_string(),
            };
            let when = match days {
                d if settles => format!("the statement's ending balance, paid {d} day(s) after its period"),
                _ if whole_period => "paid within the statement's period".to_string(),
                0 => format!("paid on {anchor}"),
                d if d > 0 => format!("paid {d} day(s) after {anchor}"),
                d => format!("paid {} day(s) before {anchor}", -d),
            };
            // A payment before the document's date is the less likely one.
            let distance = penalty + if days < 0 { -days * 3 } else { days };
            found.push(Candidate { record, amount, class, distance, why: format!("amount {}, {seen}, {when}", money(amount)), name });
        }
        let kind = document.kind.clone();
        found.sort_by_key(|c| {
            let same_kind = c.record.kinds.iter().filter(|k| **k == kind).count();
            let id = match c.record.target {
                EvidenceTarget::Entry(id) | EvidenceTarget::BankLine(id) => id,
            };
            (std::cmp::Reverse(c.class), !c.record.needs_document, same_kind, c.distance, id)
        });
        Ok((document, found))
    }

    /// Attaches a document to the record or records it supports, when the rules can tell. Returns them in words.
    async fn match_document(&self, company_id: i64, id: i64) -> StoreResult<Vec<String>> {
        let records = self.records(company_id).await?;
        self.match_among(company_id, id, &records).await
    }

    async fn match_among(&self, company_id: i64, id: i64, records: &[Record]) -> StoreResult<Vec<String>> {
        let (document, candidates) = self.candidates_among(company_id, id, records, true).await?;
        let take = if document.kind == "billing_statement" { MAX_STATEMENT_LINKS } else { 1 };
        let chosen: Vec<(EvidenceTarget, String)> = candidates.iter().take(take).map(|c| (c.record.target, c.why.clone())).collect();
        if chosen.is_empty() {
            return Ok(Vec::new());
        }
        // A document that never prints its sender's legal name is named from the payment it matched.
        let sender = if document.counterparty.is_empty() {
            let text: Option<String> = sqlx::query_scalar("SELECT text FROM documents WHERE id = ?1").bind(id).fetch_one(&self.pool).await?;
            candidates.iter().take(take).filter_map(|c| c.name.as_deref()).find_map(|name| docfacts::name_line(text.as_deref().unwrap_or(""), name))
        } else {
            None
        };
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            for (target, why) in &chosen {
                let (entry, line) = match target {
                    EvidenceTarget::Entry(entry) => (Some(*entry), None),
                    EvidenceTarget::BankLine(line) => (None, Some(*line)),
                };
                let note = format!("Matched by rule: {why}.");
                let inserted = sqlx::query("INSERT OR IGNORE INTO document_links (document_id, entry_id, bank_transaction_id, note, linked_by, linked_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
                    .bind(id)
                    .bind(entry)
                    .bind(line)
                    .bind(&note)
                    .bind(SYSTEM_TOKEN_ID)
                    .bind(now())
                    .execute(&mut *tx)
                    .await?;
                if inserted.rows_affected() > 0 {
                    document_event(&mut tx, id, SYSTEM_TOKEN_ID, "attached", &note).await?;
                }
            }
            if let Some(sender) = &sender {
                sqlx::query("UPDATE documents SET counterparty = ?2 WHERE id = ?1 AND counterparty = ''").bind(id).bind(sender).execute(&mut *tx).await?;
                document_event(&mut tx, id, SYSTEM_TOKEN_ID, "described", &format!("Sender read as \"{sender}\" from the payment it matched.")).await?;
                index_document(&mut tx, id).await?;
            }
            tx.commit().await?;
        }
        if sender.is_some() {
            self.file_document(id).await?;
        }
        Ok(self.document(company_id, id).await?.links.into_iter().filter(|l| l.removed_at.is_none()).map(|l| l.target).collect())
    }

    /// Tries every waiting document against the records again. With `all`, also those whose retry window has passed.
    /// Returns how many documents were attached.
    pub async fn match_documents(&self, company_id: i64, all: bool) -> StoreResult<i64> {
        // A vendor's statement supports several payments, the last of them made after its period, so it stays open to more.
        let waiting: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT d.id, (SELECT COUNT(*) FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL) AS links
               FROM documents d WHERE d.company_id = ?1 AND d.financial = 'yes' AND d.kind IN ('invoice','receipt','billing_statement')
               AND (d.kind = 'billing_statement' OR NOT EXISTS (SELECT 1 FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL))
               AND (?2 OR d.match_until >= date('now')) ORDER BY COALESCE(d.document_date, d.added_at), d.id",
        )
        .bind(company_id)
        .bind(all)
        .fetch_all(&self.pool)
        .await?;
        let mut attached = 0;
        let mut records = self.records(company_id).await?;
        for (id, links) in waiting {
            let matched = self.match_among(company_id, id, &records).await?;
            if matched.len() as i64 > links {
                attached += 1;
                // What was just attached changes which record the next document of its kind should go to.
                records = self.records(company_id).await?;
            }
        }
        Ok(attached)
    }

    /// The same, but at most once in a few minutes: for callers that ask often.
    pub(crate) async fn match_documents_when_due(&self, company_id: i64) -> StoreResult<()> {
        {
            let mut last = self.rematched.lock().expect("no panics while held");
            if last.get(&company_id).is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(300)) {
                return Ok(());
            }
            last.insert(company_id, std::time::Instant::now());
        }
        self.match_documents(company_id, false).await.map(|_| ())
    }

    /// The records a document might support, for a person or an agent to choose from. Includes those where only the amount agrees.
    pub async fn document_candidates(&self, company_id: i64, id: i64) -> StoreResult<Vec<DocumentCandidate>> {
        let records = self.records(company_id).await?;
        let (_, candidates) = self.candidates_among(company_id, id, &records, false).await?;
        let mut out = Vec::new();
        for c in candidates.into_iter().take(20) {
            let (entry_id, bank_transaction_id) = match c.record.target {
                EvidenceTarget::Entry(entry) => (Some(entry), None),
                EvidenceTarget::BankLine(line) => (None, Some(line)),
            };
            out.push(DocumentCandidate {
                entry_id,
                bank_transaction_id,
                date: c.record.date.to_string(),
                amount_cents: c.amount,
                description: c.record.text.split_whitespace().collect::<Vec<_>>().join(" "),
                strength: match c.class {
                    3 => "reference",
                    2 => "name",
                    _ => "amount",
                },
                why: c.why,
                documents: c.record.kinds.len() as i64,
            });
        }
        Ok(out)
    }

    /// Finds documents by date, kind, amount and words, without opening any. Words are matched exactly first
    /// (any form of search syntax is taken as plain words), then by likeness, which forgives misspellings and broken words.
    pub async fn search_documents(&self, company_id: i64, search: &DocumentSearch) -> StoreResult<Vec<DocumentHit>> {
        let mut hits = self.find_documents(company_id, search).await?;
        hits.truncate(search.limit.unwrap_or(25).clamp(1, 200) as usize);
        Ok(hits)
    }

    /// A part of the documents found, with the counts and months of all of them.
    /// What was set aside as not financial is left out until something is searched for.
    /// Documents with the very words searched for are listed newest first; ones that are only alike, when no other is found.
    pub async fn document_page(&self, company_id: i64, search: &DocumentSearch) -> StoreResult<DocumentPage> {
        let mut counts = BTreeMap::new();
        for state in sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!("SELECT state FROM ({}) d WHERE d.company_id = ?1", crate::documents::SELECT)))
            .bind(company_id)
            .fetch_all(&self.pool)
            .await?
        {
            *counts.entry(state).or_insert(0) += 1;
        }
        let everything = DocumentSearch { limit: None, skip: 0, ..search.clone() } == DocumentSearch::default();
        let mut found = self.find_documents(company_id, search).await?;
        found.retain(|h| !everything || h.document.state != "set_aside");
        let in_words = search.text.as_deref().is_some_and(|text| !fts_query(text.trim()).is_empty());
        let by_day = !in_words || found.iter().any(|h| h.exact);
        let day = |d: &Document| d.document_date.clone().or_else(|| d.period_end.clone()).unwrap_or_else(|| d.added_at.clone());
        if in_words && by_day {
            found.retain(|h| h.exact);
            found.sort_by_key(|h| std::cmp::Reverse((day(&h.document), h.document.id)));
        }
        let days: Vec<String> = if by_day { found.iter().map(|h| day(&h.document)).collect() } else { Vec::new() };
        let skip = search.skip.max(0) as usize;
        Ok(DocumentPage {
            counts,
            shown_documents: found.len() as i64,
            months: months(days.iter().map(String::as_str)),
            ids: if skip == 0 { found.iter().map(|h| h.document.id).collect() } else { Vec::new() },
            documents: found.into_iter().skip(skip).take(search.limit.unwrap_or(100).clamp(1, 5000) as usize).collect(),
        })
    }

    /// All the documents that fit, the closest first when words are searched for, else the newest.
    async fn find_documents(&self, company_id: i64, search: &DocumentSearch) -> StoreResult<Vec<DocumentHit>> {
        let rows: Vec<Document> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT * FROM ({}) d WHERE d.company_id = ?1 AND (?2 IS NULL OR d.kind = ?2)
               AND (?3 IS NULL OR COALESCE(d.period_end, d.document_date, substr(d.added_at, 1, 10)) >= ?3)
               AND (?4 IS NULL OR COALESCE(d.period_start, d.document_date, substr(d.added_at, 1, 10)) <= ?4)
               AND (?5 IS NULL OR d.amount_cents = ?5 OR EXISTS (SELECT 1 FROM documents f, json_each(f.facts, '$.amounts') j WHERE f.id = d.id AND j.value = ?5))
               AND (?6 IS NULL OR d.state = ?6)
             ORDER BY COALESCE(d.document_date, d.period_end, d.added_at) DESC, d.id DESC",
            crate::documents::SELECT
        )))
        .bind(company_id)
        .bind(search.kind.map(|k| k.as_str()))
        .bind(search.from.map(|d| d.to_string()))
        .bind(search.to.map(|d| d.to_string()))
        .bind(search.amount_cents.map(i64::abs))
        .bind(search.state.as_deref())
        .fetch_all(&self.pool)
        .await?;
        let text = search.text.as_deref().unwrap_or("").trim();
        let query = fts_query(text);
        if query.is_empty() {
            return Ok(rows.into_iter().map(|document| DocumentHit { document, score: 0.0, exact: false, snippet: String::new() }).collect());
        }
        let exact: HashMap<i64, (f64, String)> = sqlx::query_as::<_, (i64, f64, String)>(
            "SELECT rowid, bm25(document_index, 4.0, 6.0, 8.0, 1.0), snippet(document_index, -1, '[', ']', ' … ', 14) FROM document_index WHERE document_index MATCH ?1",
        )
        .bind(&query)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|(id, rank, snippet)| (id, (rank, snippet)))
        .collect();
        let vectors: HashMap<i64, Vec<u8>> = sqlx::query_as::<_, (i64, Vec<u8>)>(
            "SELECT v.document_id, v.vector FROM document_vectors v JOIN documents d ON d.id = v.document_id WHERE d.company_id = ?1 AND v.embedder = ?2",
        )
        .bind(company_id)
        .bind(similarity::DEFAULT.name())
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect();
        let asked = similarity::DEFAULT.embed(text);
        let mut hits: Vec<DocumentHit> = rows
            .into_iter()
            .filter_map(|document| {
                let alike = vectors.get(&document.id).map(|v| similarity::cosine(&asked, &similarity::from_bytes(v))).unwrap_or(0.0);
                match exact.get(&document.id) {
                    // bm25 is negative, and more so the better the match.
                    Some((rank, snippet)) => Some(DocumentHit { document, score: 1.0 + (-*rank as f32).min(50.0) / 50.0 + alike, exact: true, snippet: snippet.clone() }),
                    None if alike >= 0.08 => Some(DocumentHit { document, score: alike, exact: false, snippet: String::new() }),
                    None => None,
                }
            })
            .collect();
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        Ok(hits)
    }
}

async fn text_of(pool: &sqlx::SqlitePool, id: i64) -> StoreResult<Option<String>> {
    Ok(sqlx::query_scalar("SELECT text FROM documents WHERE id = ?1").bind(id).fetch_one(pool).await?)
}

/// Writes a document's words and likeness vector to the search index, replacing what was there.
pub(crate) async fn index_document(conn: &mut sqlx::SqliteConnection, id: i64) -> StoreResult<()> {
    let (filename, title, counterparty, kind, text): (String, String, String, String, Option<String>) =
        sqlx::query_as("SELECT filename, title, counterparty, kind, text FROM documents WHERE id = ?1").bind(id).fetch_one(&mut *conn).await?;
    let body = text.unwrap_or_default();
    sqlx::query("DELETE FROM document_index WHERE rowid = ?1").bind(id).execute(&mut *conn).await?;
    sqlx::query("INSERT INTO document_index (rowid, filename, title, counterparty, body) VALUES (?1, ?2, ?3, ?4, ?5)")
        .bind(id)
        .bind(&filename)
        .bind(&title)
        .bind(&counterparty)
        .bind(&body)
        .execute(&mut *conn)
        .await?;
    // The vector is of what says what the document is: its names and its opening, not every line of it.
    let opening: String = body.chars().take(1500).collect();
    let vector = similarity::DEFAULT.embed(&format!("{filename} {title} {counterparty} {} {opening}", kind.replace('_', " ")));
    sqlx::query("INSERT INTO document_vectors (document_id, embedder, vector) VALUES (?1, ?2, ?3) ON CONFLICT (document_id) DO UPDATE SET embedder = excluded.embedder, vector = excluded.vector")
        .bind(id)
        .bind(similarity::DEFAULT.name())
        .bind(similarity::to_bytes(&vector))
        .execute(&mut *conn)
        .await?;
    Ok(())
}
