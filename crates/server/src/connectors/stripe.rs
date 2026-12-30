//! Stripe: balance transactions, the current balance and, if wanted, the sales tax in each charge, over Stripe's API.

use std::collections::{BTreeSet, HashMap};

use skutrix_books_core::stripeapi::{self, BalanceTransaction, KeyKind};
use skutrix_books_core::stripetax::{self, Charge, CheckoutSession, CreditNote, InvoicePayment, Refund};
use skutrix_books_core::{CoreResult, Feed};
use skutrix_books_store::{StoreError, StoreResult};
use async_trait::async_trait;
use futures_util::{stream, StreamExt, TryStreamExt};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::{problem, ApiConnector, ApiDescription, CredentialField, CredentialSummary, Credentials, Fetched, Reading};

pub const STRIPE_API: &str = "https://api.stripe.com";
/// Each sync re-reads this much before the newest transaction already seen, in case Stripe added one late.
const OVERLAP_SECONDS: i64 = 3 * 24 * 3600;
/// A stop for runaway paging: 100 transactions a page.
const MAX_PAGES: usize = 2000;
const KEY: &str = "api_key";
/// The version of Stripe's API the answers are read in, whatever the account's own default is. Older ones do not say
/// which invoice a payment paid.
const VERSION: &str = "2025-08-27.basil";
/// Sales and refunds whose tax is looked up at the same time. Each takes a few requests, and Stripe limits their rate.
const LOOKUPS: usize = 4;

pub struct StripeApi {
    base: String,
}

#[derive(Deserialize)]
struct Page<T> {
    data: Vec<T>,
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

