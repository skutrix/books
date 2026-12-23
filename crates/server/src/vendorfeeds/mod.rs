//! Vendors whose invoices come through an API.
//!
//! A `DocumentConnector` knows one vendor's service: what credentials it needs, and how to list and download
//! documents. Everything else is shared and lives in `VendorFeeds`: who may connect, keeping credentials in the
//! secret store, taking each document in once by the route every document takes, recording how a check went,
//! and checking on a schedule.
//!
//! To add a vendor: implement `DocumentConnector` in its own file here and list it in `standard`.
//! Nothing in the API, the MCP tools, the database or the UI is particular to one vendor.

pub mod microsoft;

use std::sync::Arc;

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreResult, Role};
use skutrix_books_store::{Description, IntakeOptions, NewDocument, Store, StoreError, StoreResult, VendorConnection, SYSTEM_TOKEN_ID};
use async_trait::async_trait;
use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::connectors::{http_client, problem, ApiDescription, Connections, CredentialSummary, Credentials};
use crate::secrets::SecretStore;

/// Vendors checked on their own are tried this often.
const AUTO_CHECK_HOURS: i64 = 24;
/// Documents dated this long before the books begin are still wanted: a bill is often paid weeks later.
const BEFORE_BOOKS_DAYS: i64 = 45;
/// Each check looks again this far before the last one, for documents that were issued late.
const OVERLAP_DAYS: i64 = 120;

/// A document the vendor offers.
#[derive(Debug, Clone)]
pub struct RemoteDocument {
    /// The vendor's own id for it, by which it is taken once.
    pub id: String,
    pub filename: String,
    /// What the vendor says about it. The name of the vendor is filled in when left out.
    pub description: Description,
    /// What the connector needs to download it.
    pub handle: String,
}

/// An open connection, good for one check.
#[async_trait]
pub trait DocumentSession: Send + Sync {
    /// Documents issued on or after `since`, oldest first.
    async fn list(&self, since: NaiveDate) -> StoreResult<Vec<RemoteDocument>>;
    async fn download(&self, document: &RemoteDocument) -> StoreResult<Vec<u8>>;
}

#[async_trait]
pub trait DocumentConnector: Send + Sync {
    /// A short name for the service, kept with the connection: "microsoft".
    fn service(&self) -> &'static str;
    /// The names a vendor goes by that this service is offered for, in lower case.
    fn vendors(&self) -> &'static [&'static str];
    fn describe(&self) -> ApiDescription;
    /// Checks the credentials' form without contacting the service. Messages never repeat a value.
    fn inspect(&self, credentials: &Credentials) -> CoreResult<CredentialSummary>;
    /// Signs in, and fails unless the credentials can read the vendor's documents.
    async fn open(&self, http: &reqwest::Client, credentials: &Credentials) -> StoreResult<Box<dyn DocumentSession>>;
}

/// The connectors of the app as shipped.
pub fn standard() -> Vec<Arc<dyn DocumentConnector>> {
    vec![Arc::new(microsoft::Microsoft::new(microsoft::SIGN_IN, microsoft::MANAGEMENT))]
}

/// A service as the UI sees it.
#[derive(Debug, Clone, Serialize)]
pub struct ServiceDescription {
    pub service: &'static str,
    pub vendors: &'static [&'static str],
    pub api: ApiDescription,
}

/// What one check did.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VendorSummary {
    /// Documents the vendor listed.
    pub listed: usize,
    pub kept: usize,
    /// Attached to their payment by the rules.
    pub matched: usize,
    /// Kept already, from elsewhere.
    pub already_kept: usize,
    /// Files that were turned away, such as one that cannot be read.
    pub turned_away: usize,
}

#[derive(Clone)]
pub struct VendorFeeds {
    secrets: Arc<dyn SecretStore>,
    connectors: Arc<Vec<Arc<dyn DocumentConnector>>>,
    http: reqwest::Client,
    /// One check at a time: two at once would offer every document twice.
    busy: Arc<tokio::sync::Mutex<()>>,
}

impl VendorFeeds {
    pub fn new(secrets: Arc<dyn SecretStore>, connectors: Vec<Arc<dyn DocumentConnector>>) -> Self {
        VendorFeeds { secrets, connectors: Arc::new(connectors), http: http_client(), busy: Arc::default() }
    }

    pub fn services(&self) -> Vec<ServiceDescription> {
        self.connectors.iter().map(|c| ServiceDescription { service: c.service(), vendors: c.vendors(), api: c.describe() }).collect()
    }

    fn connector(&self, service: &str) -> StoreResult<&dyn DocumentConnector> {
        self.connectors.iter().find(|c| c.service() == service).map(|c| c.as_ref()).ok_or_else(|| problem(format!("this version cannot connect to {service:?}")))
    }

