//! Who the company sells to, what it sells, the taxes it adds, and how its invoices look.

use skutrix_books_core::invoices::{Tax, CUSTOMER_CREDITS, INVOICE_SALES, RECEIVABLE};
use skutrix_books_core::platforms::{AccountNeed, SALES_TAX};
use skutrix_books_core::salestax::TaxCategory;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection};

use crate::platforms::{existing, new_account};
use crate::vendors::tidy;
use crate::{not_found, now, Account, Store, StoreError, StoreResult};

const MAX_NAMES: usize = 30;
const MAX_LOGO_BYTES: usize = 1024 * 1024;
const COLOR: &str = "#1f6b4f";

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CustomerDraft {
    pub name: String,
    /// Other names it pays under, as the bank writes them.
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub tax_id: String,
    /// Days to pay, when it is not the usual number.
    pub terms_days: Option<i64>,
    #[serde(default)]
    pub tax_exempt: bool,
    #[serde(default)]
    pub note: String,
    /// `false` keeps it out of the lists to choose from.
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Customer {
    pub id: i64,
    pub name: String,
    #[sqlx(skip)]
    pub names: Vec<String>,
    pub email: String,
    pub phone: String,
    pub address: String,
    pub tax_id: String,
    pub terms_days: Option<i64>,
    pub tax_exempt: bool,
    pub note: String,
    pub is_active: bool,
    /// Issued invoices that are not void, and what they came to after credit notes.
    pub invoices: i64,
    pub invoiced_cents: i64,
    pub owed_cents: i64,
    /// What it paid beyond its invoices.
    pub credit_cents: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProductDraft {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub unit_price_cents: i64,
    pub account_id: Option<i64>,
    /// The tax it has where rates are not looked up.
    pub tax_rate_id: Option<i64>,
    /// What it is for sales tax. With the customer's state it settles whether a line is taxed.
    pub tax_category: Option<TaxCategory>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Product {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub unit_price_cents: i64,
    pub account_id: Option<i64>,
    pub tax_rate_id: Option<i64>,
    pub tax_category: Option<String>,
    pub is_active: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TaxRateDraft {
    pub name: String,
    pub rate_ppm: i64,
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct TaxRate {
    pub id: i64,
    pub name: String,
    /// Parts per million: 88750 is 8.875%.
    pub rate_ppm: i64,
    pub is_active: bool,
}

/// How invoices look and where they are booked.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct InvoiceSettings {
    pub name: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub contact: String,
    #[serde(default)]
    pub tax_id: String,
    pub logo_id: Option<i64>,
    pub color: String,
    #[serde(default)]
    pub payment_instructions: String,
    #[serde(default)]
    pub footer: String,
    pub terms_days: i64,
    pub prefix: String,
    pub first_number: i64,
    pub receivable_account_id: Option<i64>,
    pub sales_account_id: Option<i64>,
    pub tax_account_id: Option<i64>,
    pub credits_account_id: Option<i64>,
}

/// An account invoices are booked to: the one chosen or found, or the name of the one that is made when it is needed.
#[derive(Debug, Clone, Serialize)]
pub struct InvoiceAccount {
    /// The setting that holds it, such as `sales_account_id`.
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub types: Vec<&'static str>,
    pub account_id: Option<i64>,
    pub new_name: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct InvoiceSetup {
    pub settings: InvoiceSettings,
    /// False until the owner has saved them once.
    pub saved: bool,
    pub accounts: Vec<InvoiceAccount>,
    pub next_number: String,
    /// The first number cannot change any more once an invoice has it.
    pub numbered: bool,
}

/// Which of the accounts in the settings is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uses {
    Receivable,
    Sales,
    Tax,
    Credits,
}

impl Uses {
    const ALL: [Uses; 4] = [Uses::Sales, Uses::Tax, Uses::Credits, Uses::Receivable];

    fn need(self) -> &'static AccountNeed {
        match self {
            Uses::Receivable => &RECEIVABLE,
            Uses::Sales => &INVOICE_SALES,
            Uses::Tax => &SALES_TAX,
            Uses::Credits => &CUSTOMER_CREDITS,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Uses::Receivable => "receivable_account_id",
            Uses::Sales => "sales_account_id",
            Uses::Tax => "tax_account_id",
            Uses::Credits => "credits_account_id",
        }
    }

    fn chosen(self, settings: &InvoiceSettings) -> Option<i64> {
        match self {
            Uses::Receivable => settings.receivable_account_id,
            Uses::Sales => settings.sales_account_id,
            Uses::Tax => settings.tax_account_id,
            Uses::Credits => settings.credits_account_id,
        }
    }
}

pub(crate) fn invalid<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(CoreError::Invalid(message.into()).into())
}

/// Text of several lines, without spaces at the ends of them or empty lines around it.
pub(crate) fn block(text: &str, most: usize, what: &str) -> StoreResult<String> {
    let text = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string();
    if text.chars().count() > most {
        return invalid(format!("{what} is at most {most} characters"));
    }
    Ok(text)
}

fn named(name: &str, what: &str) -> StoreResult<String> {
    let name = tidy(name);
    if name.is_empty() || name.chars().count() > 120 {
        return invalid(format!("{what} needs a name of at most 120 characters"));
    }
    Ok(name)
}

/// The unique constraint's failure, as a sentence.
fn taken(what: &str, name: &str) -> impl Fn(sqlx::Error) -> StoreError {
    let text = format!("there is already a {what} named {name}");
    move |e| match StoreError::from(e) {
        StoreError::Conflict(m) if m.contains("UNIQUE") => StoreError::Conflict(text.clone()),
        other => other,
    }
}

pub(crate) async fn account_of_kind(conn: &mut SqliteConnection, company_id: i64, id: i64, kinds: &[&str]) -> StoreResult<()> {
    let account: Option<Account> = sqlx::query_as("SELECT * FROM accounts WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(conn).await?;
    match account {
        None => not_found(format!("account {id}")),
        Some(a) if !a.is_active => invalid(format!("{} {} is no longer in use; choose another account", a.code, a.name)),
        Some(a) if !kinds.contains(&a.kind.as_str()) => invalid(format!("{} {} is of the type {}, and this needs an account of the type {}", a.code, a.name, a.kind, kinds.join(" or "))),
        Some(_) => Ok(()),
    }
}

async fn tax_rate_here(conn: &mut SqliteConnection, company_id: i64, id: i64) -> StoreResult<()> {
    let found: Option<i64> = sqlx::query_scalar("SELECT id FROM tax_rates WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(conn).await?;
    match found {
        Some(_) => Ok(()),
        None => not_found(format!("tax rate {id}")),
    }
}

/// The saved settings, or what the company's own details make of them. The flag says which.
pub(crate) async fn settings(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<(InvoiceSettings, bool)> {
    let saved: Option<InvoiceSettings> = sqlx::query_as("SELECT * FROM invoice_settings WHERE company_id = ?1").bind(company_id).fetch_optional(&mut *conn).await?;
    if let Some(saved) = saved {
        return Ok((saved, true));
    }
    let company: Option<(String, String, String)> = sqlx::query_as("SELECT name, legal_name, address FROM companies WHERE id = ?1").bind(company_id).fetch_optional(conn).await?;
    let Some((name, legal, address)) = company else { return not_found(format!("company {company_id}")) };
    let settings = InvoiceSettings {
        name: if legal.is_empty() { name } else { legal },
        address,
        contact: String::new(),
        tax_id: String::new(),
        logo_id: None,
        color: COLOR.into(),
        payment_instructions: String::new(),
        footer: String::new(),
        terms_days: 30,
        prefix: "INV-".into(),
        first_number: 1001,
        receivable_account_id: None,
        sales_account_id: None,
        tax_account_id: None,
        credits_account_id: None,
    };
    Ok((settings, false))
}

async fn write_settings(conn: &mut SqliteConnection, company_id: i64, s: &InvoiceSettings) -> StoreResult<()> {
    sqlx::query(
        "INSERT OR REPLACE INTO invoice_settings (company_id, name, address, contact, tax_id, logo_id, color, payment_instructions, footer, terms_days, prefix, first_number,
                receivable_account_id, sales_account_id, tax_account_id, credits_account_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )
    .bind(company_id)
    .bind(&s.name)
    .bind(&s.address)
    .bind(&s.contact)
    .bind(&s.tax_id)
    .bind(s.logo_id)
    .bind(&s.color)
    .bind(&s.payment_instructions)
    .bind(&s.footer)
    .bind(s.terms_days)
    .bind(&s.prefix)
    .bind(s.first_number)
    .bind(s.receivable_account_id)
    .bind(s.sales_account_id)
    .bind(s.tax_account_id)
    .bind(s.credits_account_id)
    .execute(conn)
    .await?;
    Ok(())
}

/// The account in the settings for one use, or the one that fits by its name. With `create` one is made when the books
/// have none, and remembered; that is only for what the owner does.
pub(crate) async fn account_for(conn: &mut SqliteConnection, company_id: i64, uses: Uses, create: bool) -> StoreResult<i64> {
    let (mut settings, _) = settings(conn, company_id).await?;
    let accounts: Vec<Account> = sqlx::query_as("SELECT * FROM accounts WHERE company_id = ?1").bind(company_id).fetch_all(&mut *conn).await?;
    let need = uses.need();
    let known = uses.chosen(&settings).filter(|id| accounts.iter().any(|a| a.id == *id && a.is_active)).or_else(|| existing(&accounts, need, &[]).map(|a| a.id));
    if let Some(id) = known {
        return Ok(id);
    }
    if !create {
        return invalid(format!("the books have no account for \"{}\" yet; the owner chooses one in the invoice settings", need.label));
    }
    let draft = new_account(need, &mut accounts.iter().map(|a| a.code.clone()).collect());
    crate::setup::ensure_new_account(conn, company_id, &draft).await?;
    let id = crate::setup::insert_account(conn, company_id, &draft).await?;
    let slot = match uses {
        Uses::Receivable => &mut settings.receivable_account_id,
        Uses::Sales => &mut settings.sales_account_id,
        Uses::Tax => &mut settings.tax_account_id,
        Uses::Credits => &mut settings.credits_account_id,
    };
    *slot = Some(id);
    write_settings(conn, company_id, &settings).await?;
    Ok(id)
}

/// The number the next invoice gets, and its place in the order.
pub(crate) async fn next_number(conn: &mut SqliteConnection, company_id: i64, settings: &InvoiceSettings) -> StoreResult<(i64, String)> {
    let last: Option<i64> = sqlx::query_scalar("SELECT MAX(seq) FROM invoices WHERE company_id = ?1").bind(company_id).fetch_one(conn).await?;
    let seq = last.map_or(settings.first_number, |n| n + 1);
    Ok((seq, format!("{}{seq}", settings.prefix)))
}

const CUSTOMERS: &str = "SELECT c.*, k.credit_cents,
        (SELECT COUNT(*) FROM invoices i WHERE i.customer_id = c.id AND i.issued_at IS NOT NULL AND i.voided_at IS NULL) AS invoices,
        COALESCE((SELECT SUM(b.total_cents - b.credited_cents) FROM invoice_balances b JOIN invoices i ON i.id = b.invoice_id WHERE i.customer_id = c.id AND i.voided_at IS NULL), 0) AS invoiced_cents,
        COALESCE((SELECT SUM(b.owed_cents) FROM invoice_balances b JOIN invoices i ON i.id = b.invoice_id WHERE i.customer_id = c.id AND i.voided_at IS NULL), 0) AS owed_cents
     FROM customers c JOIN customer_credits k ON k.customer_id = c.id";

async fn write_customer(conn: &mut SqliteConnection, actor: &Actor, company_id: i64, id: Option<i64>, draft: &CustomerDraft) -> StoreResult<i64> {
    let name = named(&draft.name, "a customer")?;
    let mut names: Vec<String> = Vec::new();
    for other in &draft.names {
        let other = tidy(other);
        if !other.is_empty() && !other.eq_ignore_ascii_case(&name) && !names.iter().any(|n| n.eq_ignore_ascii_case(&other)) {
            names.push(named(&other, "a customer")?);
        }
    }
    if names.len() > MAX_NAMES {
        return invalid(format!("a customer has at most {MAX_NAMES} other names"));
    }
    let email = draft.email.trim();
    if !email.is_empty() && (email.len() > 254 || email.contains(char::is_whitespace) || !email.split_once('@').is_some_and(|(who, host)| !who.is_empty() && host.contains('.') && !host.contains('@'))) {
        return invalid("the email address should look like name@example.com");
    }
    if draft.terms_days.is_some_and(|d| !(0..=365).contains(&d)) {
        return invalid("the days to pay are between 0 and 365");
    }
    // A name that means two customers would leave it open who paid.
    for candidate in std::iter::once(&name).chain(&names) {
        let taken: Option<String> = sqlx::query_scalar(
            "SELECT c.name FROM customers c WHERE c.company_id = ?1 AND c.id <> ?2 AND (c.name = ?3 OR EXISTS (SELECT 1 FROM customer_names n WHERE n.customer_id = c.id AND n.name = ?3))",
        )
        .bind(company_id)
        .bind(id.unwrap_or(0))
        .bind(candidate)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(taken) = taken {
            return Err(StoreError::Conflict(format!("{candidate} already belongs to the customer {taken}")));
        }
    }
    let id = match id {
        Some(id) => id,
        None => sqlx::query("INSERT INTO customers (company_id, name, created_by, created_at) VALUES (?1, ?2, ?3, ?4)")
            .bind(company_id)
            .bind(&name)
            .bind(actor.token_id)
            .bind(now())
            .execute(&mut *conn)
            .await?
            .last_insert_rowid(),
    };
    sqlx::query("UPDATE customers SET name = ?1, email = ?2, phone = ?3, address = ?4, tax_id = ?5, terms_days = ?6, tax_exempt = ?7, note = ?8, is_active = ?9 WHERE id = ?10")
        .bind(&name)
        .bind(email)
        .bind(block(&draft.phone, 60, "the phone number")?)
        .bind(block(&draft.address, 500, "the address")?)
        .bind(block(&draft.tax_id, 60, "the tax number")?)
        .bind(draft.terms_days)
        .bind(draft.tax_exempt)
        .bind(block(&draft.note, 2000, "the note")?)
        .bind(draft.is_active.unwrap_or(true))
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM customer_names WHERE customer_id = ?1").bind(id).execute(&mut *conn).await?;
    for name in names {
        sqlx::query("INSERT INTO customer_names (customer_id, company_id, name) VALUES (?1, ?2, ?3)").bind(id).bind(company_id).bind(name).execute(&mut *conn).await?;
    }
    Ok(id)
}

impl Store {
    pub async fn customers(&self, company_id: i64) -> StoreResult<Vec<Customer>> {
        self.company(company_id).await?;
        let mut customers: Vec<Customer> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{CUSTOMERS} WHERE c.company_id = ?1 ORDER BY c.name"))).bind(company_id).fetch_all(&self.pool).await?;
        let names: Vec<(i64, String)> = sqlx::query_as("SELECT customer_id, name FROM customer_names WHERE company_id = ?1 ORDER BY name").bind(company_id).fetch_all(&self.pool).await?;
        for customer in &mut customers {
            customer.names = names.iter().filter(|n| n.0 == customer.id).map(|n| n.1.clone()).collect();
        }
        Ok(customers)
    }

    pub async fn customer(&self, company_id: i64, id: i64) -> StoreResult<Customer> {
        match self.customers(company_id).await?.into_iter().find(|c| c.id == id) {
            Some(customer) => Ok(customer),
            None => not_found(format!("customer {id}")),
        }
    }

    pub async fn add_customer(&self, actor: &Actor, company_id: i64, draft: &CustomerDraft) -> StoreResult<Customer> {
        ensure(actor, Action::Propose)?;
        self.company(company_id).await?;
        let id = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let id = write_customer(&mut tx, actor, company_id, None, draft).await?;
            tx.commit().await?;
            id
        };
        self.customer(company_id, id).await
    }

    /// Changes a customer. Issued invoices keep the name and address they were issued with.
    pub async fn update_customer(&self, actor: &Actor, company_id: i64, id: i64, draft: &CustomerDraft) -> StoreResult<Customer> {
        ensure(actor, Action::Propose)?;
        self.customer(company_id, id).await?;
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            write_customer(&mut tx, actor, company_id, Some(id), draft).await?;
            tx.commit().await?;
        }
        self.customer(company_id, id).await
    }

    pub async fn products(&self, company_id: i64) -> StoreResult<Vec<Product>> {
        self.company(company_id).await?;
        Ok(sqlx::query_as("SELECT * FROM products WHERE company_id = ?1 ORDER BY name").bind(company_id).fetch_all(&self.pool).await?)
    }

    /// Adds a product, or changes the one with this id. Invoices keep the price they were written with.
    pub async fn save_product(&self, actor: &Actor, company_id: i64, id: Option<i64>, draft: &ProductDraft) -> StoreResult<Product> {
        ensure(actor, Action::Propose)?;
        self.company(company_id).await?;
        let name = named(&draft.name, "a product")?;
        let description = block(&draft.description, 1000, "the description")?;
        if draft.unit_price_cents.abs() > 1_000_000_000 {
            return invalid("the price is at most $10,000,000");
        }
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        if let Some(account) = draft.account_id {
            account_of_kind(&mut tx, company_id, account, &["income"]).await?;
        }
        if let Some(rate) = draft.tax_rate_id {
            tax_rate_here(&mut tx, company_id, rate).await?;
        }
        let saved: Option<Product> = sqlx::query_as(match id {
            None => "INSERT INTO products (company_id, name, description, unit_price_cents, account_id, tax_rate_id, is_active, tax_category) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?9) RETURNING *",
            Some(_) => "UPDATE products SET name = ?2, description = ?3, unit_price_cents = ?4, account_id = ?5, tax_rate_id = ?6, is_active = ?7, tax_category = ?9 WHERE company_id = ?1 AND id = ?8 RETURNING *",
        })
        .bind(company_id)
        .bind(&name)
        .bind(description)
        .bind(draft.unit_price_cents)
        .bind(draft.account_id)
        .bind(draft.tax_rate_id)
        .bind(draft.is_active.unwrap_or(true))
        .bind(id)
        .bind(draft.tax_category.map(TaxCategory::as_str))
        .fetch_optional(&mut *tx)
        .await
        .map_err(taken("product", &name))?;
        let Some(saved) = saved else { return not_found(format!("product {}", id.unwrap_or_default())) };
        tx.commit().await?;
        Ok(saved)
    }

    pub async fn tax_rates(&self, company_id: i64) -> StoreResult<Vec<TaxRate>> {
        self.company(company_id).await?;
        Ok(sqlx::query_as("SELECT * FROM tax_rates WHERE company_id = ?1 ORDER BY name").bind(company_id).fetch_all(&self.pool).await?)
    }

    /// Adds a tax rate, or renames or retires the one with this id. Its percentage stays, so that drafts and
    /// reports that use it do not change under the owner's hands.
    pub async fn save_tax_rate(&self, actor: &Actor, company_id: i64, id: Option<i64>, draft: &TaxRateDraft) -> StoreResult<TaxRate> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        let tax = Tax { name: tidy(&draft.name), rate_ppm: draft.rate_ppm };
        tax.validate()?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        if let Some(id) = id {
            let before: Option<i64> = sqlx::query_scalar("SELECT rate_ppm FROM tax_rates WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(&mut *tx).await?;
            match before {
                None => return not_found(format!("tax rate {id}")),
                Some(before) if before != tax.rate_ppm => return invalid("the percentage of a tax rate does not change; add a new rate and stop using this one"),
                Some(_) => {}
            }
        }
        let saved: TaxRate = sqlx::query_as(match id {
            None => "INSERT INTO tax_rates (company_id, name, rate_ppm, is_active) VALUES (?1, ?2, ?3, ?4) RETURNING *",
            Some(_) => "UPDATE tax_rates SET name = ?2, is_active = ?4 WHERE company_id = ?1 AND id = ?5 RETURNING *",
        })
        .bind(company_id)
        .bind(&tax.name)
        .bind(tax.rate_ppm)
        .bind(draft.is_active.unwrap_or(true))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(taken("tax rate", &tax.name))?;
        tx.commit().await?;
        Ok(saved)
    }

    pub async fn invoice_setup(&self, company_id: i64) -> StoreResult<InvoiceSetup> {
        let accounts = self.accounts(company_id).await?;
        let mut conn = self.pool.acquire().await?;
        let (settings, saved) = settings(&mut conn, company_id).await?;
        let (_, next_number) = next_number(&mut conn, company_id, &settings).await?;
        let numbered: Option<i64> = sqlx::query_scalar("SELECT 1 FROM invoices WHERE company_id = ?1 AND seq IS NOT NULL LIMIT 1").bind(company_id).fetch_optional(&mut *conn).await?;
        let accounts = Uses::ALL
            .iter()
            .map(|uses| {
                let need = uses.need();
                InvoiceAccount {
                    key: uses.key(),
                    label: if *uses == Uses::Tax { "Sales tax" } else { need.label },
                    help: if *uses == Uses::Tax { "Sales tax you collected and still have to pay to the state." } else { need.help },
                    types: need.kinds.iter().map(|k| k.as_str()).collect(),
                    account_id: uses.chosen(&settings).or_else(|| existing(&accounts, need, &[]).map(|a| a.id)),
                    new_name: need.new_name,
                }
            })
            .collect();
        Ok(InvoiceSetup { settings, saved, accounts, next_number, numbered: numbered.is_some() })
    }

    /// Issued invoices do not change with the settings.
    pub async fn set_invoice_settings(&self, actor: &Actor, company_id: i64, given: &InvoiceSettings) -> StoreResult<InvoiceSetup> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        let mut new = given.clone();
        new.name = named(&given.name, "your company")?;
        new.address = block(&given.address, 500, "the address")?;
        new.contact = block(&given.contact, 300, "the contact details")?;
        new.tax_id = block(&given.tax_id, 60, "the tax number")?;
        new.payment_instructions = block(&given.payment_instructions, 1000, "how to pay")?;
        new.footer = block(&given.footer, 500, "the text at the bottom")?;
        new.prefix = given.prefix.trim().to_string();
        let hex = new.color.strip_prefix('#').unwrap_or_default();
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return invalid("the color should look like #1f6b4f");
        }
        if !(0..=365).contains(&new.terms_days) {
            return invalid("the days to pay are between 0 and 365");
        }
        if new.prefix.len() > 12 || !new.prefix.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '/') || new.prefix.ends_with(|c: char| c.is_ascii_digit()) {
            return invalid("what goes before the number is at most 12 letters, digits, dashes or slashes, and does not end in a digit");
        }
        if !(1..=999_999_999).contains(&new.first_number) {
            return invalid("the first number is between 1 and 999999999");
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let (before, _) = settings(&mut tx, company_id).await?;
            let numbered: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM invoices WHERE company_id = ?1 AND seq IS NOT NULL").bind(company_id).fetch_one(&mut *tx).await?;
            if numbered > 0 && new.first_number != before.first_number {
                return invalid("invoices have been numbered already, so the first number stays as it is");
            }
            if let Some(logo) = new.logo_id {
                let found: Option<i64> = sqlx::query_scalar("SELECT id FROM invoice_logos WHERE id = ?1 AND company_id = ?2").bind(logo).bind(company_id).fetch_optional(&mut *tx).await?;
                if found.is_none() {
                    return not_found(format!("logo {logo}"));
                }
            }
            for uses in Uses::ALL {
                if let Some(id) = uses.chosen(&new) {
                    let kinds: Vec<&str> = uses.need().kinds.iter().map(|k| k.as_str()).collect();
                    account_of_kind(&mut tx, company_id, id, &kinds).await?;
                }
            }
            write_settings(&mut tx, company_id, &new).await?;
            tx.commit().await?;
        }
        self.invoice_setup(company_id).await
    }

    /// Keeps a picture for the top of invoices and returns its id. It is used once the settings name it.
    pub async fn add_invoice_logo(&self, actor: &Actor, company_id: i64, bytes: &[u8]) -> StoreResult<i64> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        let media_type = match bytes {
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [0xff, 0xd8, 0xff, ..] => "image/jpeg",
            _ => return invalid("the logo should be a PNG or JPEG picture"),
        };
        if bytes.len() > MAX_LOGO_BYTES {
            return invalid("the logo is larger than 1 MB; save a smaller copy of it and use that");
        }
        let sha256 = hex::encode(Sha256::digest(bytes));
        let _guard = self.write.lock().await;
        sqlx::query("INSERT INTO invoice_logos (company_id, media_type, bytes, sha256) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING")
            .bind(company_id)
            .bind(media_type)
            .bind(bytes)
            .bind(&sha256)
            .execute(&self.pool)
            .await?;
        Ok(sqlx::query_scalar("SELECT id FROM invoice_logos WHERE company_id = ?1 AND sha256 = ?2").bind(company_id).bind(sha256).fetch_one(&self.pool).await?)
    }

    /// A logo's media type and bytes.
    pub async fn invoice_logo(&self, company_id: i64, id: i64) -> StoreResult<(String, Vec<u8>)> {
        match sqlx::query_as("SELECT media_type, bytes FROM invoice_logos WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(&self.pool).await? {
            Some(logo) => Ok(logo),
            None => not_found(format!("logo {id}")),
        }
    }
}