    async fn get<T: DeserializeOwned>(&self, http: &reqwest::Client, key: &str, path: &str, query: &[(&str, String)]) -> StoreResult<T> {
        let response = http
            .get(format!("{}{path}", self.base))
            .bearer_auth(key)
            .header("Stripe-Version", VERSION)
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
            403 if path.starts_with("/v1/balance") => format!("the key is not allowed to read this from Stripe. Give the restricted key Read access to Balance (balance_read). {detail}"),
            403 => format!(
                "the key is not allowed to read the sales tax in your charges. In Stripe, give the restricted key Read access to Charges (charge_read), Invoices (invoice_read), Checkout Sessions (checkout_session_read) and Credit notes (credit_note_read). To import without it, choose not to split out sales tax in the platform's settings. {detail}"
            ),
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

    /// Everything a list holds, in Stripe's order: newest first.
    async fn list<T: DeserializeOwned>(&self, http: &reqwest::Client, key: &str, path: &str, filter: &[(&str, String)], id: fn(&T) -> &str) -> StoreResult<Vec<T>> {
        let mut all: Vec<T> = Vec::new();
        for _ in 0..MAX_PAGES {
            let mut query = vec![("limit", "100".to_string())];
            query.extend_from_slice(filter);
            if let Some(last) = all.last() {
                query.push(("starting_after", id(last).to_string()));
            }
            let page: Page<T> = self.get(http, key, path, &query).await?;
            let done = !page.has_more || page.data.is_empty();
            all.extend(page.data);
            if done {
                return Ok(all);
            }
        }
        Err(problem("Stripe returned more than can be read in one sync"))
    }

    /// Balance transactions created at or after `since`, oldest first.
    async fn transactions(&self, http: &reqwest::Client, key: &str, since: Option<i64>) -> StoreResult<Vec<BalanceTransaction>> {
        let filter: Vec<_> = since.map(|since| ("created[gte]", since.to_string())).into_iter().collect();
        let mut all = self.list(http, key, "/v1/balance_transactions", &filter, |t: &BalanceTransaction| &t.id).await?;
        all.reverse();
        Ok(all)
    }

    /// The sales tax the company collected in each of the transactions that has some, by the transaction's id.
    async fn collected_taxes(&self, http: &reqwest::Client, key: &str, transactions: &[BalanceTransaction]) -> StoreResult<HashMap<String, i64>> {
        let lookups: Vec<_> = transactions
            .iter()
            .filter(|t| stripetax::may_hold_tax(t))
            .map(|t| async move { Ok::<_, StoreError>((t.id.clone(), self.collected_tax(http, key, t).await?)) })
            .collect();
        let found: Vec<(String, i64)> = stream::iter(lookups).buffered(LOOKUPS).try_collect().await?;
        Ok(found.into_iter().filter(|(_, tax)| *tax != 0).collect())
    }

    async fn collected_tax(&self, http: &reqwest::Client, key: &str, t: &BalanceTransaction) -> StoreResult<i64> {
        let source = t.source_id();
        if source.starts_with("ch_") || source.starts_with("py_") {
            let (charge, _, tax) = self.charge_tax(http, key, source).await?;
            return Ok(stripetax::share(t.amount, tax, charge.amount));
        }
        if !source.starts_with("re_") && !source.starts_with("pyr_") {
            return Ok(0);
        }
        let refund: Refund = self.get(http, key, &format!("/v1/refunds/{source}"), &[]).await?;
        let Some(charge_id) = refund.charge else { return Ok(0) };
        let (charge, invoices, tax) = self.charge_tax(http, key, &charge_id).await?;
        if tax == 0 {
            return Ok(0);
        }
        let refunds = self.list(http, key, "/v1/refunds", &[("charge", charge_id)], |r: &Refund| &r.id).await?;
        let mut notes = Vec::new();
        for invoice in invoices.iter().map(|p| &p.invoice.id).collect::<BTreeSet<_>>() {
            notes.extend(self.list(http, key, "/v1/credit_notes", &[("invoice", invoice.clone())], |n: &CreditNote| &n.id).await?);
        }
        match stripetax::in_refunds(charge.amount, tax, &refunds, &notes).get(source) {
            Some(tax) => Ok(stripetax::share(t.amount, *tax, refund.amount)),
            None => Err(problem(format!("Stripe does not list refund {source} among the refunds of its charge, so the sales tax in it is not known. Sync again later."))),
        }
    }

    /// A charge, what it paid of which invoices, and the tax in it.
    async fn charge_tax(&self, http: &reqwest::Client, key: &str, id: &str) -> StoreResult<(Charge, Vec<InvoicePayment>, i64)> {
        let charge: Charge = self.get(http, key, &format!("/v1/charges/{id}"), &[("expand[]", "balance_transaction".into())]).await?;
        let Some(intent) = charge.payment_intent.clone() else { return Ok((charge, Vec::new(), 0)) };
        let paid = [("payment[type]", "payment_intent".to_string()), ("payment[payment_intent]", intent.clone()), ("expand[]", "data.invoice".into())];
        let invoices = self.list(http, key, "/v1/invoice_payments", &paid, |p: &InvoicePayment| &p.id).await?;
        let sessions = if invoices.is_empty() {
            self.list(http, key, "/v1/checkout/sessions", &[("payment_intent", intent)], |s: &CheckoutSession| &s.id).await?
        } else {
            Vec::new()
        };
        let tax = stripetax::in_charge(&charge, &invoices, sessions.first());
        Ok((charge, invoices, tax))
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
                "Give it Read access to Balance. Nothing should be set to Write.",
                "If you chose an account for the sales tax you collect, also give it Read access to Charges, Invoices, Checkout Sessions and Credit notes. Nothing else is needed.",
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

    async fn check(&self, http: &reqwest::Client, credentials: &Credentials, reading: &Reading) -> StoreResult<()> {
        let key = Self::key(credentials);
        self.balance(http, key).await?;
        let needed: &[&str] = if reading.sales_tax { &["/v1/charges", "/v1/invoice_payments", "/v1/checkout/sessions", "/v1/credit_notes"] } else { &[] };
        for path in ["/v1/balance_transactions"].iter().chain(needed) {
            self.get::<Page<serde_json::Value>>(http, key, path, &[("limit", "1".to_string())]).await?;
        }
        Ok(())
    }

    /// The cursor is the creation time of the newest transaction seen, in seconds since 1970.
    async fn fetch(&self, http: &reqwest::Client, credentials: &Credentials, cursor: Option<&str>, reading: &Reading) -> StoreResult<Fetched> {
        let key = Self::key(credentials);
        let since = cursor.and_then(|c| c.parse::<i64>().ok()).map(|newest| newest - OVERLAP_SECONDS);
        let begin = reading.since.and_then(|d| d.and_hms_opt(0, 0, 0)).map(|t| t.and_utc().timestamp());
        let since = since.max(begin);
        let transactions = self.transactions(http, key, since).await?;
        let taxes = if reading.sales_tax { self.collected_taxes(http, key, &transactions).await? } else { HashMap::new() };
        let balance_cents = self.balance(http, key).await?;
        Ok(Fetched {
            rows: stripeapi::rows(&transactions, &taxes)?,
            cursor: transactions.iter().map(|t| t.created).max().map(|newest| newest.to_string()),
            balance_cents: Some(balance_cents),
        })
    }
}
