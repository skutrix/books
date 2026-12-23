//! Stripe: balance transactions and the current balance, over Stripe's API.

use skutrix_books_core::stripeapi::{self, BalanceTransaction, KeyKind};
use skutrix_books_core::{CoreResult, Feed};
use skutrix_books_store::StoreResult;
use async_trait::async_trait;
use serde::Deserialize;

use super::{problem, ApiConnector, ApiDescription, CredentialField, CredentialSummary, Credentials, Fetched, Reading};

pub const STRIPE_API: &str = "https://api.stripe.com";
/// Each sync re-reads this much before the newest transaction already seen, in case Stripe added one late.
const OVERLAP_SECONDS: i64 = 3 * 24 * 3600;
/// A stop for runaway paging: 100 transactions a page.
const MAX_PAGES: usize = 2000;
const KEY: &str = "api_key";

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
        let response = http
            .get(format!("{}{path}", self.base))
            .bearer_auth(key)
            .query(query)
            .send()
            .await
            // `without_url` keeps the message to the kind of failure.
            .map_err(|e| problem(format!("could not reach Stripe: {}", e.without_url())))?;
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
            401 => "Stripe did not accept the key. It may have been deleted or mistyped; replace it in Settings, under Connections.".to_string(),
            403 => format!("the key is not allowed to read this from Stripe. Give the restricted key Read access to Balance (balance_read). {detail}"),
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
}
