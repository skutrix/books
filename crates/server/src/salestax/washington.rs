//! Washington's rate by address, from the state's Department of Revenue.
//! https://dor.wa.gov/wa-sales-tax-rate-lookup-url-interface describes it. It needs no key and is sent the street,
//! city and ZIP code.

use async_trait::async_trait;
use skutrix_books_core::salestax::{ensure_current, washington, FoundRate};
use skutrix_books_store::StoreResult;

use super::{TaxProvider, TaxProviderDescription, TaxQuestion};
use crate::connectors::problem;

pub const DOR: &str = "https://webgis.dor.wa.gov";

pub struct Washington {
    base: String,
}

impl Washington {
    pub fn new(base: impl Into<String>) -> Self {
        Washington { base: base.into() }
    }
}

#[async_trait]
impl TaxProvider for Washington {
    fn describe(&self) -> TaxProviderDescription {
        TaxProviderDescription {
            id: "washington",
            name: "Washington's address look-up",
            states: &["WA"],
            about: "The state's own service finds the rate by address. When an invoice needs the rate, it is sent the customer's street, city and ZIP code, and nothing else. The answer is kept for the month, so the same address is not sent for every invoice.",
            website: "https://dor.wa.gov/wa-sales-tax-rate-lookup-url-interface",
            taxed: "https://www.streamlinedsalestax.org/Shared-Pages/State-taxability-matrix",
        }
    }

    async fn rate(&self, http: &reqwest::Client, question: &TaxQuestion) -> StoreResult<FoundRate> {
        let place = &question.address;
        ensure_current(question.day, question.today)?;
        let zip = place.plus4.as_ref().map_or(place.zip.clone(), |p| format!("{}-{p}", place.zip));
        let asked = http.get(format!("{}/webapi/AddressRates.aspx", self.base)).query(&[("output", "text"), ("addr", &place.street), ("city", &place.city), ("zip", &zip)]).send().await;
        let unreachable = |_| problem("Washington's address look-up could not be reached; try again later");
        let answer = asked.and_then(|r| r.error_for_status()).map_err(unreachable)?.text().await.map_err(unreachable)?;
        Ok(washington(&answer)?)
    }
}
