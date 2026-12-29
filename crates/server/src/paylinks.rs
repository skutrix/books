//! Links with which customers pay invoices through a payment service. Off until the owner turns it on with
//! credentials that can do nothing but make and close such links; the ones that read the account are not used for it.
//!
//! A link is for one payment of what is owed. When the invoice is paid another way, credited or voided, its link is
//! closed. The payment itself comes in like the service's other lines, and is recognized by the invoice's number.

use std::sync::Arc;

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreResult, Feed};
use skutrix_books_store::{MadePayLink, OpenPayLink, PayConnection, PayOrder, Store, StoreError, StoreResult};
use async_trait::async_trait;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{ok, ApiResult, App};
use crate::connectors::{problem, ApiDescription, Connections, Credentials};

/// A service that can take payments for invoices. It is offered by the service's `ApiConnector`.
#[async_trait]
pub trait PayLinks: Send + Sync {
    fn describe(&self) -> ApiDescription;
    /// Checks the credentials' form, refuses ones that allow more than links, and gives what to recognize them by.
    fn inspect(&self, credentials: &Credentials) -> CoreResult<String>;
    /// Asks the service whether it accepts the credentials. Makes nothing.
    async fn check(&self, http: &reqwest::Client, credentials: &Credentials) -> StoreResult<()>;
    async fn make(&self, http: &reqwest::Client, credentials: &Credentials, order: &PayOrder) -> StoreResult<MadePayLink>;
    /// Stops a link from taking money. One the service does not know, or that is closed already, is not an error.
    async fn close(&self, http: &reqwest::Client, credentials: &Credentials, external_id: &str) -> StoreResult<()>;
}

/// An account that payment links can bring money into.
#[derive(Debug, Serialize)]
pub struct PayAccount {
    pub bank_account_id: i64,
    pub name: String,
    pub api: ApiDescription,
}

#[derive(Debug, Serialize)]
pub struct PaySetup {
    pub connection: Option<PayConnection>,
    pub accounts: Vec<PayAccount>,
    /// The services that can do it, for when the books have no account of one yet.
    pub services: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct TurnedOff {
    /// Links the service could not be asked to close. They still take money.
    pub left_open: Vec<String>,
}

impl Connections {
    fn pay_links_of(&self, feed: Feed) -> StoreResult<&dyn PayLinks> {
        self.connector(feed)?.pay_links().ok_or_else(|| problem("this account's service cannot take payments for invoices"))
    }

    pub async fn pay_setup(&self, store: &Store, company_id: i64) -> StoreResult<PaySetup> {
        let mut accounts = Vec::new();
        for account in store.bank_accounts(company_id).await? {
            let feed = store.feed_of(company_id, account.id).await?;
            if let Ok(links) = self.pay_links_of(feed) {
                accounts.push(PayAccount { bank_account_id: account.id, name: account.name, api: links.describe() });
            }
        }
        let services = self.connectors.iter().filter_map(|c| c.pay_links()).map(|l| l.describe().service).collect();
        Ok(PaySetup { connection: store.pay_connection(company_id).await?, accounts, services })
    }

    /// Turns payment links on, after checking with the service that it accepts the credentials. Only the owner may.
    pub async fn turn_on_pay_links(&self, store: &Store, actor: &Actor, company_id: i64, bank_account_id: i64, entered: &Credentials) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let links = self.pay_links_of(store.feed_of(company_id, bank_account_id).await?)?;
        let credentials = Self::tidy(&links.describe(), entered)?;
        let hint = links.inspect(&credentials)?;
        links.check(&self.http, &credentials).await?;
        let was_on = store.pay_connection(company_id).await?.is_some();
        let connection = store.save_pay_connection(actor, company_id, bank_account_id, &hint).await?;
        let stored = serde_json::to_string(&credentials).expect("credentials serialize");
        if let Err(error) = self.secrets.set(&connection.secret_ref, &stored) {
            if !was_on {
                store.remove_pay_connection(actor, company_id).await?;
            }
            return Err(problem(error));
        }
        Ok(())
    }

    /// Turns payment links off, closes the ones still open and removes the credentials.
    pub async fn turn_off_pay_links(&self, store: &Store, actor: &Actor, company_id: i64) -> StoreResult<TurnedOff> {
        ensure(actor, Action::Administer)?;
        let Some(connection) = store.pay_connection(company_id).await? else { return Ok(TurnedOff { left_open: Vec::new() }) };
        let open = store.open_pay_links(company_id, false).await?;
        let left_open = match self.pay_credentials(store, company_id, &connection).await {
            Ok((links, credentials)) => self.close_links(store, links, &credentials, open).await?,
            Err(_) => open.into_iter().map(|l| l.number).collect(),
        };
        store.remove_pay_connection(actor, company_id).await?;
        self.secrets.delete(&connection.secret_ref).map_err(problem)?;
        Ok(TurnedOff { left_open })
    }

