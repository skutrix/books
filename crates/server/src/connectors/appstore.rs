//! Apple App Store: the monthly financial reports of App Store Connect.

use std::collections::BTreeSet;

use skutrix_books_core::sources::app_store_commission;
use skutrix_books_core::{appstore, textfile, CoreError, CoreResult, Feed};
use skutrix_books_store::StoreResult;
use async_trait::async_trait;
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};

use super::jwt::Key;
use super::rates::Rates;
use super::{problem, ApiConnector, ApiDescription, CredentialField, CredentialSummary, Credentials, Fetched, Reading};

pub const APP_STORE_CONNECT: &str = "https://api.appstoreconnect.apple.com";
const ISSUER: &str = "issuer_id";
const KEY_ID: &str = "key_id";
const VENDOR: &str = "vendor_number";
const KEY: &str = "private_key";
/// How far back a first sync goes when no start date was chosen.
const MONTHS_BACK: i32 = 24;
/// A month that had no report is asked for again until it is this many months old.
const LATE_MONTHS: i32 = 6;
/// Apple names its months by its fiscal year, which begins in the autumn, so the newest report can carry a later month.
const MONTHS_AHEAD: i32 = 4;

pub struct AppStore {
    base: String,
    rates: Rates,
}

/// Months counted from year 0, for arithmetic.
fn month_number(day: NaiveDate) -> i32 {
    day.year() * 12 + day.month0() as i32
}

fn month_label(number: i32) -> String {
    format!("{}-{:02}", number.div_euclid(12), number.rem_euclid(12) + 1)
}

fn field<'a>(credentials: &'a Credentials, name: &str) -> &'a str {
    credentials.get(name).map(String::as_str).unwrap_or_default()
}

impl AppStore {
    pub fn new(base: impl Into<String>, rates: Rates) -> Self {
        AppStore { base: base.into(), rates }
    }

    fn token(credentials: &Credentials) -> CoreResult<String> {
        let now = chrono::Utc::now().timestamp();
        let claims = json!({ "iss": field(credentials, ISSUER), "iat": now, "exp": now + 900, "aud": "appstoreconnect-v1" });
        Key::p256(field(credentials, KEY))?.sign(Some(field(credentials, KEY_ID)), &claims)
    }

    /// One month's report for all countries, or `None` when Apple has none for it.
    async fn report(&self, http: &reqwest::Client, credentials: &Credentials, month: &str) -> StoreResult<Option<String>> {
        let query = [
            ("filter[regionCode]", "ZZ"),
            ("filter[reportType]", "FINANCIAL"),
            ("filter[reportDate]", month),
            ("filter[vendorNumber]", field(credentials, VENDOR)),
        ];
        let response = http
            .get(format!("{}/v1/financeReports", self.base))
            .bearer_auth(Self::token(credentials)?)
            .header("accept", "application/a-gzip, application/json")
            .query(&query)
            .send()
            .await
            .map_err(|e| problem(format!("could not reach App Store Connect: {}", e.without_url())))?;
        let status = response.status().as_u16();
        if status == 404 {
            return Ok(None);
        }
        let bytes = response.bytes().await.map_err(|e| problem(format!("Apple's answer could not be read: {}", e.without_url())))?;
        if (200..300).contains(&status) {
            return Ok(Some(textfile::text_of(&bytes)?));
        }
        let detail = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| v["errors"][0]["detail"].as_str().map(String::from)).unwrap_or_default();
        Err(problem(match status {
            401 => "Apple did not accept the key. Check the issuer ID and key ID, and that the key has not been revoked.".to_string(),
            403 => format!("the key is not allowed to read financial reports. Create one with the Finance role. {detail}"),
            429 => "Apple asked to slow down; try again in an hour.".to_string(),
            // A month Apple does not know yet is refused rather than reported as missing.
            400 if month > chrono::Utc::now().format("%Y-%m").to_string().as_str() => return Ok(None),
            code => format!("App Store Connect answered with an error ({code}). {detail}"),
        }))
    }
}

#[async_trait]
impl ApiConnector for AppStore {
    fn feed(&self) -> Feed {
        Feed::AppStore
    }

    fn describe(&self) -> ApiDescription {
        ApiDescription {
            service: "App Store Connect",
            summary: "Connect with an API key so that each month’s financial report is read when Apple publishes it. Sales in other currencies are converted with public reference rates.",
            steps: &[
                "In App Store Connect open Users and Access, then Integrations, and create a team key with the Finance role.",
                "Download the key (a .p8 file; Apple offers it once) and copy the issuer ID and the key ID shown there.",
                "The vendor number is in Payments and Financial Reports, at the top left.",
            ],
            fields: vec![
                CredentialField { name: ISSUER, label: "Issuer ID", placeholder: "57246542-96fe-1a63-e053-0824d011072a", secret: false, multiline: false },
                CredentialField { name: KEY_ID, label: "Key ID", placeholder: "2X9R4HXF34", secret: false, multiline: false },
                CredentialField { name: VENDOR, label: "Vendor number", placeholder: "80012345", secret: false, multiline: false },
                CredentialField { name: KEY, label: "Private key (.p8 file)", placeholder: "-----BEGIN PRIVATE KEY-----", secret: true, multiline: true },
            ],
            reports_balance: false,
        }
    }

    fn inspect(&self, credentials: &Credentials) -> CoreResult<CredentialSummary> {
        let vendor = field(credentials, VENDOR);
        if vendor.is_empty() || !vendor.chars().all(|c| c.is_ascii_digit()) {
            return Err(CoreError::Invalid("the vendor number is digits only, such as 80012345".into()));
        }
        Self::token(credentials)?;
        Ok(CredentialSummary { hint: format!("key {}, vendor {vendor}", field(credentials, KEY_ID)), warning: None })
    }

    async fn check(&self, http: &reqwest::Client, credentials: &Credentials, _reading: &Reading) -> StoreResult<()> {
        // Whether that month has a report does not matter, only that the key may ask.
        self.report(http, credentials, &month_label(month_number(chrono::Utc::now().date_naive()) - 2)).await.map(drop)
    }

    /// The cursor is the months whose report was read, separated by commas.
    async fn fetch(&self, http: &reqwest::Client, credentials: &Credentials, cursor: Option<&str>, reading: &Reading) -> StoreResult<Fetched> {
        let now = month_number(chrono::Utc::now().date_naive());
        let mut taken: BTreeSet<String> = cursor.unwrap_or_default().split(',').filter(|m| !m.is_empty()).map(String::from).collect();
        let mut from = reading.since.map(month_number).unwrap_or(now - MONTHS_BACK);
        if cursor.is_some() {
            from = from.max(now - LATE_MONTHS);
        }
        let commission = app_store_commission(&reading.options);
        let mut rows = Vec::new();
        for month in (from..=now + MONTHS_AHEAD).map(month_label) {
            if taken.contains(&month) {
                continue;
            }
            let Some(text) = self.report(http, credentials, &month).await? else { continue };
            let mut rates = appstore::Rates::new();
            for (currency, day) in appstore::currencies(&text)? {
                rates.insert((currency.clone(), day), self.rates.dollars(http, &currency, day).await?);
            }
            rows.extend(appstore::parse(&text, commission, &rates)?);
            taken.insert(month);
        }
        Ok(Fetched { rows, cursor: Some(taken.into_iter().collect::<Vec<_>>().join(",")), balance_cents: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_are_counted_across_years() {
        let december = month_number(NaiveDate::from_ymd_opt(2026, 12, 21).unwrap());
        assert_eq!([december - 12, december, december + 1].map(month_label), ["2025-12", "2026-12", "2027-01"]);
    }
}
