//! Who sales tax rates can be looked up with.
//!
//! A `TaxProvider` knows one source: which states it covers, what it is sent, and how to get the rate at an address
//! from it. Everything else is shared and lives in `SalesTaxes`: which source the owner chose for a state, whose
//! address counts, and how a rate that was found becomes one of the company's tax rates.
//!
//! To add a source: implement `TaxProvider` in its own file here and list it in `standard`.
//! Nothing in the API, the MCP tools, the database or the UI is particular to one source.
//!
//! A lookup only suggests. The owner chooses the rate, can change it on every line, and can always type one.

pub mod california;
pub mod statefiles;
pub mod washington;

use std::path::Path;
use std::sync::Arc;

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::salestax::{rated_at, state_name, us_address, FoundRate, UsAddress, STATES};
use skutrix_books_core::{Actor, CoreError};
use skutrix_books_store::{Customer, Store, StoreError, StoreResult};
use async_trait::async_trait;
use axum::extract::{Path as Of, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::{ok, ApiResult, App};
use crate::connectors::{http_client, problem};
use crate::invoicing::today;

/// What the owner needs to know to choose a source.
#[derive(Debug, Clone, Serialize)]
pub struct TaxProviderDescription {
    /// A short name, kept with the owner's choice: "state-files".
    pub id: &'static str,
    pub name: &'static str,
    /// The states it gives rates for: "CA".
    pub states: &'static [&'static str],
    /// What it is sent, and how it works, in words for the owner.
    pub about: &'static str,
    /// Where the source explains itself.
    pub website: &'static str,
}

/// The sale a rate is wanted for.
#[derive(Debug, Clone)]
pub struct TaxQuestion {
    pub address: UsAddress,
    pub day: NaiveDate,
    pub today: NaiveDate,
    /// Whether the company sells from the same state, when its own address says so.
    pub seller_within: Option<bool>,
}

#[async_trait]
pub trait TaxProvider: Send + Sync {
    fn describe(&self) -> TaxProviderDescription;
    /// The rate at the address on that day. A source that cannot settle on one says why instead.
    async fn rate(&self, http: &reqwest::Client, question: &TaxQuestion) -> StoreResult<FoundRate>;
}

/// The sources of the app as shipped. `dir` is the books folder, where downloaded files are kept.
pub fn standard(dir: &Path) -> Vec<Arc<dyn TaxProvider>> {
    vec![
        Arc::new(statefiles::StateFiles::new(statefiles::STREAMLINED, dir.join("sales-tax"))),
        Arc::new(california::California::new(california::CDTFA)),
        Arc::new(washington::Washington::new(washington::DOR)),
    ]
}

/// What a lookup found, and what it is called on an invoice.
#[derive(Debug, Clone, Serialize)]
pub struct TaxAnswer {
    pub name: String,
    pub source: &'static str,
    #[serde(flatten)]
    pub found: FoundRate,
    /// The company's tax rate with that name and percentage, if it has one.
    pub tax_rate_id: Option<i64>,
}

#[derive(Clone)]
pub struct SalesTaxes {
    providers: Arc<Vec<Arc<dyn TaxProvider>>>,
    http: reqwest::Client,
}

impl SalesTaxes {
    pub fn new(providers: Vec<Arc<dyn TaxProvider>>) -> Self {
        SalesTaxes { providers: Arc::new(providers), http: http_client() }
    }

    /// The source with this name, if this version has it and it covers the state.
    fn provider(&self, id: &str, state: &str) -> StoreResult<&dyn TaxProvider> {
        let found = self.providers.iter().find(|p| p.describe().id == id && p.describe().states.contains(&state));
        found.map(|p| p.as_ref()).ok_or_else(|| problem(format!("this version cannot look up the rates of {} with {id:?}; choose another source", state_name(state).unwrap_or(state))))
    }

    /// The address whose rate applies, whether the company sells from that state, and the source for it. `None` for
    /// the source when the owner chose none.
    async fn sale(&self, store: &Store, company: i64, customer: &Customer) -> StoreResult<(TaxQuestion, Option<&dyn TaxProvider>, Option<String>)> {
        let theirs = us_address(&customer.address)?;
        let own = us_address(&store.invoice_setup(company).await?.settings.address).ok();
        let (address, note) = rated_at(&theirs, own.as_ref());
        let source = store.sales_tax_sources(company).await?.into_iter().find(|s| s.state == address.state);
        let provider = source.map(|s| self.provider(&s.provider, address.state)).transpose()?;
        let today = today();
        Ok((TaxQuestion { address: address.clone(), day: today, today, seller_within: own.as_ref().map(|o| o.state == address.state) }, provider, note))
    }

