//! Microsoft: invoices for Azure and other Microsoft services, over the Azure billing API.

use std::time::Duration;

use skutrix_books_core::{money, CoreError, CoreResult, DocumentKind};
use skutrix_books_store::{Description, StoreResult};
use async_trait::async_trait;
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::Value;

use super::{DocumentConnector, DocumentSession, RemoteDocument};
use crate::connectors::{problem, ApiDescription, CredentialField, CredentialSummary, Credentials};

pub const SIGN_IN: &str = "https://login.microsoftonline.com";
pub const MANAGEMENT: &str = "https://management.azure.com";
const API_VERSION: &str = "2024-04-01";
const TENANT: &str = "tenant_id";
const CLIENT: &str = "client_id";
const SECRET: &str = "client_secret";
const MAX_PAGES: usize = 100;
/// Microsoft prepares a download first; it is asked for again this many times, a few seconds apart.
const DOWNLOAD_TRIES: usize = 20;

pub struct Microsoft {
    sign_in: String,
    management: String,
}

struct Session {
    http: reqwest::Client,
    management: String,
    token: String,
    accounts: Vec<Account>,
}

#[derive(Deserialize)]
struct Page<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(rename = "nextLink")]
    next: Option<String>,
}

#[derive(Deserialize)]
struct Account {
    name: String,
}

