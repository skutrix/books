//! California's rate by address, from the state's Department of Tax and Fee Administration.
//! https://services.maps.cdtfa.ca.gov/ describes it. It needs no key and is sent the street, city and ZIP code.

use async_trait::async_trait;
use serde_json::Value;
use skutrix_books_core::salestax::{california, ensure_current, FoundRate};
use skutrix_books_store::StoreResult;

use super::{TaxProvider, TaxProviderDescription, TaxQuestion};
use crate::connectors::problem;

pub const CDTFA: &str = "https://services.maps.cdtfa.ca.gov";

pub struct California {
    base: String,
}

impl California {
    pub fn new(base: impl Into<String>) -> Self {
        California { base: base.into() }
    }
}

#[async_trait]
impl TaxProvider for California {
    fn describe(&self) -> TaxProviderDescription {
        TaxProviderDescription {
            id: "california",
            name: "California's rate service",
            states: &["CA"],
            about: "The state's own service finds the rate by address. When an invoice needs the rate, it is sent the customer's street, city and ZIP code, and nothing else. The answer is kept for the month, so the same address is not sent for every invoice.",
            website: "https://services.maps.cdtfa.ca.gov/",
            taxed: "https://cdtfa.ca.gov/taxes-and-fees/noticeofemergency-digitalproducts.pdf",
        }
    }

    async fn rate(&self, http: &reqwest::Client, question: &TaxQuestion) -> StoreResult<FoundRate> {
        let place = &question.address;
        ensure_current(question.day, question.today)?;
        if place.street.is_empty() {
            return Err(problem("California's rate service needs a street address with a house number"));
        }
        let asked = http.get(format!("{}/api/taxrate/GetRateByAddress", self.base)).query(&[("address", &place.street), ("city", &place.city), ("zip", &place.zip)]).send().await;
        let answer = asked.map_err(|_| problem("California's rate service could not be reached; try again later"))?;
        match answer.status().as_u16() {
            200 => {}
            // What it says is wrong with the address is left out: it is another's text.
            400 => return Err(problem("California's rate service could not use this address; check the street, city and ZIP code")),
            status => return Err(problem(format!("California's rate service answered with an error ({status}); try again later"))),
        }
        let answer: Value = answer.json().await.map_err(|_| problem("California's rate service gave an answer that cannot be read"))?;
        Ok(california(&answer)?)
    }
}
