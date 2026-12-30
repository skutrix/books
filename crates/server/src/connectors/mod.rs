//! API connectors: services an imported account can pull its lines from.
//!
//! An `ApiConnector` knows one service: what credentials it needs, how to
//! check them, and how to fetch what is new as the same lines the source's
//! file connector would produce. Everything else is shared and lives in
//! `Connections`: who may connect, keeping credentials in the secret store,
//! importing and de-duplicating lines, comparing balances, recording how each
//! sync went, and syncing on a schedule.
//!
//! To add a service: implement `ApiConnector` for the feed in its own file
//! here and list it in `standard`. (A payment platform is also described in
//! `skutrix_books_core::platforms`, which says how its lines are booked.) Nothing in the API, the MCP tools, the
//! database or the UI is particular to one service.
//!
//! Credentials are read from the secret store for each sync and are sent only
//! to the service. They are never logged, returned to a caller, or put in an error.

pub mod appstore;
pub mod googleplay;
pub(crate) mod jwt;
pub mod rates;
pub mod stripe;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use skutrix_books_core::bankcsv::ParsedRow;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::sources::{file_connector, file_connectors};
use skutrix_books_core::{Actor, CoreError, CoreResult, Feed, Role};
use skutrix_books_store::{Connection, ImportSummary, Store, StoreError, StoreResult, SyncOutcome, SYSTEM_TOKEN_ID};
use async_trait::async_trait;
use chrono::NaiveDate;
use serde::Serialize;

use crate::paylinks::PayLinks;
use crate::secrets::SecretStore;

/// Connections that sync on their own are tried this often.
const AUTO_SYNC_HOURS: i64 = 24;

/// What the owner entered to connect, by field name.
pub type Credentials = BTreeMap<String, String>;

/// One thing the owner enters to connect.
#[derive(Debug, Clone, Serialize)]
pub struct CredentialField {
    pub name: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    /// Shown masked while typing.
    pub secret: bool,
    /// Entered in a box of several lines, such as a key file's contents.
    pub multiline: bool,
}

/// What the owner needs to know to connect a service.
#[derive(Debug, Clone, Serialize)]
pub struct ApiDescription {
    /// The service's name: "Stripe".
    pub service: &'static str,
    pub summary: &'static str,
    /// What to do at the service to get the credentials, in order.
    pub steps: &'static [&'static str],
    pub fields: Vec<CredentialField>,
    /// Whether the service reports a balance of its own that a sync can check the books against.
    pub reports_balance: bool,
}

/// What can be said about credentials without showing them.
#[derive(Debug, Clone)]
pub struct CredentialSummary {
    /// Enough to recognize them by: "restricted key ending 4242".
    pub hint: String,
    /// Something the owner should know, such as that they allow more than is needed.
    pub warning: Option<String>,
}

/// What one sync brought back.
#[derive(Debug, Clone, Default)]
pub struct Fetched {
    /// The lines, as the source's file connector would give them, with the same `external_id`s.
    pub rows: Vec<ParsedRow>,
    /// Where the next sync should resume. `None` leaves the earlier cursor in place.
    pub cursor: Option<String>,
    /// The service's own balance now, where it reports one.
    pub balance_cents: Option<i64>,
}

/// How the owner wants the account read.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// Nothing before this day is wanted.
    pub since: Option<NaiveDate>,
    /// The owner's choices for a payment platform (see `skutrix_books_core::platforms`).
    pub options: BTreeMap<String, String>,
    /// Whether to tell the sales tax the company collected apart, which can take more access to the service.
    pub sales_tax: bool,
}

#[async_trait]
pub trait ApiConnector: Send + Sync {
    /// The kind of account this service feeds. One connector per feed.
    fn feed(&self) -> Feed;
    fn describe(&self) -> ApiDescription;
    /// Checks the credentials' form without contacting the service. Messages never repeat a value.
    fn inspect(&self, credentials: &Credentials) -> CoreResult<CredentialSummary>;
    /// Asks the service whether the credentials can read everything a sync needs.
    async fn check(&self, http: &reqwest::Client, credentials: &Credentials, reading: &Reading) -> StoreResult<()>;
    /// Fetches what is new since `cursor`, the value an earlier fetch returned.
    /// Re-reading some of what was fetched before is fine: lines already imported are skipped.
    async fn fetch(&self, http: &reqwest::Client, credentials: &Credentials, cursor: Option<&str>, reading: &Reading) -> StoreResult<Fetched>;
    /// How the service takes payments for invoices, if it can.
    fn pay_links(&self) -> Option<&dyn PayLinks> {
        None
    }
}

/// The connectors of the app as shipped.
pub fn standard() -> Vec<Arc<dyn ApiConnector>> {
    vec![
        Arc::new(stripe::StripeApi::new(stripe::STRIPE_API)),
        Arc::new(googleplay::GooglePlay::new(googleplay::GOOGLE_TOKEN, googleplay::GOOGLE_STORAGE)),
        Arc::new(appstore::AppStore::new(appstore::APP_STORE_CONNECT, rates::Rates::standard())),
    ]
}

