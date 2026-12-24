//! Documents kept as evidence, and their links to bank lines and entries.
//!
//! A file is stored once per company, beside the database, in folders by year,
//! month and vendor (see `filing`). The books record what it is, where it came
//! from, what it supports, and its SHA-256. Reading a file back checks it
//! against that hash, so a changed or missing file is noticed rather than served.

use skutrix_books_core::doctext;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError, DocumentKind, Role};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection};

use crate::{not_found, now, Store, StoreError, StoreResult};

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Document {
    pub id: i64,
    pub company_id: i64,
    pub sha256: String,
    pub filename: String,
    pub media_type: String,
    pub size_bytes: i64,
    /// Where the file is, within the `documents` folder. Empty until it has been filed.
    pub stored_path: String,
    pub source: String,
    pub source_detail: String,
    pub added_at: String,
    /// Who added it, by the label of their access.
    pub added_by_label: String,
    pub kind: String,
    pub title: String,
    pub counterparty: String,
    pub document_date: Option<String>,
    pub period_start: Option<String>,
    pub period_end: Option<String>,
    pub amount_cents: Option<i64>,
    pub bank_account_id: Option<i64>,
    /// Whether its text could be read without a model.
    pub has_text: bool,
    /// How many records it is attached to now.
    pub attached_to: i64,
    /// `yes`, `unclear` (someone has to look) or `no` (looked at and set aside).
    pub financial: String,
    /// Unattached, it is tried against new records through this day.
    pub match_until: Option<String>,
    /// When someone last looked at it and said what it is.
    pub checked_at: Option<String>,
    /// Where it stands: `matched` (attached to a record), `looking` (no record fits yet; still tried), `unmatched` (no longer tried),
    /// `needs_look` (the rules could not tell what it is), `no_charge` (nothing was due on it, so there is no payment to attach it to),
    /// `unread` (a bank statement no fixed reader knows, for an assistant to read), `in_review` (what it read is being checked),
    /// `filed` (a kind that supports no single record) or `set_aside` (not financial).
    pub state: String,
}

/// A document's attachment to a record.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct DocumentLink {
    pub id: i64,
    pub document_id: i64,
    pub entry_id: Option<i64>,
    pub bank_transaction_id: Option<i64>,
    /// The record, in words: its date, amount and description.
    pub target: String,
    pub note: String,
    pub linked_at: String,
    pub linked_by_label: String,
    pub removed_at: Option<String>,
    pub removed_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct DocumentEvent {
    pub at: String,
    pub actor_label: String,
    pub action: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocumentDetail {
    #[serde(flatten)]
    pub document: Document,
    /// Every attachment it has had, including ones taken off.
    pub links: Vec<DocumentLink>,
    pub events: Vec<DocumentEvent>,
    pub text: Option<String>,
}

/// A file to keep, with what is known about it.
#[derive(Debug, Clone, Default)]
pub struct NewDocument {
    pub filename: String,
    pub bytes: Vec<u8>,
    /// `upload`, `agent`, `fetch` or `email`.
    pub source: String,
    pub source_detail: String,
    pub description: Description,
}

/// What a document is said to be. Fields left out are not changed.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Description {
    pub kind: Option<DocumentKind>,
    pub title: Option<String>,
    pub counterparty: Option<String>,
    pub document_date: Option<NaiveDate>,
    pub period_start: Option<NaiveDate>,
    pub period_end: Option<NaiveDate>,
    pub amount_cents: Option<i64>,
    pub bank_account_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AddedDocument {
    #[serde(flatten)]
    pub document: Document,
    /// True when this exact file was already kept; nothing was added.
    pub already_kept: bool,
}

/// Which documents to list.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DocumentFilter {
    pub kind: Option<DocumentKind>,
    /// Only documents attached to nothing.
    pub unattached: Option<bool>,
    /// Only documents in this state: `matched`, `looking`, `unmatched`, `needs_look`, `no_charge`, `unread`, `in_review`, `filed` or `set_aside`.
    pub state: Option<String>,
    /// Words that must all appear in the name, title, counterparty or text.
    pub text: Option<String>,
    pub entry_id: Option<i64>,
    pub bank_transaction_id: Option<i64>,
}

