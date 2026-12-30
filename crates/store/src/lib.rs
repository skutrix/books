//! SQLite persistence. Every write goes through `Store`, which applies the
//! policy from `skutrix-books-core`; the schema's triggers back the same rules up.

mod bank;
mod jobs;
mod journal;
mod models;
mod proposals;
mod providers;
mod reconcile;
mod setup;
mod connections;
mod customers;
mod documents;
mod entrypage;
mod fetch;
mod filing;
mod export;
mod intake;
mod invoicemail;
mod invoices;
mod mailbox;
mod missing;
mod opening;
mod ownerpaid;
mod paylinks;
mod payments;
mod platforms;
mod position;
mod register;
mod salestax;
mod statements;
mod stmtcheck;
mod vendors;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use skutrix_books_core::CoreError;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};
use tokio::sync::watch;

pub use bank::{BankLines, ImportSummary};
pub use jobs::{JobOverview, JobRun, JobSetting, JobSettingPatch, StartedRun};
pub use journal::{ChainReport, JournalPage};
pub use opening::{OpeningBalances, OpeningState};
pub use reconcile::{MatchCandidate, Reconciliation, ReconciliationReport, UnclearedLine};
pub use models::*;
pub use setup::{LedgerAccount, TokenInfo, TokenRequest};
pub use connections::{Connection, SyncOutcome};
pub use customers::{Customer, CustomerDraft, InvoiceAccount, InvoiceSettings, InvoiceSetup, Product, ProductDraft, TaxRate, TaxRateDraft};
pub use documents::{AddedDocument, DeletedMany, Description, Document, DocumentDetail, DocumentFilter, DocumentLink, DocumentProblem, EvidenceTarget, NewDocument};
pub use entrypage::{EntryBankLine, EntryPage, EntryProposal, EntryVendor, PayeeChange, RelatedEntry};
pub use export::{Attachment, BankRow, BooksExport, Decision, ExportDocument, ExportEntry, ExportSummary, KeptFile, LineExtra, RuleRow, StatementRow};
pub use fetch::{Collected, FetchTarget};
pub use ownerpaid::{OwnerPaidExpense, OwnerPaidSettings};
pub use paylinks::{MadePayLink, OpenPayLink, PayConnection, PayLink, PayOrder};
pub use payments::{AppliedTo, CreditUse, InvoiceDeposit, InvoiceForDeposit, InvoicePayment, Owed, OwedBy, PaidInvoice, PaymentChange, PaymentDraft, ReceivableCheck, RefundDraft};
pub use platforms::{AccountChoice, AlreadyBooked, OfferedAccount, OfferedOption, Payout, PlatformOffer, PlatformSetup, PlatformStatus, Platforms};
pub use providers::{Billing, ProviderPatch, ProviderSetting};
pub use position::{dollars, Position, PositionProblem};
pub use intake::{DocumentCandidate, DocumentHit, DocumentPage, DocumentSearch, IntakeOptions, IntakeOutcome, Rejection, MATCH_DAYS};
pub use invoicemail::{InvoiceEmail, InvoiceLetter, MailSending};
pub use invoices::{BillTo, CreditLine, CreditNote, CreditNoteDraft, Invoice, InvoiceDraft, InvoiceLine, InvoiceLineDraft, InvoiceList, InvoicePage, Letterhead, Paper, PaperLine, PaperOf, PayOnline};
pub use mailbox::{MailIgnore, Mailbox, MailboxCheck, MailboxMessage, NewMailbox};
pub use missing::{AccountDocumentRule, MissingDocument, MissingFilter, MissingReport, UndocumentedEntry};
pub use register::{AccountRegister, MonthCount, RegisterFilter, RegisterLine};
pub use salestax::{SalesTaxRule, SalesTaxSource};
pub use statements::{ReadingFacts, StatementOutcome};
pub use stmtcheck::{StatementCheck, StatementFinding};
pub use vendors::{Vendor, VendorConnection, VendorDraft, VendorEntry, VendorPage, VendorSuggestion, Vendors};