#[derive(Deserialize)]
struct Invoice {
    name: String,
    #[serde(default)]
    properties: InvoiceDetails,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct InvoiceDetails {
    invoice_date: Option<String>,
    status: Option<String>,
    total_amount: Option<Amount>,
    billed_amount: Option<Amount>,
}

#[derive(Deserialize)]
struct Amount {
    currency: Option<String>,
    value: Option<f64>,
}

impl Amount {
    fn cents(&self) -> Option<i64> {
        self.value.filter(|v| v.is_finite()).and_then(|v| money::parse_cents(&format!("{v:.2}")).ok())
    }
}

/// An id such as 11111111-2222-3333-4444-555555555555.
fn is_id(text: &str) -> bool {
    text.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && text.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
}

/// How a download was answered.
enum Answer {
    Ready(String),
    Wait(String, u64),
}

impl Microsoft {
    /// Where Microsoft is reached; tests point these at a stand-in.
    pub fn new(sign_in: impl Into<String>, management: impl Into<String>) -> Self {
        Microsoft { sign_in: sign_in.into(), management: management.into() }
    }
}

impl Session {
    /// Only Microsoft's own API gets the token, wherever a link in an answer points.
    fn own(&self, url: &str) -> StoreResult<()> {
        if url.starts_with(&format!("{}/", self.management)) {
            Ok(())
        } else {
            Err(problem("Microsoft's answer points outside its own API, so it was not followed"))
        }
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> StoreResult<reqwest::Response> {
        let response = request.bearer_auth(&self.token).send().await.map_err(|e| problem(format!("could not reach Microsoft: {}", e.without_url())))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let detail = response.json::<Value>().await.ok().and_then(|v| v["error"]["message"].as_str().map(String::from)).unwrap_or_default();
        Err(problem(match status.as_u16() {
            401 | 403 => format!("the app is not allowed to read your invoices. In the Azure portal open Cost Management + Billing, your billing account, Access control (IAM), and add the app as Billing account reader. {detail}"),
            429 => "Microsoft asked to slow down; try again in a few minutes.".to_string(),
            code => format!("Microsoft answered with an error ({code}). {detail}"),
        }))
    }

    async fn pages<T: serde::de::DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> StoreResult<Vec<T>> {
        let unread = |e: reqwest::Error| problem(format!("Microsoft's answer could not be read: {}", e.without_url()));
        let first = self.http.get(format!("{}{path}", self.management)).query(&[("api-version", API_VERSION)]).query(query);
        let mut page: Page<T> = self.send(first).await?.json().await.map_err(unread)?;
        let mut all = page.value;
        for _ in 0..MAX_PAGES {
            let Some(next) = page.next.filter(|n| !n.is_empty()) else { return Ok(all) };
            self.own(&next)?;
            page = self.send(self.http.get(next)).await?.json().await.map_err(unread)?;
            all.append(&mut page.value);
        }
        Err(problem("Microsoft listed more than can be read in one check"))
    }

    async fn answer(&self, request: reqwest::RequestBuilder, asked: &str) -> StoreResult<Answer> {
        let response = self.send(request).await?;
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(String::from);
        let wait = header("retry-after").and_then(|s| s.parse().ok()).unwrap_or(3).min(15);
        let location = header("location");
        if response.status() == reqwest::StatusCode::ACCEPTED {
            return Ok(Answer::Wait(location.unwrap_or_else(|| asked.to_string()), wait));
        }
        let ready: Value = response.json().await.map_err(|e| problem(format!("Microsoft's answer could not be read: {}", e.without_url())))?;
        // The answer to a finished wait may hold the link one level down.
        match ready["url"].as_str().or_else(|| ready["properties"]["url"].as_str()) {
            Some(url) => Ok(Answer::Ready(url.to_string())),
            None => Err(problem("Microsoft did not say where the invoice can be downloaded")),
        }
    }
}

#[async_trait]
impl DocumentSession for Session {
    async fn list(&self, since: NaiveDate) -> StoreResult<Vec<RemoteDocument>> {
        // Invoices are dated after the period they cover, so tomorrow is far enough whatever the time zone.
        let until = chrono::Utc::now().date_naive() + chrono::Duration::days(1);
        let mut found = Vec::new();
        for account in &self.accounts {
            let path = format!("/providers/Microsoft.Billing/billingAccounts/{}/invoices", account.name);
            let period = |format: &str| [("periodStartDate", since.format(format).to_string()), ("periodEndDate", until.format(format).to_string())];
            let invoices: Vec<Invoice> = match self.pages(&path, &period("%Y-%m-%d")).await {
                Ok(invoices) => invoices,
                // Microsoft's documentation names one way of writing the dates and shows another.
                Err(first) => self.pages(&path, &period("%m-%d-%Y")).await.map_err(|_| first)?,
            };
            for invoice in invoices {
                let details = invoice.properties;
                let total = details.total_amount.or(details.billed_amount);
                let void = details.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("void"));
                // Months without a charge still get an invoice; it supports no payment.
                if void || total.as_ref().and_then(Amount::cents) == Some(0) {
                    continue;
                }
                let date = details.invoice_date.as_deref().and_then(|d| d.get(..10)).and_then(|d| d.parse::<NaiveDate>().ok());
                found.push(RemoteDocument {
                    filename: format!("Microsoft invoice {}.pdf", invoice.name),
                    description: Description {
                        kind: Some(DocumentKind::Invoice),
                        title: Some(format!("Microsoft invoice {}", invoice.name)),
                        document_date: date,
                        amount_cents: total.filter(|t| t.currency.as_deref().is_none_or(|c| c.eq_ignore_ascii_case("usd"))).and_then(|t| t.cents()),
                        ..Default::default()
                    },
                    handle: format!("{path}/{}/download", invoice.name),
                    id: invoice.name,
                });
            }
        }
        found.sort_by_key(|d| d.description.document_date);
        Ok(found)
    }

    async fn download(&self, document: &RemoteDocument) -> StoreResult<Vec<u8>> {
        let asked = format!("{}{}?api-version={API_VERSION}", self.management, document.handle);
        let mut answer = self.answer(self.http.post(&asked).header("content-length", "0"), &asked).await?;
        for _ in 0..DOWNLOAD_TRIES {
            let (next, seconds) = match answer {
                Answer::Ready(url) => {
                    // The link carries its own permission, so the token stays here.
                    let file = self.http.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| problem(format!("invoice {} could not be downloaded: {}", document.id, e.without_url())))?;
                    return Ok(file.bytes().await.map_err(|e| problem(format!("invoice {} could not be downloaded: {}", document.id, e.without_url())))?.to_vec());
                }
                Answer::Wait(next, seconds) => (next, seconds),
            };
            self.own(&next)?;
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            answer = self.answer(self.http.get(&next), &next).await?;
        }
        Err(problem(format!("Microsoft was still preparing invoice {}; the next check asks again", document.id)))
    }
}