/// What a record a document can be attached to is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvidenceTarget {
    Entry(i64),
    BankLine(i64),
}

impl EvidenceTarget {
    pub(crate) fn id(&self) -> i64 {
        match self {
            EvidenceTarget::Entry(id) | EvidenceTarget::BankLine(id) => *id,
        }
    }

    /// The SQL condition on `document_links l` for the links that support the record `?2`. For an entry these include
    /// what is attached to the bank lines booked or linked as it, and for a bank line what is attached to its entry.
    fn supported_by(&self) -> &'static str {
        match self {
            EvidenceTarget::Entry(_) => {
                "l.entry_id = ?2 OR l.bank_transaction_id IN (SELECT je.bank_transaction_id FROM journal_entries je WHERE je.id = ?2 AND je.bank_transaction_id IS NOT NULL
                     UNION SELECT bm.bank_transaction_id FROM bank_matches bm WHERE bm.entry_id = ?2)"
            }
            EvidenceTarget::BankLine(_) => {
                "l.bank_transaction_id = ?2 OR l.entry_id IN (SELECT je.id FROM journal_entries je WHERE je.bank_transaction_id = ?2 AND je.posted = 1
                     UNION SELECT bm.entry_id FROM bank_matches bm WHERE bm.bank_transaction_id = ?2)"
            }
        }
    }
}

/// A stored file that no longer matches its record.
#[derive(Debug, Clone, Serialize)]
pub struct DocumentProblem {
    pub document_id: i64,
    pub filename: String,
    pub problem: String,
}

pub(crate) const SELECT: &str = "SELECT d.id, d.company_id, d.sha256, d.filename, d.media_type, d.size_bytes, d.stored_path, d.source, d.source_detail, d.added_at,
        (SELECT t.label FROM api_tokens t WHERE t.id = d.added_by) AS added_by_label,
        d.kind, d.title, d.counterparty, d.document_date, d.period_start, d.period_end, d.amount_cents, d.bank_account_id,
        d.text IS NOT NULL AS has_text,
        (SELECT COUNT(*) FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL) AS attached_to,
        d.financial, d.match_until, d.checked_at,
        CASE WHEN d.financial = 'no' THEN 'set_aside'
             WHEN EXISTS (SELECT 1 FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL) THEN 'matched'
             WHEN d.kind = 'statement' AND EXISTS (SELECT 1 FROM proposals p WHERE p.document_id = d.id AND p.status IN ('proposed','escalated')) THEN 'in_review'
             WHEN d.kind = 'statement' AND d.text IS NOT NULL AND d.checked_at IS NULL
                  AND NOT EXISTS (SELECT 1 FROM statement_reconciliations s WHERE s.document_id = d.id) THEN 'unread'
             WHEN d.nothing_due = 1 AND d.kind IN ('invoice','receipt','billing_statement') THEN 'no_charge'
             WHEN (d.financial = 'unclear' OR d.kind = 'other') AND d.checked_at IS NULL THEN 'needs_look'
             WHEN d.kind NOT IN ('invoice','receipt','billing_statement') THEN 'filed'
             WHEN d.match_until IS NOT NULL AND d.match_until >= date('now') THEN 'looking'
             ELSE 'unmatched' END AS state
     FROM documents d";

const LINKS: &str = "SELECT l.id, l.document_id, l.entry_id, l.bank_transaction_id,
        COALESCE((SELECT 'Entry #' || e.seq || ' · ' || e.entry_date || ' · ' || e.memo FROM journal_entries e WHERE e.id = l.entry_id),
                 (SELECT 'Bank line · ' || t.posted_date || ' · ' || printf('%.2f', t.amount_cents / 100.0) || ' · ' || t.description
                    FROM bank_transactions t WHERE t.id = l.bank_transaction_id), '') AS target,
        l.note, l.linked_at, (SELECT t.label FROM api_tokens t WHERE t.id = l.linked_by) AS linked_by_label, l.removed_at, l.removed_note
     FROM document_links l";