    /// Saves credentials for a vendor after signing in with them. Only the owner may.
    pub async fn connect(&self, store: &Store, actor: &Actor, company_id: i64, vendor_id: i64, service: &str, entered: &Credentials) -> StoreResult<VendorConnection> {
        ensure(actor, Action::Administer)?;
        let was_connected = store.vendor_connection(company_id, vendor_id).await?.is_some();
        let connector = self.connector(service)?;
        let credentials = Connections::tidy(&connector.describe(), entered)?;
        let summary = connector.inspect(&credentials)?;
        connector.open(&self.http, &credentials).await?;
        let connection = store.save_vendor_connection(actor, company_id, vendor_id, service, &summary.hint, summary.warning.as_deref()).await?;
        if let Err(error) = self.secrets.set(&connection.secret_ref, &serde_json::to_string(&credentials).expect("credentials serialize")) {
            if !was_connected {
                store.remove_vendor_connection(actor, company_id, vendor_id).await?;
            }
            return Err(problem(error));
        }
        Ok(connection)
    }

    /// Removes the credentials and forgets the connection. Documents taken from the vendor stay.
    pub async fn disconnect(&self, store: &Store, actor: &Actor, company_id: i64, vendor_id: i64) -> StoreResult<()> {
        let connection = store.remove_vendor_connection(actor, company_id, vendor_id).await?;
        self.secrets.delete(&connection.secret_ref).map_err(problem)
    }

    /// Takes in the documents the vendor has issued since the last check.
    pub async fn check(&self, store: &Store, actor: &Actor, company_id: i64, vendor_id: i64) -> StoreResult<VendorSummary> {
        ensure(actor, Action::Propose)?;
        let Some(connection) = store.vendor_connection(company_id, vendor_id).await? else {
            return Err(StoreError::Conflict("this vendor is not connected; the owner connects it on the vendor's page".into()));
        };
        let _busy = self.busy.lock().await;
        let result = self.check_connected(store, actor, company_id, &connection).await;
        let outcome = result.as_ref().map(|s| serde_json::to_string(s).unwrap_or_default()).map_err(ToString::to_string);
        store.record_vendor_check(vendor_id, outcome.as_deref().map_err(String::as_str)).await?;
        result
    }

    async fn check_connected(&self, store: &Store, actor: &Actor, company_id: i64, connection: &VendorConnection) -> StoreResult<VendorSummary> {
        let vendor_id = connection.vendor_id;
        let connector = self.connector(&connection.service)?;
        let stored = self.secrets.get(&connection.secret_ref).map_err(problem)?;
        let Some(credentials) = stored.and_then(|s| serde_json::from_str::<Credentials>(&s).ok()) else {
            return Err(problem("the credentials are no longer in this computer's secret store; connect the vendor again"));
        };
        let session = connector.open(&self.http, &credentials).await?;
        drop(credentials);

        let begin = store.books_begin(company_id).await?.unwrap_or_else(|| chrono::Utc::now().date_naive()) - Duration::days(BEFORE_BOOKS_DAYS);
        let last = connection.last_success_at.as_deref().and_then(|t| t.get(..10)).and_then(|d| d.parse::<NaiveDate>().ok());
        let since = last.map_or(begin, |last| begin.max(last - Duration::days(OVERLAP_DAYS)));

        let vendor = store.vendor_name(company_id, vendor_id).await?;
        let taken = store.vendor_documents_taken(vendor_id).await?;
        let offered = session.list(since).await?;
        let mut summary = VendorSummary { listed: offered.len(), ..Default::default() };
        for document in offered.iter().filter(|d| !taken.contains(&d.id)) {
            let new = NewDocument {
                filename: document.filename.clone(),
                bytes: session.download(document).await?,
                source: "vendor".into(),
                source_detail: format!("{}: {}", connector.describe().service, document.id),
                description: Description { counterparty: document.description.counterparty.clone().or(Some(vendor.clone())), ..document.description.clone() },
            };
            let outcome = store.intake_document(actor, company_id, new, IntakeOptions::default()).await?;
            match outcome.result {
                "kept" => {
                    summary.kept += 1;
                    summary.matched += usize::from(!outcome.matched.is_empty());
                }
                "duplicate" => summary.already_kept += 1,
                _ => summary.turned_away += 1,
            }
            store.record_vendor_document(vendor_id, &document.id, outcome.document.map(|d| d.id)).await?;
        }
        Ok(summary)
    }

    /// Checks every vendor that is set to be checked on its own and is due.
    pub async fn check_due(&self, store: &Store) {
        let cutoff = (chrono::Utc::now() - Duration::hours(AUTO_CHECK_HOURS)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let due = match store.vendor_connections_due(&cutoff).await {
            Ok(due) => due,
            Err(error) => return tracing::error!(%error, "could not list connected vendors"),
        };
        let system = Actor { token_id: SYSTEM_TOKEN_ID, role: Role::System, label: "scheduled vendor check".into(), job_id: None };
        for (company_id, vendor_id) in due {
            match self.check(store, &system, company_id, vendor_id).await {
                Ok(summary) => tracing::info!(vendor_id, kept = summary.kept, "vendor checked"),
                Err(error) => tracing::warn!(vendor_id, %error, "vendor check failed"),
            }
        }
    }
}