    async fn pay_credentials(&self, store: &Store, company_id: i64, connection: &PayConnection) -> StoreResult<(&dyn PayLinks, Credentials)> {
        let links = self.pay_links_of(store.feed_of(company_id, connection.bank_account_id).await?)?;
        let stored = self.secrets.get(&connection.secret_ref).map_err(problem)?;
        match stored.and_then(|s| serde_json::from_str(&s).ok()) {
            Some(credentials) => Ok((links, credentials)),
            None => Err(problem("the key for payment links is no longer in this computer's secret store; enter it again in the invoice settings")),
        }
    }

    /// Asks the service for a link to pay what is still owed on an invoice.
    pub async fn make_pay_link(&self, store: &Store, actor: &Actor, company_id: i64, invoice_id: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let Some(connection) = store.pay_connection(company_id).await? else {
            return Err(StoreError::Conflict("payment links are not turned on; turn them on in the invoice settings".into()));
        };
        let (links, credentials) = self.pay_credentials(store, company_id, &connection).await?;
        let order = store.pay_order(actor, company_id, invoice_id).await?;
        let made = links.make(&self.http, &credentials, &order).await?;
        let kept = store.save_pay_link(actor, company_id, invoice_id, connection.bank_account_id, &made, order.amount_cents).await;
        if kept.is_err() {
            // Nobody has seen this link, so it is only tidied away.
            if let Err(error) = links.close(&self.http, &credentials, &made.external_id).await {
                tracing::warn!(%error, "an unused payment link could not be closed");
            }
        }
        kept
    }

    async fn close_links(&self, store: &Store, links: &dyn PayLinks, credentials: &Credentials, open: Vec<OpenPayLink>) -> StoreResult<Vec<String>> {
        let mut left = Vec::new();
        for link in open {
            match links.close(&self.http, credentials, &link.external_id).await {
                Ok(()) => store.pay_link_closed(link.id).await?,
                Err(error) => {
                    tracing::warn!(%error, "a payment link could not be closed");
                    left.push(link.number);
                }
            }
        }
        Ok(left)
    }

    /// Closes the links of invoices that no longer owe what the link asks for. What fails is tried again later.
    pub async fn close_outdated_links(&self, store: &Store, company_id: i64) -> StoreResult<()> {
        let outdated = store.open_pay_links(company_id, true).await?;
        if outdated.is_empty() {
            return Ok(());
        }
        let Some(connection) = store.pay_connection(company_id).await? else { return Ok(()) };
        let (links, credentials) = self.pay_credentials(store, company_id, &connection).await?;
        self.close_links(store, links, &credentials, outdated).await.map(drop)
    }

    /// The same for every company, on the app's schedule.
    pub async fn close_links_due(&self, store: &Store) {
        let companies = match store.companies().await {
            Ok(companies) => companies,
            Err(error) => return tracing::error!(%error, "could not list companies"),
        };
        for company in companies {
            if let Err(error) = self.close_outdated_links(store, company.id).await {
                tracing::warn!(company = company.id, %error, "payment links could not be closed");
            }
        }
    }

    /// Closes outdated links right after an invoice changed, without letting the owner wait for the service.
    pub fn close_links_soon(&self, store: &Arc<Store>, company_id: i64) {
        let (connections, store) = (self.clone(), store.clone());
        tokio::spawn(async move {
            if let Err(error) = connections.close_outdated_links(&store, company_id).await {
                tracing::warn!(%error, "payment links could not be closed yet");
            }
        });
    }
}

pub fn router() -> Router<App> {
    Router::new().route("/companies/{company}/pay-links", get(setup).post(turn_on)).route("/companies/{company}/pay-links/off", post(turn_off))
}

async fn setup(State(store): State<App>, Extension(connections): Extension<Connections>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(connections.pay_setup(&store, company).await?)
}

#[derive(Deserialize)]
struct TurnOn {
    bank_account_id: i64,
    credentials: Credentials,
}

async fn turn_on(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path(company): Path<i64>, Json(body): Json<TurnOn>) -> ApiResult<Value> {
    connections.turn_on_pay_links(&store, &actor, company, body.bank_account_id, &body.credentials).await?;
    ok(connections.pay_setup(&store, company).await?)
}

async fn turn_off(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(connections.turn_off_pay_links(&store, &actor, company).await?)
}
