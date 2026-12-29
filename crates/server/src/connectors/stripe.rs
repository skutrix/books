//! Stripe: balance transactions and the current balance, over Stripe's API.

use skutrix_books_core::stripeapi::{self, BalanceTransaction, KeyKind};
use skutrix_books_core::{CoreError, CoreResult, Feed};
use skutrix_books_store::{MadePayLink, PayOrder, StoreResult};
use async_trait::async_trait;
use serde::Deserialize;

use crate::paylinks::PayLinks;

use super::{problem, ApiConnector, ApiDescription, CredentialField, CredentialSummary, Credentials, Fetched, Reading};

pub const STRIPE_API: &str = "https://api.stripe.com";
/// Each sync re-reads this much before the newest transaction already seen, in case Stripe added one late.
const OVERLAP_SECONDS: i64 = 3 * 24 * 3600;
/// A stop for runaway paging: 100 transactions a page.
const MAX_PAGES: usize = 2000;
const KEY: &str = "api_key";
/// The first version of Stripe's API in which a link can carry its own price is a month older.
const LINKS_VERSION: &str = "2025-08-27.basil";
const LINKS_ACCESS: &str = "Give the restricted key Write access to Payment Links.";

pub struct StripeApi {
    base: String,
}

#[derive(Deserialize)]
struct Page {
    data: Vec<BalanceTransaction>,
    #[serde(default)]
    has_more: bool,
}

#[derive(Deserialize)]
struct Balance {
    #[serde(default)]
    available: Vec<Funds>,
    #[serde(default)]
    pending: Vec<Funds>,
}

#[derive(Deserialize)]
struct Funds {
    amount: i64,
    currency: String,
}

impl StripeApi {
    /// `base` is where Stripe's API is reached; tests point it at a stand-in.
    pub fn new(base: impl Into<String>) -> Self {
        StripeApi { base: base.into().trim_end_matches('/').to_string() }
    }

    fn key(credentials: &Credentials) -> &str {
        credentials.get(KEY).map(String::as_str).unwrap_or_default()
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, http: &reqwest::Client, key: &str, path: &str, query: &[(&str, String)]) -> StoreResult<T> {
        let request = http.get(format!("{}{path}", self.base)).query(query);
        self.answer(request, key, "Give the restricted key Read access to Balance (balance_read).").await
    }

    /// A change at Stripe. Only for payment links, with the key the owner made for them.
    fn change(&self, http: &reqwest::Client, path: &str, form: &[(&str, String)]) -> reqwest::RequestBuilder {
        http.post(format!("{}{path}", self.base)).header("Stripe-Version", LINKS_VERSION).form(form)
    }

    async fn send(&self, request: reqwest::RequestBuilder, key: &str) -> StoreResult<reqwest::Response> {
        // `without_url` keeps the message to the kind of failure.
        request.bearer_auth(key).send().await.map_err(|e| problem(format!("could not reach Stripe: {}", e.without_url())))
    }

    /// Sends a request and reads the answer. `access` says what the key needs when Stripe turns it away.
    async fn answer<T: serde::de::DeserializeOwned>(&self, request: reqwest::RequestBuilder, key: &str, access: &str) -> StoreResult<T> {
        Self::read(self.send(request, key).await?, access).await
    }

    async fn read<T: serde::de::DeserializeOwned>(response: reqwest::Response, access: &str) -> StoreResult<T> {
        let status = response.status();
        if status.is_success() {
            return response.json::<T>().await.map_err(|e| problem(format!("Stripe's answer could not be read: {}", e.without_url())));
        }
        // Stripe explains errors as {"error": {"message": ...}}; its messages do not repeat the key in full.
        let detail = response
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v["error"]["message"].as_str().map(String::from))
            .unwrap_or_default();
        Err(problem(match status.as_u16() {
            401 => "Stripe did not accept the key. It may have been deleted or mistyped; enter a new one where you connected Stripe.".to_string(),
            403 => format!("the key is not allowed to do this at Stripe. {access} {detail}"),
            429 => "Stripe asked to slow down; try again in a minute.".to_string(),
            code => format!("Stripe answered with an error ({code}). {detail}"),
        }))
    }

    /// Stripe's balance in cents: what is available plus what is still pending.
    async fn balance(&self, http: &reqwest::Client, key: &str) -> StoreResult<i64> {
        let balance: Balance = self.get(http, key, "/v1/balance", &[]).await?;
        let funds: Vec<&Funds> = balance.available.iter().chain(&balance.pending).collect();
        if let Some(other) = funds.iter().find(|f| f.amount != 0 && !f.currency.eq_ignore_ascii_case("usd")) {
            return Err(problem(format!("the Stripe balance holds {}; only USD balances are supported", other.currency)));
        }
        Ok(funds.iter().map(|f| f.amount).sum())
    }

    /// Balance transactions created at or after `since`, oldest first.
    async fn transactions(&self, http: &reqwest::Client, key: &str, since: Option<i64>) -> StoreResult<Vec<BalanceTransaction>> {
        let mut all: Vec<BalanceTransaction> = Vec::new();
        for _ in 0..MAX_PAGES {
            let mut query = vec![("limit", "100".to_string())];
            if let Some(since) = since {
                query.push(("created[gte]", since.to_string()));
            }
            if let Some(last) = all.last() {
                query.push(("starting_after", last.id.clone()));
            }
            let page: Page = self.get(http, key, "/v1/balance_transactions", &query).await?;
            let done = !page.has_more || page.data.is_empty();
            all.extend(page.data);
            if done {
                all.reverse();
                return Ok(all);
            }
        }
        Err(problem("Stripe returned more transactions than can be read in one sync"))
    }
}

