//! What a currency was worth in dollars on a day, from public reference rates.
//!
//! Only the currency and the day are sent. The first source is the European Central Bank's rates; the second
//! covers the currencies the bank does not publish.

use skutrix_books_store::StoreResult;
use chrono::NaiveDate;
use serde_json::Value;

use super::problem;

pub struct Rates {
    ecb: String,
    others: String,
}

impl Rates {
    pub fn standard() -> Self {
        Rates::new("https://api.frankfurter.dev", "https://cdn.jsdelivr.net/npm/@fawazahmed0")
    }

    pub fn new(ecb: impl Into<String>, others: impl Into<String>) -> Self {
        Rates { ecb: ecb.into(), others: others.into() }
    }

    async fn ask(http: &reqwest::Client, url: String) -> Option<Value> {
        let response = http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.json().await.ok()
    }

    /// Dollars per unit, in trillionths.
    pub async fn dollars(&self, http: &reqwest::Client, currency: &str, day: NaiveDate) -> StoreResult<i128> {
        if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase()) {
            return Err(problem(format!("{currency:?} is not a currency code")));
        }
        let mut found = Self::ask(http, format!("{}/v1/{day}?base={currency}&symbols=USD", self.ecb)).await.and_then(|v| v["rates"]["USD"].as_f64());
        if found.is_none() {
            let code = currency.to_lowercase();
            found = Self::ask(http, format!("{}/currency-api@{day}/v1/currencies/{code}.json", self.others)).await.and_then(|v| v[&code]["usd"].as_f64());
        }
        match found.map(|rate| (rate * 1e12).round() as i128) {
            Some(rate) if rate > 0 => Ok(rate),
            _ => Err(problem(format!("no exchange rate was found for {currency} on {day}; try again later"))),
        }
    }
}