/// Documents that support an entry: attached to it, or to a bank line booked or linked as it.
/// `{e}` is replaced by the SQL for the entry's id.
pub(crate) const ENTRY_EVIDENCE: &str = "(SELECT COUNT(DISTINCT dl.document_id) FROM document_links dl WHERE dl.removed_at IS NULL AND (dl.entry_id = {e}
        OR dl.bank_transaction_id IN (SELECT je.bank_transaction_id FROM journal_entries je WHERE je.id = {e} AND je.bank_transaction_id IS NOT NULL
                                      UNION SELECT bm.bank_transaction_id FROM bank_matches bm WHERE bm.entry_id = {e})))";

/// How many documents support bank line `{t}`, whether attached to it or to an entry that books it.
pub(crate) const LINE_EVIDENCE: &str = "(SELECT COUNT(DISTINCT dl.document_id) FROM document_links dl WHERE dl.removed_at IS NULL
        AND (dl.bank_transaction_id = {t} OR dl.entry_id IN (SELECT je.id FROM journal_entries je WHERE je.bank_transaction_id = {t})))";

/// Attaches a document to a record in the caller's transaction, and notes it in the document's history.
pub(crate) async fn link_document(conn: &mut SqliteConnection, actor_id: i64, id: i64, target: EvidenceTarget, note: &str) -> StoreResult<()> {
    let (entry_id, bank_transaction_id) = match target {
        EvidenceTarget::Entry(entry) => (Some(entry), None),
        EvidenceTarget::BankLine(line) => (None, Some(line)),
    };
    let inserted = sqlx::query("INSERT INTO document_links (document_id, entry_id, bank_transaction_id, note, linked_by, linked_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
        .bind(id)
        .bind(entry_id)
        .bind(bank_transaction_id)
        .bind(note)
        .bind(actor_id)
        .bind(now())
        .execute(&mut *conn)
        .await;
    match inserted {
        Ok(_) => {}
        Err(sqlx::Error::Database(db)) if db.is_unique_violation() => return Err(StoreError::Conflict("this document is already attached to that record".into())),
        Err(other) => return Err(other.into()),
    }
    document_event(conn, id, actor_id, "attached", note).await
}

fn day(date: Option<NaiveDate>) -> Option<String> {
    date.map(|d| d.format("%Y-%m-%d").to_string())
}

impl Store {
    /// Where files wait to be added as documents: the only folder an agent may add a file from by path.
    pub fn inbox_dir(&self) -> std::path::PathBuf {
        self.files.join("inbox")
    }

    /// Whether this exact file is already kept for the company.
    pub async fn document_with_hash(&self, company_id: i64, sha256: &str) -> StoreResult<Option<i64>> {
        Ok(sqlx::query_scalar("SELECT id FROM documents WHERE company_id = ?1 AND sha256 = ?2").bind(company_id).bind(sha256).fetch_optional(&self.pool).await?)
    }

    /// Keeps a file. The same file is kept once per company: adding it again returns the first.
    /// This is the plain store; files brought by people and agents go through `intake_document`, which also checks, reads and matches them.
    pub async fn add_document(&self, actor: &Actor, company_id: i64, new: NewDocument) -> StoreResult<AddedDocument> {
        self.add_document_with(actor, company_id, new, None).await
    }

    /// `read` is the file's text when the caller has already taken it out.
    pub(crate) async fn add_document_with(&self, actor: &Actor, company_id: i64, new: NewDocument, read: Option<Option<String>>) -> StoreResult<AddedDocument> {
        ensure(actor, Action::Propose)?;
        let filename = new.filename.trim().rsplit(['/', '\\']).next().unwrap_or_default().to_string();
        if filename.is_empty() {
            return Err(CoreError::Invalid("a file name is required".into()).into());
        }
        if !["upload", "agent", "fetch", "email", "vendor"].contains(&new.source.as_str()) {
            return Err(CoreError::Invalid(format!("unknown source {:?}", new.source)).into());
        }
        let media_type = doctext::media_type(&new.bytes)?;
        let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM companies WHERE id = ?1").bind(company_id).fetch_optional(&self.pool).await?;
        if exists.is_none() {
            return not_found(format!("company {company_id}"));
        }
        self.check_description(company_id, &new.description).await?;

        let sha256 = hex::encode(Sha256::digest(&new.bytes));
        let known: Option<i64> =
            sqlx::query_scalar("SELECT id FROM documents WHERE company_id = ?1 AND sha256 = ?2").bind(company_id).bind(&sha256).fetch_optional(&self.pool).await?;
        if let Some(id) = known {
            return Ok(AddedDocument { document: self.document_row(id).await?, already_kept: true });
        }

        // The file goes to disk first: a record without its file would be worse than a file without a record.
        let path = self.unfiled_path(&sha256);
        let (size, bytes) = (new.bytes.len() as i64, new.bytes);
        let read_by_caller = read.is_some();
        let text = tokio::task::spawn_blocking({
            let path = path.clone();
            move || -> std::io::Result<Option<String>> {
                std::fs::create_dir_all(path.parent().expect("documents have a folder"))?;
                let partial = path.with_extension("part");
                std::fs::write(&partial, &bytes)?;
                std::fs::rename(&partial, &path)?;
                Ok(match read {
                    Some(text) => text,
                    None => doctext::extract_text(media_type, &bytes),
                })
            }
        })
        .await
        .map_err(|e| CoreError::Invalid(format!("the file could not be read: {e}")))?
        .map_err(|e| CoreError::Invalid(format!("the file could not be stored: {e}")))?;

        let d = &new.description;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        let id = sqlx::query(
            "INSERT INTO documents (company_id, sha256, filename, media_type, size_bytes, source, source_detail, added_by, added_at, text,
                                    kind, title, counterparty, document_date, period_start, period_end, amount_cents, bank_account_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )
        .bind(company_id)
        .bind(&sha256)
        .bind(&filename)
        .bind(media_type)
        .bind(size)
        .bind(&new.source)
        .bind(new.source_detail.trim())
        .bind(actor.token_id)
        .bind(now())
        .bind(text)
        .bind(d.kind.unwrap_or(DocumentKind::Other).as_str())
        .bind(d.title.as_deref().unwrap_or("").trim())
        .bind(d.counterparty.as_deref().unwrap_or("").trim())
        .bind(day(d.document_date))
        .bind(day(d.period_start))
        .bind(day(d.period_end))
        .bind(d.amount_cents)
        .bind(d.bank_account_id)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
        document_event(&mut tx, id, actor.token_id, "added", &format!("{} from {}", filename, new.source)).await?;
        if !read_by_caller {
            crate::intake::index_document(&mut tx, id).await?;
        }
        tx.commit().await?;
        drop(_guard);
        // A caller that read the file is about to say more about it, and files it then.
        if !read_by_caller {
            self.file_document(id).await?;
        }
        Ok(AddedDocument { document: self.document_row(id).await?, already_kept: false })
    }

    async fn check_description(&self, company_id: i64, d: &Description) -> StoreResult<()> {
        if let (Some(start), Some(end)) = (d.period_start, d.period_end) {
            if start > end {
                return Err(CoreError::Invalid("the period ends before it starts".into()).into());
            }
        }
        if let Some(bank) = d.bank_account_id {
            self.feed_of(company_id, bank).await?;
        }
        Ok(())
    }

    async fn document_row(&self, id: i64) -> StoreResult<Document> {
        let row: Option<Document> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} WHERE d.id = ?1"))).bind(id).fetch_optional(&self.pool).await?;
        match row {
            Some(document) => Ok(document),
            None => not_found(format!("document {id}")),
        }
    }

    /// Newest first.
    pub async fn documents(&self, company_id: i64, filter: &DocumentFilter, limit: i64) -> StoreResult<Vec<Document>> {
        let mut documents: Vec<(Document, Option<String>)> = Vec::new();
        let rows: Vec<Document> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE d.company_id = ?1 AND (?2 IS NULL OR d.kind = ?2)
               AND (?3 IS NULL OR EXISTS (SELECT 1 FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL AND l.entry_id = ?3))
               AND (?4 IS NULL OR EXISTS (SELECT 1 FROM document_links l WHERE l.document_id = d.id AND l.removed_at IS NULL AND l.bank_transaction_id = ?4))
             ORDER BY d.id DESC"
        )))
        .bind(company_id)
        .bind(filter.kind.map(|k| k.as_str()))
        .bind(filter.entry_id)
        .bind(filter.bank_transaction_id)
        .fetch_all(&self.pool)
        .await?;
        let words: Vec<String> = filter.text.as_deref().unwrap_or("").split_whitespace().map(str::to_lowercase).collect();
        for row in rows {
            if (filter.unattached == Some(true) && row.attached_to > 0) || filter.state.as_deref().is_some_and(|state| state != row.state) {
                continue;
            }
            let text: Option<String> = if words.is_empty() {
                None
            } else {
                sqlx::query_scalar("SELECT text FROM documents WHERE id = ?1").bind(row.id).fetch_one(&self.pool).await?
            };
            documents.push((row, text));
        }
        documents.retain(|(d, text)| {
            let haystack = format!("{} {} {} {} {}", d.filename, d.title, d.counterparty, d.kind, text.as_deref().unwrap_or("")).to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        });
        Ok(documents.into_iter().map(|(d, _)| d).take(limit.max(1) as usize).collect())
    }

    pub async fn document(&self, company_id: i64, id: i64) -> StoreResult<DocumentDetail> {
        let document = self.document_row(id).await?;
        if document.company_id != company_id {
            return not_found(format!("document {id}"));
        }
        let links = sqlx::query_as(sqlx::AssertSqlSafe(format!("{LINKS} WHERE l.document_id = ?1 ORDER BY l.id"))).bind(id).fetch_all(&self.pool).await?;
        let events = sqlx::query_as(
            "SELECT e.at, (SELECT t.label FROM api_tokens t WHERE t.id = e.actor_id) AS actor_label, e.action, e.note
             FROM document_events e WHERE e.document_id = ?1 ORDER BY e.id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let text = sqlx::query_scalar("SELECT text FROM documents WHERE id = ?1").bind(id).fetch_one(&self.pool).await?;
        Ok(DocumentDetail { document, links, events, text })
    }

    /// A statement's text as it stands on the page, for whoever reads it, or `None` when it is no PDF statement.
    pub async fn statement_rows(&self, document: &Document) -> StoreResult<Option<String>> {
        if document.kind != DocumentKind::Statement.as_str() || document.media_type != "application/pdf" {
            return Ok(None);
        }
        let (_, bytes) = self.document_file(document.company_id, document.id).await?;
        Ok(tokio::task::spawn_blocking(move || doctext::pdf_rows(&bytes)).await.ok().flatten())
    }

    /// The file itself, checked against the hash it was stored under.
    pub async fn document_file(&self, company_id: i64, id: i64) -> StoreResult<(Document, Vec<u8>)> {
        let document = self.document(company_id, id).await?.document;
        let Some(path) = self.locate_file(id).await? else {
            return Err(StoreError::Conflict(format!("the stored file for document {id} is missing from the documents folder")));
        };
        let bytes = tokio::fs::read(&path).await.map_err(|e| StoreError::Conflict(format!("the stored file for document {id} cannot be read: {e}")))?;
        if hex::encode(Sha256::digest(&bytes)) != document.sha256 {
            return Err(StoreError::Conflict(format!("the stored file for document {id} has changed since it was kept; it is not served")));
        }
        Ok((document, bytes))
    }

    /// Corrects what a document is said to be. The file and its origin never change.
    pub async fn describe_document(&self, actor: &Actor, company_id: i64, id: i64, d: &Description, note: &str) -> StoreResult<DocumentDetail> {
        ensure(actor, Action::Propose)?;
        self.document(company_id, id).await?;
        self.check_description(company_id, d).await?;
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            sqlx::query(
                "UPDATE documents SET kind = COALESCE(?2, kind), title = COALESCE(?3, title), counterparty = COALESCE(?4, counterparty),
                        document_date = COALESCE(?5, document_date), period_start = COALESCE(?6, period_start), period_end = COALESCE(?7, period_end),
                        amount_cents = COALESCE(?8, amount_cents), bank_account_id = COALESCE(?9, bank_account_id),
                        -- A total that someone gives settles whether there is a payment to look for.
                        nothing_due = CASE WHEN ?8 IS NULL THEN nothing_due ELSE ?8 = 0 END,
                        -- Whoever says what kind of document this is has looked at it.
                        financial = CASE WHEN ?2 IS NOT NULL AND financial = 'unclear' THEN 'yes' ELSE financial END,
                        -- A bank statement still has to be read.
                        checked_at = CASE WHEN ?2 = 'statement' THEN NULL WHEN ?2 IS NOT NULL THEN ?10 ELSE checked_at END, checked_by = CASE WHEN ?2 IS NOT NULL THEN ?11 ELSE checked_by END
                 WHERE id = ?1",
            )
            .bind(id)
            .bind(d.kind.map(|k| k.as_str()))
            .bind(d.title.as_deref().map(str::trim))
            .bind(d.counterparty.as_deref().map(str::trim))
            .bind(day(d.document_date))
            .bind(day(d.period_start))
            .bind(day(d.period_end))
            .bind(d.amount_cents)
            .bind(d.bank_account_id)
            .bind(now())
            .bind(actor.token_id)
            .execute(&mut *tx)
            .await?;
            document_event(&mut tx, id, actor.token_id, "described", note.trim()).await?;
            tx.commit().await?;
        }
        self.document_changed(company_id, id).await?;
        self.document(company_id, id).await
    }

    /// Attaches a document to a bank line or an entry as its evidence. This changes no amount, so it needs no review.
    pub async fn attach_document(&self, actor: &Actor, company_id: i64, id: i64, target: EvidenceTarget, note: &str) -> StoreResult<DocumentDetail> {
        ensure(actor, Action::Propose)?;
        self.document(company_id, id).await?;
        let owner: Option<i64> = match target {
            EvidenceTarget::Entry(entry) => sqlx::query_scalar("SELECT company_id FROM journal_entries WHERE id = ?1 AND posted = 1").bind(entry).fetch_optional(&self.pool).await?,
            EvidenceTarget::BankLine(line) => sqlx::query_scalar("SELECT company_id FROM bank_transactions WHERE id = ?1").bind(line).fetch_optional(&self.pool).await?,
        };
        if owner != Some(company_id) {
            return not_found(match target {
                EvidenceTarget::Entry(entry) => format!("journal entry {entry}"),
                EvidenceTarget::BankLine(line) => format!("bank transaction {line}"),
            });
        }
        if actor.role == Role::Maker {
            let taken_off: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT l.removed_note FROM document_links l JOIN api_tokens t ON t.id = l.removed_by WHERE l.document_id = ?1 AND t.role = 'human' AND ({}) ORDER BY l.removed_at DESC LIMIT 1",
                target.supported_by()
            )))
            .bind(id)
            .bind(target.id())
            .fetch_optional(&self.pool)
            .await?;
            if let Some(why) = taken_off {
                return Err(CoreError::Forbidden(format!("the owner took this document off that record: {why}")).into());
            }
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            link_document(&mut tx, actor.token_id, id, target, note.trim()).await?;
            tx.commit().await?;
        }
        self.document(company_id, id).await
    }

    /// Takes a document off a record: every link through which it supports it, whether to the entry or to its bank line.
    pub async fn detach_evidence(&self, actor: &Actor, company_id: i64, id: i64, target: EvidenceTarget, note: &str) -> StoreResult<DocumentDetail> {
        self.document(company_id, id).await?;
        let links: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT l.id FROM document_links l WHERE l.document_id = ?1 AND l.removed_at IS NULL AND ({})",
            target.supported_by()
        )))
        .bind(id)
        .bind(target.id())
        .fetch_all(&self.pool)
        .await?;
        if links.is_empty() {
            return not_found(format!("attachment of document {id} to that record"));
        }
        self.remove_links(actor, company_id, id, &links, note).await
    }

    /// Takes off one attachment, by its id.
    pub async fn detach_document(&self, actor: &Actor, company_id: i64, link_id: i64, note: &str) -> StoreResult<DocumentDetail> {
        let link: Option<(i64, Option<String>)> = sqlx::query_as(
            "SELECT l.document_id, l.removed_at FROM document_links l JOIN documents d ON d.id = l.document_id WHERE l.id = ?1 AND d.company_id = ?2",
        )
        .bind(link_id)
        .bind(company_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((document_id, removed_at)) = link else { return not_found(format!("evidence link {link_id}")) };
        if removed_at.is_some() {
            return Err(StoreError::Conflict("this link was already removed".into()));
        }
        self.remove_links(actor, company_id, document_id, &[link_id], note).await
    }

    /// The links stay on file as removed, with the reason. A maker works unattended, so what the owner attached is not its to take off.
    async fn remove_links(&self, actor: &Actor, company_id: i64, document_id: i64, links: &[i64], note: &str) -> StoreResult<DocumentDetail> {
        ensure(actor, Action::Propose)?;
        if note.trim().is_empty() {
            return Err(CoreError::Invalid("a note is required: say why this is not evidence for the record".into()).into());
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            for link in links {
                let by: String = sqlx::query_scalar("SELECT t.role FROM document_links l JOIN api_tokens t ON t.id = l.linked_by WHERE l.id = ?1").bind(link).fetch_one(&mut *tx).await?;
                if actor.role == Role::Maker && by == Role::Human.as_str() {
                    return Err(CoreError::Forbidden("the owner attached this document; tell the owner why it looks wrong instead".into()).into());
                }
                let removed = sqlx::query("UPDATE document_links SET removed_by = ?1, removed_at = ?2, removed_note = ?3 WHERE id = ?4 AND removed_at IS NULL")
                    .bind(actor.token_id)
                    .bind(now())
                    .bind(note.trim())
                    .bind(link)
                    .execute(&mut *tx)
                    .await?;
                if removed.rows_affected() == 0 {
                    return Err(StoreError::Conflict("this link was already removed".into()));
                }
            }
            document_event(&mut tx, document_id, actor.token_id, "detached", note.trim()).await?;
            tx.commit().await?;
        }
        self.document(company_id, document_id).await
    }

    /// The documents that support a record. For an entry, this includes what is attached to the bank lines booked or linked as it;
    /// for a bank line, what is attached to the entry it is in the books as.
    pub async fn evidence(&self, company_id: i64, target: EvidenceTarget) -> StoreResult<Vec<Document>> {
        let condition = target.supported_by();
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE d.company_id = ?1 AND d.id IN (SELECT l.document_id FROM document_links l WHERE l.removed_at IS NULL AND ({condition})) ORDER BY d.id"
        )))
        .bind(company_id)
        .bind(target.id())
        .fetch_all(&self.pool)
        .await?)
    }

    /// Checks every stored file against its recorded hash. Empty when all are intact.
    pub async fn verify_documents(&self, company_id: i64) -> StoreResult<Vec<DocumentProblem>> {
        let rows: Vec<(i64, String, String)> =
            sqlx::query_as("SELECT id, filename, sha256 FROM documents WHERE company_id = ?1 ORDER BY id").bind(company_id).fetch_all(&self.pool).await?;
        let mut problems = Vec::new();
        for (document_id, filename, sha256) in rows {
            let problem = match self.locate_file(document_id).await? {
                None => "the file is missing".to_string(),
                Some(path) => match tokio::fs::read(path).await {
                    Ok(bytes) if hex::encode(Sha256::digest(&bytes)) == sha256 => continue,
                    Ok(_) => "the file has changed since it was kept".to_string(),
                    Err(e) => format!("the file cannot be read: {e}"),
                },
            };
            problems.push(DocumentProblem { document_id, filename, problem });
        }
        Ok(problems)
    }
}

