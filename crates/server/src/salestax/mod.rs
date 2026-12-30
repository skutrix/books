//! Who sales tax rates can be looked up with.
//!
//! A `TaxProvider` knows one source: which states it covers, what it is sent, and how to get the rate at an address
//! from it. Everything else is shared and lives in `SalesTaxes`: which source the owner chose for a state, whose
//! address counts, and how long an answer is remembered.
//!
//! To add a source: implement `TaxProvider` in its own file here and list it in `standard`.
//! Nothing in the API, the MCP tools, the database or the UI is particular to one source.
//!
//! A rate settles the lines of a draft that were left to the app. The owner can choose another on every line, and can
//! always type one.

pub mod california;
pub mod statefiles;
pub mod washington;

use std::path::Path;
use std::sync::Arc;

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::salestax::{rate_key, state_name, taxed_note, FoundRate, Sale, TaxCategory, UsAddress, STATES};
use skutrix_books_core::Actor;
use skutrix_books_store::{SalesTaxRule, Store, StoreResult};
use async_trait::async_trait;
use axum::extract::{Path as Of, Query, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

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
    /// Where the states it covers say what is taxed.
    pub taxed: &'static str,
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

/// The rate at a customer's address, and what is taxed there.
#[derive(Debug, Clone, Serialize)]
pub struct TaxAnswer {
    /// "Springfield, CA"
    pub place: String,
    pub source: &'static str,
    #[serde(flatten)]
    pub found: FoundRate,
    /// For each category whether it is taxed in that state. Null where the owner has not said.
    pub taxed: Map<String, Value>,
}

/// Whether each category is taxed in the state, as far as that is settled.
fn taxed_in(rules: &[SalesTaxRule], state: &str) -> Map<String, Value> {
    let answered = |c: TaxCategory| rules.iter().find(|r| r.state == state && r.category == c.as_str()).map(|r| r.taxed);
    TaxCategory::ALL.into_iter().map(|c| (c.as_str().to_string(), json!(c.taxed(answered(c))))).collect()
}

fn notes_on(state: &str) -> Map<String, Value> {
    TaxCategory::ALL.into_iter().filter_map(|c| Some((c.as_str().to_string(), json!(taxed_note(state, c)?)))).collect()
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

    pub async fn look_up(&self, store: &Store, actor: &Actor, company: i64, customer: i64, day: NaiveDate, today: NaiveDate) -> StoreResult<TaxAnswer> {
        ensure(actor, Action::Propose)?;
        let (sale, chosen) = store.sale_to(company, customer).await?;
        let (address, seller_within, note) = match sale {
            Sale::At { address, seller_within, note } => (address, seller_within, note),
            Sale::Exempt => return Err(problem("this customer pays no sales tax")),
            Sale::NotLookedUp => return Err(problem("no state is chosen to look up sales tax for; the owner adds one under Products and taxes")),
            Sale::Elsewhere(state) => return Err(problem(format!("{state} is not one of the states the owner collects sales tax in; they are under Products and taxes"))),
            Sale::Unclear(why) => return Err(problem(why)),
        };
        let provider = self.provider(&chosen.unwrap_or_default(), address.state)?.describe();
        let key = rate_key(&address, seller_within, day);
        // An answer from before the month it is for may have missed a change.
        let kept = store.remembered_rate(company, provider.id, &key).await?.filter(|(_, on)| (on.year(), on.month()) >= (day.year(), day.month()));
        let place = format!("{}, {}", address.city, address.state);
        let state = address.state;
        let mut found = match kept {
            Some((found, _)) => found,
            None => {
                let found = self.provider(provider.id, state)?.rate(&self.http, &TaxQuestion { address, day, today, seller_within }).await?;
                store.remember_rate(actor, company, provider.id, &key, &found, today).await?;
                found
            }
        };
        found.notes.splice(0..0, note);
        Ok(TaxAnswer { place, source: provider.name, found, taxed: taxed_in(&store.sales_tax_rules(company).await?, state) })
    }
}

pub fn router() -> Router<App> {
    Router::new()
        .route("/companies/{company}/sales-tax", get(sources))
        .route("/companies/{company}/sales-tax/states/{state}", post(set_source))
        .route("/companies/{company}/sales-tax/states/{state}/taxed", post(set_taxed))
        .route("/companies/{company}/sales-tax/customers/{id}", get(offer))
        .route("/companies/{company}/sales-tax/look-up", post(look_up))
}

type Taxes = Extension<SalesTaxes>;

/// The states a rate can be looked up for, who can do it, and what the owner chose and answered.
async fn sources(State(store): State<App>, Extension(taxes): Taxes, Of(company): Of<i64>) -> ApiResult<Value> {
    let providers: Vec<TaxProviderDescription> = taxes.providers.iter().map(|p| p.describe()).collect();
    let states: Vec<Value> = STATES.iter().filter(|s| providers.iter().any(|p| p.states.contains(&s.0))).map(|s| json!({ "code": s.0, "name": s.1 })).collect();
    let rules = store.sales_tax_rules(company).await?;
    let chosen: Vec<Value> =
        store.sales_tax_sources(company).await?.into_iter().map(|s| json!({ "taxed": taxed_in(&rules, &s.state), "notes": notes_on(&s.state), "state": s.state, "provider": s.provider })).collect();
    let categories = TaxCategory::ALL.map(|c| json!({ "id": c.as_str(), "label": c.label() }));
    Ok(Json(json!({ "providers": providers, "states": states, "chosen": chosen, "categories": categories })))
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

#[derive(Deserialize)]
struct TaxedBody {
    category: String,
    /// Null takes the answer back.
    taxed: Option<bool>,
}

async fn set_taxed(State(store): State<App>, Extension(actor): Extension<Actor>, Of((company, state)): Of<(i64, String)>, Json(body): Json<TaxedBody>) -> ApiResult<Value> {
    store.set_sales_tax_rule(&actor, company, &state, TaxCategory::parse(&body.category)?, body.taxed).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct OfferQuery {
    day: NaiveDate,
}

/// Whether the rate for a customer can be looked up, and what is taxed there, without asking anyone. `state` is null
/// when the customer is not in a state the owner added; `problem` says what is wrong with the address. `key` changes
/// when the rate has to be looked up anew.
async fn offer(State(store): State<App>, Extension(taxes): Taxes, Of((company, id)): Of<(i64, i64)>, Query(q): Query<OfferQuery>) -> ApiResult<Value> {
    let (sale, chosen) = store.sale_to(company, id).await?;
    let nothing = |problem: Option<String>| json!({ "state": null, "source": null, "problem": problem, "key": null, "taxed": {}, "notes": {} });
    Ok(Json(match sale {
        Sale::At { address, seller_within, .. } => {
            let provider = taxes.provider(&chosen.unwrap_or_default(), address.state)?.describe();
            json!({
                "state": { "code": address.state, "name": state_name(address.state) },
                "source": provider.name,
                "problem": null,
                "key": format!("{}: {}", provider.id, rate_key(&address, seller_within, q.day)),
                "taxed": taxed_in(&store.sales_tax_rules(company).await?, address.state),
                "notes": notes_on(address.state),
            })
        }
        Sale::Unclear(why) => nothing(Some(why)),
        Sale::NotLookedUp | Sale::Exempt | Sale::Elsewhere(_) => nothing(None),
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