pub(crate) fn problem(message: impl Into<String>) -> StoreError {
    StoreError::Core(CoreError::Invalid(message.into()))
}

/// A source as the UI and agents see it: how its files are read and whether it can be connected.
#[derive(Debug, Clone, Serialize)]
pub struct SourceDescription {
    pub feed: Feed,
    pub label: &'static str,
    pub file_kind: &'static str,
    pub file_help: &'static str,
    pub account_help: &'static str,
    pub suggested_name: Option<&'static str>,
    pub suggested_institution: Option<&'static str>,
    pub sign_can_be_inverted: bool,
    pub api: Option<ApiDescription>,
}

/// What a sync did, and how the service's balance compares with the books.
#[derive(Debug, Clone, Serialize)]
pub struct SyncSummary {
    #[serde(flatten)]
    pub import: ImportSummary,
    /// The service's balance now, where it reports one.
    pub remote_balance_cents: Option<i64>,
    /// What the books expect that balance to be, counting lines not yet booked.
    pub expected_balance_cents: Option<i64>,
    /// Zero when the books and the service agree.
    pub difference_cents: Option<i64>,
}

/// Every connection of the app: the connectors, where credentials are kept, and the shared sync.
#[derive(Clone)]
pub struct Connections {
    pub secrets: Arc<dyn SecretStore>,
    pub(crate) connectors: Arc<Vec<Arc<dyn ApiConnector>>>,
    pub(crate) http: reqwest::Client,
}

pub(crate) fn http_client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(60)).user_agent("skutrix-books").build().expect("HTTP client builds")
}

impl Connections {
    pub fn new(secrets: Arc<dyn SecretStore>, connectors: Vec<Arc<dyn ApiConnector>>) -> Self {
        Connections { secrets, connectors: Arc::new(connectors), http: http_client() }
    }

    pub(crate) fn connector(&self, feed: Feed) -> StoreResult<&dyn ApiConnector> {
        match self.connectors.iter().find(|c| c.feed() == feed) {
            Some(connector) => Ok(connector.as_ref()),
            None => Err(problem(format!("{} accounts cannot be connected to a service; import their files instead", file_connector(feed).label()))),
        }
    }

    /// Every source an account can be of, with how to import its files and, where there is one, how to connect it.
    pub fn sources(&self) -> Vec<SourceDescription> {
        file_connectors()
            .iter()
            .map(|files| SourceDescription {
                feed: files.feed(),
                label: files.label(),
                file_kind: files.file_kind(),
                file_help: files.file_help(),
                account_help: files.account_help(),
                suggested_name: files.suggested_account().map(|s| s.0),
                suggested_institution: files.suggested_account().map(|s| s.1),
                sign_can_be_inverted: files.sign_can_be_inverted(),
                api: self.connectors.iter().find(|c| c.feed() == files.feed()).map(|c| c.describe()),
            })
            .collect()
    }

    /// The credentials as entered, trimmed, with exactly the fields the connector asks for.
    pub(crate) fn tidy(description: &ApiDescription, entered: &Credentials) -> StoreResult<Credentials> {
        let mut credentials = Credentials::new();
        for field in &description.fields {
            match entered.get(field.name).map(|v| v.trim()).filter(|v| !v.is_empty()) {
                Some(value) => credentials.insert(field.name.to_string(), value.to_string()),
                None => return Err(problem(format!("{} is required", field.label))),
            };
        }
        Ok(credentials)
    }

    fn credentials_of(&self, connector: &dyn ApiConnector, connection: &Connection) -> StoreResult<Credentials> {
        let Some(stored) = self.secrets.get(&connection.secret_ref).map_err(problem)? else {
            return Err(problem("the credentials are no longer in this computer's secret store; enter them again in Settings, under Connections"));
        };
        if let Ok(credentials) = serde_json::from_str::<Credentials>(&stored) {
            return Ok(credentials);
        }
        // Before connectors had several fields, the one value was stored bare.
        match connector.describe().fields.as_slice() {
            [only] => Ok(Credentials::from([(only.name.to_string(), stored)])),
            _ => Err(problem("the stored credentials cannot be read; enter them again in Settings, under Connections")),
        }
    }

    async fn reading(store: &Store, company_id: i64, bank_account_id: i64) -> StoreResult<Reading> {
        let (since, options) = store.platform_reading(company_id, bank_account_id).await?;
        Ok(Reading { since, options, sales_tax: store.splits_sales_tax(bank_account_id).await? })
    }

    pub async fn status(&self, store: &Store, company_id: i64, bank_account_id: i64) -> StoreResult<Option<Connection>> {
        store.connection(company_id, bank_account_id).await
    }