#[async_trait]
impl ApiConnector for StripeApi {
    fn feed(&self) -> Feed {
        Feed::Stripe
    }

    fn describe(&self) -> ApiDescription {
        ApiDescription {
            service: "Stripe",
            summary: "Connect with a restricted key so that new sales, fees and payouts arrive without exporting files.",
            steps: &[
                "In the Stripe Dashboard open Developers, then API keys, and create a restricted key.",
                "Give it Read access to Balance. Nothing else is needed, and nothing should be set to Write.",
                "Paste the key here. It starts with rk_live_.",
            ],
            fields: vec![CredentialField { name: KEY, label: "Restricted API key", placeholder: "rk_live_…", secret: true, multiline: false }],
            reports_balance: true,
        }
    }

    fn inspect(&self, credentials: &Credentials) -> CoreResult<CredentialSummary> {
        let key = Self::key(credentials);
        let ending = stripeapi::key_hint(key).replace('…', "");
        Ok(match stripeapi::key_kind(key)? {
            KeyKind::Restricted => CredentialSummary { hint: format!("restricted key ending {ending}"), warning: None },
            KeyKind::FullAccess => CredentialSummary {
                hint: format!("full-access key ending {ending}"),
                warning: Some("This key can move money in your Stripe account. Replace it with a restricted, read-only key.".into()),
            },
        })
    }

    async fn check(&self, http: &reqwest::Client, credentials: &Credentials) -> StoreResult<()> {
        let key = Self::key(credentials);
        self.balance(http, key).await?;
        self.get::<Page>(http, key, "/v1/balance_transactions", &[("limit", "1".to_string())]).await.map(drop)
    }

    /// The cursor is the creation time of the newest transaction seen, in seconds since 1970.
    async fn fetch(&self, http: &reqwest::Client, credentials: &Credentials, cursor: Option<&str>, reading: &Reading) -> StoreResult<Fetched> {
        let key = Self::key(credentials);
        let since = cursor.and_then(|c| c.parse::<i64>().ok()).map(|newest| newest - OVERLAP_SECONDS);
        let begin = reading.since.and_then(|d| d.and_hms_opt(0, 0, 0)).map(|t| t.and_utc().timestamp());
        let since = since.max(begin);
        let transactions = self.transactions(http, key, since).await?;
        let balance_cents = self.balance(http, key).await?;
        Ok(Fetched {
            rows: stripeapi::rows(&transactions)?,
            cursor: transactions.iter().map(|t| t.created).max().map(|newest| newest.to_string()),
            balance_cents: Some(balance_cents),
        })
    }

    fn pay_links(&self) -> Option<&dyn PayLinks> {
        Some(self)
    }
}

#[derive(Deserialize)]
struct Link {
    id: String,
    url: String,
}

#[async_trait]
impl PayLinks for StripeApi {
    fn describe(&self) -> ApiDescription {
        ApiDescription {
            service: "Stripe",
            summary: "Customers open the link and pay by card, or however else you accept payments at Stripe. Stripe takes its usual fee.",
            steps: &[
                "In the Stripe Dashboard open Developers, then API keys, and create a restricted key.",
                "Give it Write access to Payment Links. Leave everything else at None.",
                "Paste the key here. It is a second key, next to the one that reads your balance.",
            ],
            fields: vec![CredentialField { name: KEY, label: "Restricted key for payment links", placeholder: "rk_live_…", secret: true, multiline: false }],
            reports_balance: false,
        }
    }

    fn inspect(&self, credentials: &Credentials) -> CoreResult<String> {
        let key = Self::key(credentials);
        match stripeapi::key_kind(key)? {
            KeyKind::Restricted => {
                let test = if key.starts_with("rk_test_") { "test " } else { "" };
                Ok(format!("{test}key ending {}", stripeapi::key_hint(key).replace('…', "")))
            }
            KeyKind::FullAccess => Err(CoreError::Invalid("this key can move money in your Stripe account; create a restricted key that can only write Payment Links (it starts with rk_)".into())),
        }
    }

    async fn check(&self, http: &reqwest::Client, credentials: &Credentials) -> StoreResult<()> {
        let request = http.get(format!("{}/v1/payment_links", self.base)).query(&[("limit", "1")]);
        self.answer::<serde_json::Value>(request, Self::key(credentials), LINKS_ACCESS).await.map(drop)
    }

    async fn make(&self, http: &reqwest::Client, credentials: &Credentials, order: &PayOrder) -> StoreResult<MadePayLink> {
        let form = [
            ("line_items[0][quantity]", "1".to_string()),
            ("line_items[0][price_data][currency]", "usd".to_string()),
            ("line_items[0][price_data][unit_amount]", order.amount_cents.to_string()),
            ("line_items[0][price_data][product_data][name]", order.description.clone()),
            // Stripe repeats this in its list of transactions, where the payment is recognized by it.
            ("payment_intent_data[description]", order.description.clone()),
            ("restrictions[completed_sessions][limit]", "1".to_string()),
            ("inactive_message", format!("Invoice {} has been paid or has changed. Please ask us if you are not sure.", order.number)),
        ];
        let link: Link = self.answer(self.change(http, "/v1/payment_links", &form), Self::key(credentials), LINKS_ACCESS).await?;
        Ok(MadePayLink { external_id: link.id, url: link.url })
    }

    async fn close(&self, http: &reqwest::Client, credentials: &Credentials, external_id: &str) -> StoreResult<()> {
        let request = self.change(http, &format!("/v1/payment_links/{external_id}"), &[("active", "false".to_string())]);
        let response = self.send(request, Self::key(credentials)).await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        Self::read::<serde_json::Value>(response, LINKS_ACCESS).await.map(drop)
    }
}
