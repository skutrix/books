//! Where sales tax rates are looked up, and the rates that were found and used.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::salestax::state_name;
use skutrix_books_core::Actor;
use serde::Serialize;
use sqlx::FromRow;

use crate::customers::invalid;
use crate::{Store, StoreResult, TaxRate, TaxRateDraft};

/// Who provides the rates of a state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct SalesTaxSource {
    pub state: String,
    pub provider: String,
}

/// The rate that has this percentage and goes by `name`, or else the name a new one can have. The percentage of a
/// rate never changes, so when a place has a new one, or two, the later ones are numbered.
fn named_or_free(rates: &[TaxRate], name: &str, rate_ppm: i64) -> Result<TaxRate, String> {
    let mut candidate = name.to_string();
    let mut number = 1;
    while let Some(rate) = rates.iter().find(|r| r.name.eq_ignore_ascii_case(&candidate)) {
        if rate.rate_ppm == rate_ppm {
            return Ok(rate.clone());
        }
        number += 1;
        candidate = format!("{name} {number}");
    }
    Err(candidate)
}

impl Store {
    pub async fn sales_tax_sources(&self, company_id: i64) -> StoreResult<Vec<SalesTaxSource>> {
        self.company(company_id).await?;
        Ok(sqlx::query_as("SELECT state, provider FROM sales_tax_sources WHERE company_id = ?1 ORDER BY state").bind(company_id).fetch_all(&self.pool).await?)
    }

    /// Chooses who provides the rates of a state. `None` stops looking them up.
    pub async fn set_sales_tax_source(&self, actor: &Actor, company_id: i64, state: &str, provider: Option<&str>) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        if state_name(state).is_none() {
            return invalid(format!("{state:?} is not a state"));
        }
        let _guard = self.write.lock().await;
        match provider {
            Some(provider) => {
                sqlx::query("INSERT INTO sales_tax_sources (company_id, state, provider) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET provider = excluded.provider")
                    .bind(company_id)
                    .bind(state)
                    .bind(provider)
                    .execute(&self.pool)
                    .await?
            }
            None => sqlx::query("DELETE FROM sales_tax_sources WHERE company_id = ?1 AND state = ?2").bind(company_id).bind(state).execute(&self.pool).await?,
        };
        Ok(())
    }

    /// The company's tax rate for what was looked up, if it has one that is offered for invoices.
    pub async fn tax_rate_found(&self, company_id: i64, name: &str, rate_ppm: i64) -> StoreResult<Option<TaxRate>> {
        Ok(named_or_free(&self.tax_rates(company_id).await?, name, rate_ppm).ok().filter(|r| r.is_active))
    }

    /// Adds a rate that was looked up to the company's tax rates, unless it is there.
    pub async fn keep_found_rate(&self, actor: &Actor, company_id: i64, name: &str, rate_ppm: i64) -> StoreResult<TaxRate> {
        ensure(actor, Action::Administer)?;
        let (id, name) = match named_or_free(&self.tax_rates(company_id).await?, name, rate_ppm) {
            Ok(rate) if rate.is_active => return Ok(rate),
            Ok(rate) => (Some(rate.id), rate.name),
            Err(name) => (None, name),
        };
        self.save_tax_rate(actor, company_id, id, &TaxRateDraft { name, rate_ppm, is_active: Some(true) }).await
    }
}
