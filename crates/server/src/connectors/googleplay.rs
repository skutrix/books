//! Google Play: the monthly earnings reports Google puts in the developer's storage bucket.

use skutrix_books_core::{playcsv, textfile, CoreError, CoreResult, Feed};
use skutrix_books_store::StoreResult;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use super::jwt::Key;
use super::{problem, ApiConnector, ApiDescription, CredentialField, CredentialSummary, Credentials, Fetched, Reading};

pub const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_STORAGE: &str = "https://storage.googleapis.com";
const BUCKET: &str = "bucket";
const KEY: &str = "service_account";
const FOLDER: &str = "earnings/";
/// Reports that need the other of the two permissions, asked for only to tell which one is missing.
const OTHER_FOLDER: &str = "stats/";
/// A stop for runaway paging.
const MAX_PAGES: usize = 100;

pub struct GooglePlay {
    token_url: String,
    storage: String,
}

/// The parts of a service account's key file that are used. Its own token address is not: the key goes only to Google's.
#[derive(Deserialize)]
struct Account {
    #[serde(rename = "type")]
    kind: String,
    client_email: String,
    private_key: String,
}

#[derive(Deserialize)]
struct Listing {
    #[serde(default)]
    items: Vec<Report>,
    #[serde(rename = "nextPageToken")]
    next: Option<String>,
}

#[derive(Deserialize)]
struct Report {
    name: String,
    /// When Google last wrote it, so that a corrected report is read again.
    #[serde(default)]
    updated: String,
}

impl Report {
    /// The month in a name such as `earnings/earnings_202611_0123-4.zip`, as "202611".
    fn month(&self) -> Option<&str> {
        self.name.strip_prefix(FOLDER)?.strip_prefix("earnings_")?.get(..6).filter(|m| m.chars().all(|c| c.is_ascii_digit()))
    }
}

fn account(credentials: &Credentials) -> CoreResult<Account> {
    let account: Account = serde_json::from_str(credentials.get(KEY).map(String::as_str).unwrap_or_default())
        .map_err(|_| CoreError::Invalid("the key should be the whole contents of the JSON file Google gave you for the service account".into()))?;
    if account.kind != "service_account" {
        return Err(CoreError::Invalid("that JSON file is not a service account's key".into()));
    }
    Ok(account)
}

/// Whether this is an account Google Cloud makes by itself for virtual machines or App Engine. Its key is easily created
/// by mistake for that of the account invited to the Play Console, and often opens the whole Cloud project.
fn automatic(email: &str) -> bool {
    email.ends_with("-compute@developer.gserviceaccount.com") || email.ends_with("@appspot.gserviceaccount.com")
}

/// The bucket's name, whether the owner pasted it alone or as the address the Play Console copies.
fn bucket(credentials: &Credentials) -> CoreResult<String> {
    let entered = credentials.get(BUCKET).map(String::as_str).unwrap_or_default();
    let name = entered.trim_start_matches("gs://").split('/').next().unwrap_or_default();
    if name.starts_with("pubsite_prod") && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        Ok(name.to_string())
    } else {
        Err(CoreError::Invalid("the Cloud Storage address starts with gs://pubsite_prod; copy it from Download reports in the Play Console".into()))
    }
}

/// The reason in an error Google sent, ready to follow a sentence; nothing when it gave none.
fn said(body: &str) -> String {
    let answer: Value = serde_json::from_str(body).unwrap_or_default();
    match answer["error"]["message"].as_str().map(str::trim) {
        Some(message) if !message.is_empty() => format!(" It says: “{}”", message.chars().take(400).collect::<String>()),
        _ => String::new(),
    }
}

impl GooglePlay {
    pub fn new(token_url: impl Into<String>, storage: impl Into<String>) -> Self {
        GooglePlay { token_url: token_url.into(), storage: storage.into() }
    }