    /// Saves credentials for an account after checking with the service that they work. Only the owner may.
    pub async fn connect(&self, store: &Store, actor: &Actor, company_id: i64, bank_account_id: i64, entered: &Credentials) -> StoreResult<Connection> {
        ensure(actor, Action::Administer)?;
        let connector = self.connector(store.feed_of(company_id, bank_account_id).await?)?;
        let credentials = Self::tidy(&connector.describe(), entered)?;
        let summary = connector.inspect(&credentials)?;
        // Fail here, before anything is saved, if the credentials cannot read what a sync needs.
        connector.check(&self.http, &credentials, &Self::reading(store, company_id, bank_account_id).await?).await?;

        let was_connected = store.connection(company_id, bank_account_id).await?.is_some();
        let connection = store.save_connection(actor, company_id, bank_account_id, &summary.hint, summary.warning.as_deref()).await?;
        let stored = serde_json::to_string(&credentials).expect("credentials serialize");
        if let Err(error) = self.secrets.set(&connection.secret_ref, &stored) {
            if !was_connected {
                store.remove_connection(actor, company_id, bank_account_id).await?;
            }
            return Err(problem(error));
        }
        Ok(connection)
    }

    /// Removes the credentials from the secret store and forgets the connection. Imported lines stay.
    pub async fn disconnect(&self, store: &Store, actor: &Actor, company_id: i64, bank_account_id: i64) -> StoreResult<()> {
        let connection = store.remove_connection(actor, company_id, bank_account_id).await?;
        self.secrets.delete(&connection.secret_ref).map_err(problem)
    }

    /// Pulls what is new into the account and, where the service reports a balance, compares it with the books.
    pub async fn sync(&self, store: &Store, actor: &Actor, company_id: i64, bank_account_id: i64) -> StoreResult<SyncSummary> {
        ensure(actor, Action::Propose)?;
        let feed = store.feed_of(company_id, bank_account_id).await?;
        let connector = self.connector(feed)?;
        let Some(connection) = store.connection(company_id, bank_account_id).await? else {
            return Err(StoreError::Conflict("this account is not connected; the owner connects it in Settings, under Connections".into()));
        };
        let result = self.sync_connected(store, actor, company_id, connector, &connection).await;
        let outcome = match &result {
            Ok((summary, cursor)) => SyncOutcome::Done {
                cursor: cursor.clone(),
                remote_balance_cents: summary.remote_balance_cents,
                expected_balance_cents: summary.expected_balance_cents,
            },
            Err(error) => SyncOutcome::Failed { error: error.to_string() },
        };
        store.record_sync(bank_account_id, &outcome).await?;
        result.map(|(summary, _)| summary)
    }

    async fn sync_connected(
        &self,
        store: &Store,
        actor: &Actor,
        company_id: i64,
        connector: &dyn ApiConnector,
        connection: &Connection,
    ) -> StoreResult<(SyncSummary, Option<String>)> {
        let credentials = self.credentials_of(connector, connection)?;
        let reading = Self::reading(store, company_id, connection.bank_account_id).await?;
        let fetched = connector.fetch(&self.http, &credentials, connection.cursor.as_deref(), &reading).await?;
        drop(credentials);

        let label = format!("{} API sync", connector.describe().service);
        let import = store.import_synced_rows(actor, company_id, connection.bank_account_id, &label, &fetched.rows).await?;
        let mut summary = SyncSummary { import, remote_balance_cents: fetched.balance_cents, expected_balance_cents: None, difference_cents: None };
        if let Some(balance) = fetched.balance_cents {
            // Services date their transactions in UTC, so "today" is taken in UTC too.
            let today = chrono::Utc::now().date_naive();
            let report = store.reconciliation_report(company_id, connection.bank_account_id, today, Some(balance)).await?;
            summary.expected_balance_cents = Some(report.expected_statement_cents);
            summary.difference_cents = Some(balance - report.expected_statement_cents);
        }
        Ok((summary, fetched.cursor))
    }

    /// Syncs every connection that is set to sync on its own and is due. Failures are recorded on the connection.
    pub async fn sync_due(&self, store: &Store) {
        let cutoff = (chrono::Utc::now() - chrono::Duration::hours(AUTO_SYNC_HOURS)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let due = match store.connections_due(&cutoff).await {
            Ok(due) => due,
            Err(error) => return tracing::error!(%error, "could not list connections"),
        };
        let system = Actor { token_id: SYSTEM_TOKEN_ID, role: Role::System, label: "scheduled sync".into(), job_id: None };
        for (company_id, bank_account_id) in due {
            match self.sync(store, &system, company_id, bank_account_id).await {
                Ok(summary) => tracing::info!(bank_account_id, new = summary.import.new_transactions, "account synced"),
                Err(error) => tracing::warn!(bank_account_id, %error, "account sync failed"),
            }
        }
    }
}
