//! Where sales tax rates are looked up, what is taxed in each state, and the rates that were found.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::salestax::{line_tax, rate_key, sale, state_name, FoundRate, LineTax, Sale, TaxCategory};
use skutrix_books_core::Actor;
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};

use crate::customers::{invalid, settings};
use crate::invoices::{json, stored};
use crate::platforms::parse_day;
use crate::{not_found, Store, StoreResult};

/// Who provides the rates of a state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct SalesTaxSource {
    pub state: String,
    pub provider: String,
}

/// The owner's answer on whether a category is taxed in a state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct SalesTaxRule {
    pub state: String,
    pub category: String,
    pub taxed: bool,
}

/// What settles the tax of an invoice's lines, all of it known already. Nothing is looked up here.
pub(crate) struct Automatic {
    sale: Sale,
    rules: Vec<SalesTaxRule>,
    found: Option<FoundRate>,
}

impl Automatic {
    pub async fn load(conn: &mut SqliteConnection, company_id: i64, customer_id: i64, day: NaiveDate) -> StoreResult<Self> {
        let (sale, provider) = sale_to(conn, company_id, customer_id).await?;
        let rules = rules(conn, company_id).await?;
        let found = match (&sale, provider) {
            (Sale::At { address, seller_within, .. }, Some(provider)) => remembered(conn, company_id, &provider, &rate_key(address, *seller_within, day)).await?.map(|(found, _)| found),
            _ => None,
        };
        Ok(Automatic { sale, rules, found })
    }

    pub fn line(&self, category: Option<&str>, product_has_rate: bool) -> StoreResult<LineTax> {
        let category = category.map(TaxCategory::parse).transpose()?;
        let answered = match (&self.sale, category) {
            (Sale::At { address, .. }, Some(category)) => self.rules.iter().find(|r| r.state == address.state && r.category == category.as_str()).map(|r| r.taxed),
            _ => None,
        };
        Ok(line_tax(&self.sale, category, answered, product_has_rate, self.found.as_ref()))
    }
}

async fn sources(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Vec<SalesTaxSource>> {
    Ok(sqlx::query_as("SELECT state, provider FROM sales_tax_sources WHERE company_id = ?1 ORDER BY state").bind(company_id).fetch_all(conn).await?)
}

async fn rules(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Vec<SalesTaxRule>> {
    Ok(sqlx::query_as("SELECT state, category, taxed FROM sales_tax_rules WHERE company_id = ?1 ORDER BY state, category").bind(company_id).fetch_all(conn).await?)
}

async fn sale_to(conn: &mut SqliteConnection, company_id: i64, customer_id: i64) -> StoreResult<(Sale, Option<String>)> {
    let customer: Option<(String, bool)> = sqlx::query_as("SELECT address, tax_exempt FROM customers WHERE id = ?1 AND company_id = ?2").bind(customer_id).bind(company_id).fetch_optional(&mut *conn).await?;
    let Some((address, exempt)) = customer else { return not_found(format!("customer {customer_id}")) };
    let sources = sources(conn, company_id).await?;
    let (settings, _) = settings(conn, company_id).await?;
    let states: Vec<String> = sources.iter().map(|s| s.state.clone()).collect();
    let sale = sale(exempt, &address, &settings.address, &states);
    let provider = match &sale {
        Sale::At { address, .. } => sources.into_iter().find(|s| s.state == address.state).map(|s| s.provider),
        _ => None,
    };
    Ok((sale, provider))
}

/// A rate that was looked up before, and the day that was.
async fn remembered(conn: &mut SqliteConnection, company_id: i64, provider: &str, place: &str) -> StoreResult<Option<(FoundRate, NaiveDate)>> {
    let kept: Option<(String, String)> =
        sqlx::query_as("SELECT answer, found_on FROM found_tax_rates WHERE company_id = ?1 AND provider = ?2 AND place = ?3").bind(company_id).bind(provider).bind(place).fetch_optional(conn).await?;
    kept.map(|(answer, day)| Ok((stored(&answer)?, parse_day(&day)?))).transpose()
}

impl Store {
    pub async fn sales_tax_sources(&self, company_id: i64) -> StoreResult<Vec<SalesTaxSource>> {
        self.company(company_id).await?;
        sources(&mut *self.pool.acquire().await?, company_id).await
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

    pub async fn sales_tax_rules(&self, company_id: i64) -> StoreResult<Vec<SalesTaxRule>> {
        self.company(company_id).await?;
        rules(&mut *self.pool.acquire().await?, company_id).await
    }

    /// Says whether a category is taxed in a state. `None` takes the answer back. Issued invoices keep their tax.
    pub async fn set_sales_tax_rule(&self, actor: &Actor, company_id: i64, state: &str, category: TaxCategory, taxed: Option<bool>) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        if state_name(state).is_none() {
            return invalid(format!("{state:?} is not a state"));
        }
        if category == TaxCategory::Untaxed {
            return invalid("what is never taxed is not taxed in any state; give the product another category");
        }
        let _guard = self.write.lock().await;
        match taxed {
            Some(taxed) => {
                sqlx::query("INSERT INTO sales_tax_rules (company_id, state, category, taxed) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO UPDATE SET taxed = excluded.taxed")
                    .bind(company_id)
                    .bind(state)
                    .bind(category.as_str())
                    .bind(taxed)
                    .execute(&self.pool)
                    .await?
            }
            None => sqlx::query("DELETE FROM sales_tax_rules WHERE company_id = ?1 AND state = ?2 AND category = ?3").bind(company_id).bind(state).bind(category.as_str()).execute(&self.pool).await?,
        };
        Ok(())
    }

    /// Where a sale to the customer is taxed, and the source chosen for that state.
    pub async fn sale_to(&self, company_id: i64, customer_id: i64) -> StoreResult<(Sale, Option<String>)> {
        sale_to(&mut *self.pool.acquire().await?, company_id, customer_id).await
    }

    /// A rate that was looked up before, and the day that was.
    pub async fn remembered_rate(&self, company_id: i64, provider: &str, place: &str) -> StoreResult<Option<(FoundRate, NaiveDate)>> {
        remembered(&mut *self.pool.acquire().await?, company_id, provider, place).await
    }

    /// Keeps what a source answered, so that it is not asked again. Drafts take their rate from here.
    pub async fn remember_rate(&self, actor: &Actor, company_id: i64, provider: &str, place: &str, found: &FoundRate, found_on: NaiveDate) -> StoreResult<()> {
        ensure(actor, Action::Propose)?;
        let _guard = self.write.lock().await;
        sqlx::query(
            "INSERT INTO found_tax_rates (company_id, provider, place, answer, found_on) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT DO UPDATE SET answer = excluded.answer, found_on = excluded.found_on",
        )
        .bind(company_id)
        .bind(provider)
        .bind(place)
        .bind(json(found))
        .bind(found_on.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