    async fn token(&self, http: &reqwest::Client, credentials: &Credentials) -> StoreResult<String> {
        let account = account(credentials)?;
        let now = chrono::Utc::now().timestamp();
        let claims = json!({ "iss": account.client_email, "scope": "https://www.googleapis.com/auth/devstorage.read_only", "aud": GOOGLE_TOKEN, "iat": now, "exp": now + 1800 });
        let assertion = Key::rsa(&account.private_key)?.sign(None, &claims)?;
        let response = http
            .post(&self.token_url)
            .form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &assertion)])
            .send()
            .await
            .map_err(|e| problem(format!("could not reach Google: {}", e.without_url())))?;
        let accepted = response.status().is_success();
        let answer: Value = response.json().await.unwrap_or_default();
        match answer["access_token"].as_str() {
            Some(token) if accepted => Ok(token.to_string()),
            _ => Err(problem(format!(
                "Google did not accept the service account's key. It may have been deleted; create a new one and connect again. {}",
                answer["error_description"].as_str().unwrap_or_default()
            ))),
        }
    }

    async fn ask(&self, http: &reqwest::Client, token: &str, path: &[&str], query: &[(&str, &str)]) -> StoreResult<reqwest::Response> {
        let mut url = reqwest::Url::parse(&self.storage).map_err(|e| problem(e.to_string()))?;
        // Each piece is escaped whole, so a report's name keeps the slash that is part of it.
        url.path_segments_mut().map_err(|_| problem("the storage address is not a web address"))?.extend(["storage", "v1", "b"]).extend(path);
        http.get(url).bearer_auth(token).query(query).send().await.map_err(|e| problem(format!("could not reach Google: {}", e.without_url())))
    }

    async fn get(&self, http: &reqwest::Client, token: &str, path: &[&str], query: &[(&str, &str)]) -> StoreResult<reqwest::Response> {
        let response = self.ask(http, token, path, query).await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        // Google's own words name the account and what it lacks, which tells a wrong key from a missing permission.
        let reason = said(&response.text().await.unwrap_or_default());
        Err(problem(match status.as_u16() {
            401 | 403 => format!(
                "Google does not let this service account read the reports.{reason} In the Play Console, under Users and permissions, that same email address needs two account permissions: “View app information and download bulk reports” and “View financial data”. The Cloud Storage URI must come from the same developer account. Google can take a day or more to apply a change."
            ),
            404 => "Google has no reports at that address. Copy the Cloud Storage address again from Download reports in the Play Console.".to_string(),
            429 => "Google asked to slow down; try again in a minute.".to_string(),
            code => format!("Google answered with an error ({code}).{reason}"),
        }))
    }

    async fn reports(&self, http: &reqwest::Client, token: &str, bucket: &str) -> StoreResult<Vec<Report>> {
        let mut all = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![("prefix", FOLDER)];
            if let Some(page) = &page {
                query.push(("pageToken", page));
            }
            let listing: Listing =
                self.get(http, token, &[bucket, "o"], &query).await?.json().await.map_err(|e| problem(format!("Google's answer could not be read: {}", e.without_url())))?;
            all.extend(listing.items.into_iter().filter(|r| r.month().is_some()));
            page = listing.next;
            if page.is_none() {
                all.sort_by(|a, b| a.name.cmp(&b.name));
                return Ok(all);
            }
        }
        Err(problem("Google listed more reports than can be read in one sync"))
    }
}

#[async_trait]
impl ApiConnector for GooglePlay {
    fn feed(&self) -> Feed {
        Feed::GooglePlay
    }

    fn describe(&self) -> ApiDescription {
        ApiDescription {
            service: "Google Play",
            summary: "Connect with a service account so that each month’s earnings report is read when Google publishes it, around the 5th.",
            steps: &[
                "In the Google Cloud console create a service account, then a key for it of type JSON. It needs no roles there. Do not use the “Compute Engine default” account.",
                "In the Play Console open Users and permissions and invite the service account’s email address. Under Account permissions tick both “View app information and download bulk reports” and “View financial data”.",
                "In the Play Console open Download reports, Financial, and copy the Cloud Storage URI.",
                "Paste both here. Google can take a day or more to let a new account in.",
            ],
            fields: vec![
                CredentialField { name: BUCKET, label: "Cloud Storage URI", placeholder: "gs://pubsite_prod_rev_…", secret: false, multiline: false },
                CredentialField { name: KEY, label: "Service account key (JSON)", placeholder: "{ \"type\": \"service_account\", … }", secret: true, multiline: true },
            ],
            reports_balance: false,
        }
    }