pub(crate) async fn document_event(conn: &mut sqlx::SqliteConnection, document_id: i64, actor_id: i64, action: &str, note: &str) -> StoreResult<()> {
    sqlx::query("INSERT INTO document_events (document_id, at, actor_id, action, note) VALUES (?1, ?2, ?3, ?4, ?5)")
        .bind(document_id)
        .bind(now())
        .bind(actor_id)
        .bind(action)
        .bind(note)
        .execute(conn)
        .await?;
    Ok(())
}

/// What deleting several documents did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DeletedMany {
    pub deleted: usize,
    pub left: Vec<LeftDocument>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeftDocument {
    pub id: i64,
    pub reason: String,
}

/// A document the owner deleted: what it was, kept after the file and its rows are gone.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct DeletedDocument {
    pub id: i64,
    pub document_id: i64,
    pub filename: String,
    pub sha256: String,
    /// The document as it stood, with its attachments and history, as JSON.
    pub record: String,
    pub note: String,
    pub deleted_by_label: String,
    pub deleted_at: String,
}

impl Store {
    /// Deletes a document for good: the file, its text and its attachments. Only the owner can, and a reason is required.
    /// What the document was, what it was attached to and its history stay on record. A bank statement whose lines were
    /// read into a bank account is not deleted, since those lines and the reconciliation rest on it.
    pub async fn delete_document(&self, actor: &Actor, company_id: i64, id: i64, note: &str) -> StoreResult<DeletedDocument> {
        ensure(actor, Action::Administer)?;
        let note = note.trim();
        if note.is_empty() {
            return Err(CoreError::Invalid("a note is required: say why this document is deleted".into()).into());
        }
        let detail = self.document(company_id, id).await?;
        let used: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM bank_line_details WHERE document_id = ?1) + (SELECT COUNT(*) FROM statement_reconciliations WHERE document_id = ?1)",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        if used > 0 {
            return Err(StoreError::Conflict(
                "this statement was read into a bank account: bank lines and a reconciliation rest on it, so it cannot be deleted".into(),
            ));
        }
        let readings: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proposals WHERE document_id = ?1").bind(id).fetch_one(&self.pool).await?;
        if readings > 0 {
            return Err(StoreError::Conflict("an assistant read this statement, and what it proposed stays on record with it. Set the document aside instead of deleting it".into()));
        }
        let sha256 = detail.document.sha256.clone();
        let path = self.locate_file(id).await?;
        let mut record = serde_json::to_value(&detail).unwrap_or_default();
        if let Some(fields) = record.as_object_mut() {
            fields.remove("text");
        }
        let deletion = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let deletion: i64 = sqlx::query_scalar(
                "INSERT INTO document_deletions (company_id, document_id, sha256, filename, record, note, deleted_by, deleted_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) RETURNING id",
            )
            .bind(company_id)
            .bind(id)
            .bind(&sha256)
            .bind(&detail.document.filename)
            .bind(record.to_string())
            .bind(note)
            .bind(actor.token_id)
            .bind(now())
            .fetch_one(&mut *tx)
            .await?;
            for statement in [
                "DELETE FROM document_index WHERE rowid = ?1",
                "DELETE FROM document_vectors WHERE document_id = ?1",
                "UPDATE document_rejections SET document_id = NULL WHERE document_id = ?1",
                "DELETE FROM document_links WHERE document_id = ?1",
                "DELETE FROM document_events WHERE document_id = ?1",
                "DELETE FROM documents WHERE id = ?1",
            ] {
                sqlx::query(statement)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| StoreError::Conflict(format!("document {id} is still used elsewhere in the books and was not deleted: {e}")))?;
            }
            tx.commit().await?;
            deletion
        };
        // The file goes last. One not yet filed may still be waiting for another company's books as well.
        let shared: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM documents WHERE sha256 = ?1 AND stored_path = ''").bind(&sha256).fetch_one(&self.pool).await?;
        if let Some(path) = path.filter(|p| shared == 0 || *p != self.unfiled_path(&sha256)) {
            if let Err(e) = tokio::fs::remove_file(&path).await {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(StoreError::Conflict(format!("the document was deleted from the books, but its file could not be removed ({e}): {}", path.display())));
                }
            }
            self.remove_empty_folders(&path);
        }
        Ok(self.deleted_documents(company_id).await?.into_iter().find(|d| d.id == deletion).expect("just recorded"))
    }

    /// Deletes several documents with one reason. One that cannot be deleted is left and named; the others still go.
    pub async fn delete_documents(&self, actor: &Actor, company_id: i64, ids: &[i64], note: &str) -> StoreResult<DeletedMany> {
        ensure(actor, Action::Administer)?;
        let mut done = DeletedMany::default();
        for &id in ids {
            match self.delete_document(actor, company_id, id, note).await {
                Ok(_) => done.deleted += 1,
                Err(StoreError::Conflict(reason)) => done.left.push(LeftDocument { id, reason }),
                Err(other) => return Err(other),
            }
        }
        Ok(done)
    }

    /// Every document deleted from these books, newest first.
    pub async fn deleted_documents(&self, company_id: i64) -> StoreResult<Vec<DeletedDocument>> {
        Ok(sqlx::query_as(
            "SELECT x.id, x.document_id, x.filename, x.sha256, x.record, x.note, t.label AS deleted_by_label, x.deleted_at
               FROM document_deletions x JOIN api_tokens t ON t.id = x.deleted_by WHERE x.company_id = ?1 ORDER BY x.id DESC",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?)
    }
}