/// Token id of the built-in rules engine actor seeded by the first migration.
pub const SYSTEM_TOKEN_ID: i64 = 1;

/// The label of the token the app's own window uses. Nothing else is issued one with it.
pub const UI_TOKEN_LABEL: &str = "local-ui";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("database error: {0}")]
    Db(sqlx::Error),
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

impl From<sqlx::Error> for StoreError {
    fn from(err: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db) = &err {
            // Trigger RAISE messages and constraint failures are rule violations, not faults.
            let code = db.code().map(|c| c.to_string()).unwrap_or_default();
            let is_constraint = code.parse::<i64>().map(|c| c & 0xff == 19).unwrap_or(false);
            if is_constraint {
                return StoreError::Conflict(db.message().to_string());
            }
        }
        StoreError::Db(err)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

pub(crate) fn not_found<T>(what: impl Into<String>) -> StoreResult<T> {
    Err(StoreError::NotFound(what.into()))
}

pub(crate) fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub struct Store {
    pub(crate) pool: SqlitePool,
    /// One writing transaction at a time; readers are never blocked (WAL).
    pub(crate) write: tokio::sync::Mutex<()>,
    /// The folder the database is in; kept documents are stored under it.
    pub(crate) files: std::path::PathBuf,
    /// When waiting documents were last tried against the records, by company.
    pub(crate) rematched: std::sync::Mutex<std::collections::HashMap<i64, std::time::Instant>>,
    /// Downloaded files already taken in, by fetch run, so that a file is taken once.
    pub(crate) collected: std::sync::Mutex<std::collections::HashSet<(i64, String, u64)>>,
    /// Counts the committed changes, whoever made them.
    changes: Arc<watch::Sender<u64>>,
}

/// Has the database itself report every committed change, so that no writer can forget to. A token's use is
/// noted in its row, and asking what changed is such a use, so changes to tokens alone do not count.
async fn report_changes(conn: &mut SqliteConnection, changes: Arc<watch::Sender<u64>>) -> Result<(), sqlx::Error> {
    let touched = Arc::new(AtomicBool::new(false));
    let (update, commit, rollback) = (touched.clone(), touched.clone(), touched);
    let mut handle = conn.lock_handle().await?;
    handle.set_update_hook(move |change| {
        if change.table != "api_tokens" {
            update.store(true, Ordering::Relaxed);
        }
    });
    handle.set_commit_hook(move || {
        if commit.swap(false, Ordering::Relaxed) {
            changes.send_modify(|n| *n += 1);
        }
        true
    });
    handle.set_rollback_hook(move || rollback.store(false, Ordering::Relaxed));
    Ok(())
}

impl Store {
    pub async fn open(path: &Path) -> StoreResult<Self> {
        let url = format!("sqlite://{}", path.to_string_lossy().replace('\\', "/"));
        let options = SqliteConnectOptions::from_str(&url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10));
        let changes = Arc::new(watch::channel(0).0);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .after_connect({
                let changes = changes.clone();
                move |conn, _| Box::pin(report_changes(conn, changes.clone()))
            })
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        let files = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let store = Store { pool, write: tokio::sync::Mutex::new(()), files, rematched: Default::default(), collected: Default::default(), changes };
        store.read_unread_documents().await?;
        store.find_free_documents().await?;
        store.file_documents().await?;
        Ok(store)
    }

    /// Tells of committed changes to the books, jobs and settings. The number only ever grows. A reader told of a
    /// change may be a moment ahead of it, since the database says so while it commits.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Starts a transaction that writes. Hold `write` first. It takes the database's write lock at once, because
    /// SQLite waits for that lock only here: a transaction that has read something and then writes fails at once with
    /// "database is locked", for instance while a refused save, undone in the background, still holds the lock.
    pub(crate) async fn begin_write(&self) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
        self.pool.begin_with("BEGIN IMMEDIATE").await
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}