    fn inspect(&self, credentials: &Credentials) -> CoreResult<CredentialSummary> {
        bucket(credentials)?;
        let account = account(credentials)?;
        Key::rsa(&account.private_key)?;
        let warning = automatic(&account.client_email)
            .then(|| "This key is of an account Google Cloud made by itself, which often may change everything in that Cloud project. A service account made only for this app is safer.".to_string());
        Ok(CredentialSummary { hint: account.client_email, warning })
    }

    async fn check(&self, http: &reqwest::Client, credentials: &Credentials, _reading: &Reading) -> StoreResult<()> {
        let token = self.token(http, credentials).await?;
        let (bucket, email) = (bucket(credentials)?, account(credentials)?.client_email);
        let path = [bucket.as_str(), "o"];
        let Err(refused) = self.get(http, &token, &path, &[("prefix", FOLDER), ("maxResults", "1")]).await else { return Ok(()) };
        // Refused, the key is still good and the bucket exists: Google answers otherwise for either. What is left is told
        // apart by whether the account can see the reports that need no financial permission.
        let first = self.ask(http, &token, &path, &[("prefix", FOLDER), ("maxResults", "1")]).await?;
        if first.status() != reqwest::StatusCode::FORBIDDEN {
            return Err(refused);
        }
        let reason = said(&first.text().await.unwrap_or_default());
        let others = self.ask(http, &token, &path, &[("prefix", OTHER_FOLDER), ("maxResults", "1")]).await?.status().is_success();
        Err(problem(if automatic(&email) && !others {
            format!(
                "The key works, but it is of {email}, an account Google Cloud made by itself, and Google gives it none of the reports in {bucket}. The account invited to the Play Console is probably another one: compare this address with the one under Users and permissions there. In the Google Cloud console, under Service accounts, open the invited account, create a JSON key for it, and paste that key here.{reason}"
            )
        } else if others {
            format!("{email} can read this account’s other reports, but not the financial ones. In the Play Console, under Users and permissions, give it “View financial data” under Account permissions, not only for single apps.{reason}")
        } else {
            format!(
                "The key works and the storage {bucket} exists, but Google gives {email} none of its reports. Check that exactly this address is listed under Users and permissions with both “View app information and download bulk reports” and “View financial data” under Account permissions, and that the URI was copied from the same developer account. If all of that is right, the permissions have not reached Google’s storage yet, which can take a day or more.{reason}"
            )
        }))
    }

    /// The cursor is when the newest report seen was last written.
    async fn fetch(&self, http: &reqwest::Client, credentials: &Credentials, cursor: Option<&str>, reading: &Reading) -> StoreResult<Fetched> {
        let bucket = bucket(credentials)?;
        let token = self.token(http, credentials).await?;
        let from = reading.since.map(|d| d.format("%Y%m").to_string());
        let mut newest = cursor.map(String::from);
        let mut rows = Vec::new();
        for report in self.reports(http, &token, &bucket).await? {
            let wanted = from.as_deref().is_none_or(|from| report.month().is_some_and(|m| m >= from));
            if !wanted || cursor.is_some_and(|c| report.updated.as_str() <= c) {
                continue;
            }
            let file = self.get(http, &token, &[&bucket, "o", &report.name], &[("alt", "media")]).await?;
            let bytes = file.bytes().await.map_err(|e| problem(format!("{} could not be downloaded: {}", report.name, e.without_url())))?;
            let month = report.month().unwrap_or_default();
            let read = textfile::text_of(&bytes).and_then(|text| playcsv::parse(&text));
            rows.extend(read.map_err(|e| problem(format!("the earnings report for {}-{}: {e}", &month[..4], &month[4..])))?);
            newest = newest.max(Some(report.updated));
        }
        Ok(Fetched { rows, cursor: newest, balance_cents: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bucket_is_taken_from_the_address_the_console_copies() {
        let of = |text: &str| bucket(&Credentials::from([(BUCKET.to_string(), text.to_string())]));
        assert_eq!(of("gs://pubsite_prod_rev_0123456789/earnings/").unwrap(), "pubsite_prod_rev_0123456789");
        assert_eq!(of("pubsite_prod_0123").unwrap(), "pubsite_prod_0123");
        assert!(of("https://play.google.com").is_err() && of("gs://someone-else").is_err());
    }
}