#[async_trait]
impl DocumentConnector for Microsoft {
    fn service(&self) -> &'static str {
        "microsoft"
    }

    fn vendors(&self) -> &'static [&'static str] {
        &["microsoft", "azure", "msft"]
    }

    fn describe(&self) -> ApiDescription {
        ApiDescription {
            service: "Microsoft billing",
            summary: "Connect with an app registration that can only read billing, so that every Microsoft invoice arrives on its own.",
            steps: &[
                "In the Azure portal open Microsoft Entra ID, App registrations, and register a new app. Copy its application (client) ID and directory (tenant) ID.",
                "In that app open Certificates & secrets, create a client secret, and copy its value.",
                "Open Cost Management + Billing, your billing account, Access control (IAM), and add the app as Billing account reader.",
            ],
            fields: vec![
                CredentialField { name: TENANT, label: "Directory (tenant) ID", placeholder: "00000000-0000-0000-0000-000000000000", secret: false, multiline: false },
                CredentialField { name: CLIENT, label: "Application (client) ID", placeholder: "00000000-0000-0000-0000-000000000000", secret: false, multiline: false },
                CredentialField { name: SECRET, label: "Client secret value", placeholder: "", secret: true, multiline: false },
            ],
            reports_balance: false,
        }
    }

    fn inspect(&self, credentials: &Credentials) -> CoreResult<CredentialSummary> {
        let of = |name: &str| credentials.get(name).map(String::as_str).unwrap_or_default();
        if !is_id(of(TENANT)) || !is_id(of(CLIENT)) {
            return Err(CoreError::Invalid("the tenant and client IDs look like 00000000-0000-0000-0000-000000000000; copy them from the app's Overview page".into()));
        }
        if is_id(of(SECRET)) {
            return Err(CoreError::Invalid("that is the secret's ID; copy the Value beside it, which Azure shows only when the secret is created".into()));
        }
        Ok(CredentialSummary { hint: format!("app ending {}", &of(CLIENT)[32..]), warning: None })
    }

    async fn open(&self, http: &reqwest::Client, credentials: &Credentials) -> StoreResult<Box<dyn DocumentSession>> {
        let of = |name: &str| credentials.get(name).map(String::as_str).unwrap_or_default();
        let response = http
            .post(format!("{}/{}/oauth2/v2.0/token", self.sign_in, of(TENANT)))
            .form(&[("client_id", of(CLIENT)), ("client_secret", of(SECRET)), ("grant_type", "client_credentials"), ("scope", "https://management.azure.com/.default")])
            .send()
            .await
            .map_err(|e| problem(format!("could not reach Microsoft: {}", e.without_url())))?;
        let accepted = response.status().is_success();
        let answer: Value = response.json().await.unwrap_or_default();
        let Some(token) = answer["access_token"].as_str().filter(|_| accepted) else {
            // The first line says what is wrong; the rest are trace numbers.
            let why = answer["error_description"].as_str().and_then(|d| d.lines().next()).unwrap_or_default();
            return Err(problem(format!("Microsoft did not accept the app's credentials. The secret may have expired or been mistyped. {why}")));
        };
        let mut session = Session { http: http.clone(), management: self.management.clone(), token: token.to_string(), accounts: Vec::new() };
        session.accounts = session.pages("/providers/Microsoft.Billing/billingAccounts", &[]).await?;
        if session.accounts.is_empty() {
            return Err(problem("the app signed in but sees no billing account. In the Azure portal open Cost Management + Billing, your billing account, Access control (IAM), and add the app as Billing account reader"));
        }
        Ok(Box::new(session))
    }
}