    pub async fn look_up(&self, store: &Store, actor: &Actor, company: i64, customer: i64, day: NaiveDate, today: NaiveDate) -> StoreResult<TaxAnswer> {
        ensure(actor, Action::Propose)?;
        let customer = store.customer(company, customer).await?;
        if customer.tax_exempt {
            return Err(problem(format!("{} pays no sales tax", customer.name)));
        }
        let (question, provider, note) = self.sale(store, company, &customer).await?;
        let question = TaxQuestion { day, today, ..question };
        let place = &question.address;
        let Some(provider) = provider else {
            return Err(problem(format!("no source is chosen for the sales tax of {}; the owner chooses one under Products and taxes", state_name(place.state).unwrap_or(place.state))));
        };
        let mut found = provider.rate(&self.http, &question).await?;
        found.notes.splice(0..0, note);
        let name = format!("{}, {} sales tax", place.city.chars().take(40).collect::<String>(), place.state);
        let tax_rate_id = store.tax_rate_found(company, &name, found.rate_ppm).await?.map(|r| r.id);
        Ok(TaxAnswer { name, source: provider.describe().name, found, tax_rate_id })
    }
}

pub fn router() -> Router<App> {
    Router::new()
        .route("/companies/{company}/sales-tax", get(sources))
        .route("/companies/{company}/sales-tax/states/{state}", post(set_source))
        .route("/companies/{company}/sales-tax/customers/{id}", get(offer))
        .route("/companies/{company}/sales-tax/look-up", post(look_up))
        .route("/companies/{company}/sales-tax/use", post(use_rate))
}

type Taxes = Extension<SalesTaxes>;

/// The states a rate can be looked up for, who can do it, and what the owner chose.
async fn sources(State(store): State<App>, Extension(taxes): Taxes, Of(company): Of<i64>) -> ApiResult<Value> {
    let providers: Vec<TaxProviderDescription> = taxes.providers.iter().map(|p| p.describe()).collect();
    let states: Vec<Value> = STATES.iter().filter(|s| providers.iter().any(|p| p.states.contains(&s.0))).map(|s| json!({ "code": s.0, "name": s.1 })).collect();
    Ok(Json(json!({ "providers": providers, "states": states, "chosen": store.sales_tax_sources(company).await? })))
}

#[derive(Deserialize)]
struct SourceBody {
    provider: Option<String>,
}

async fn set_source(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(taxes): Taxes, Of((company, state)): Of<(i64, String)>, Json(body): Json<SourceBody>) -> ApiResult<Value> {
    if let Some(id) = &body.provider {
        taxes.provider(id, &state)?;
    }
    store.set_sales_tax_source(&actor, company, &state, body.provider.as_deref()).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Whether the rate for a customer can be looked up, without asking anyone. `source` is null when the owner chose
/// none for the state; `problem` says what is wrong with the address.
async fn offer(State(store): State<App>, Extension(taxes): Taxes, Of((company, id)): Of<(i64, i64)>) -> ApiResult<Value> {
    let customer = store.customer(company, id).await?;
    if customer.tax_exempt || store.sales_tax_sources(company).await?.is_empty() {
        return Ok(Json(json!({ "source": null, "state": null, "problem": null })));
    }
    Ok(Json(match taxes.sale(&store, company, &customer).await {
        Ok((question, provider, _)) => json!({ "source": provider.map(|p| p.describe().name), "state": state_name(question.address.state), "problem": null }),
        Err(StoreError::Core(CoreError::Invalid(why))) => json!({ "source": null, "state": null, "problem": why }),
        Err(e) => return Err(e.into()),
    }))
}

#[derive(Deserialize)]
struct LookUpBody {
    customer_id: i64,
    /// The date of the invoice.
    day: NaiveDate,
}

async fn look_up(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(taxes): Taxes, Of(company): Of<i64>, Json(body): Json<LookUpBody>) -> ApiResult<Value> {
    ok(taxes.look_up(&store, &actor, company, body.customer_id, body.day, today()).await?)
}

#[derive(Deserialize)]
struct UseBody {
    name: String,
    rate_ppm: i64,
}

async fn use_rate(State(store): State<App>, Extension(actor): Extension<Actor>, Of(company): Of<i64>, Json(body): Json<UseBody>) -> ApiResult<Value> {
    ok(store.keep_found_rate(&actor, company, &body.name, body.rate_ppm).await?)
}
