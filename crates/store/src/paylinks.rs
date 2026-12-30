//! Links with which a customer pays an invoice through a payment service: which account takes the money, the links
//! that were made, and which of them should no longer take any. The service itself is the server's to talk to.

use skutrix_books_core::platforms::platform;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, Feed};
use rand::RngExt;
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};

use crate::customers::invalid;
use crate::invoices::invoice_row;
use crate::{now, Store, StoreError, StoreResult};

/// That the owner turned payment links on, and for which account.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct PayConnection {
    pub bank_account_id: i64,
    pub bank_account: String,
    /// The name the credentials are kept under in the secret store. Not the credentials.
    #[serde(skip)]
    pub secret_ref: String,
    pub credential_hint: String,
    pub connected_at: String,
}

/// The link an invoice can be paid with now.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct PayLink {
    /// The payment service, as customers know it: "Stripe".
    #[sqlx(skip)]
    pub service: String,
    pub url: String,
    pub amount_cents: i64,
    #[serde(skip)]
    feed: Option<String>,
    pub created_at: String,
}

/// What a link is asked for: the least the payment service needs.
#[derive(Debug, Clone)]
pub struct PayOrder {
    /// What the customer reads, and what the payment is recognized by when it arrives.
    pub description: String,
    pub number: String,
    pub amount_cents: i64,
}

/// What a payment service gave for an order.
#[derive(Debug, Clone)]
pub struct MadePayLink {
    /// The service's name for the link.
    pub external_id: String,
    pub url: String,
}

/// A link that still takes money.
#[derive(Debug, Clone, FromRow)]
pub struct OpenPayLink {
    pub id: i64,
    pub external_id: String,
    pub number: String,
}

pub(crate) async fn pay_link(conn: &mut SqliteConnection, invoice_id: i64) -> StoreResult<Option<PayLink>> {
    let link: Option<PayLink> = sqlx::query_as("SELECT l.url, l.amount_cents, b.feed, l.created_at FROM pay_links l JOIN bank_accounts b ON b.id = l.bank_account_id WHERE l.invoice_id = ?1 AND l.closed_at IS NULL")
        .bind(invoice_id)
        .fetch_optional(conn)
        .await?;
    Ok(link.map(|link| {
        let service = link.feed.as_deref().and_then(Feed::parse).and_then(platform).map_or_else(|| "a card".into(), |p| p.name.to_string());
        PayLink { service, ..link }
    }))
}

impl Store {
    pub async fn pay_connection(&self, company_id: i64) -> StoreResult<Option<PayConnection>> {
        self.company(company_id).await?;
        Ok(sqlx::query_as(
            "SELECT p.bank_account_id, b.name AS bank_account, p.secret_ref, p.credential_hint, p.connected_at FROM pay_connections p JOIN bank_accounts b ON b.id = p.bank_account_id WHERE p.company_id = ?1",
        )
        .bind(company_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Records that payment links were turned on. New credentials take the place of the earlier ones in the secret store.
    pub async fn save_pay_connection(&self, actor: &Actor, company_id: i64, bank_account_id: i64, hint: &str) -> StoreResult<PayConnection> {
        ensure(actor, Action::Administer)?;
        if self.feed_of(company_id, bank_account_id).await? == Feed::Bank {
            return invalid("choose the account of a payment service, not a bank account");
        }
        let fresh: [u8; 16] = rand::rng().random();
        {
            let _guard = self.write.lock().await;
            sqlx::query(
                "INSERT INTO pay_connections (company_id, bank_account_id, secret_ref, credential_hint, connected_by, connected_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (company_id) DO UPDATE SET bank_account_id = excluded.bank_account_id, credential_hint = excluded.credential_hint,
                     connected_by = excluded.connected_by, connected_at = excluded.connected_at",
            )
            .bind(company_id)
            .bind(bank_account_id)
            .bind(format!("pay-{}", hex::encode(fresh)))
            .bind(hint)
            .bind(actor.token_id)
            .bind(now())
            .execute(&self.pool)
            .await?;
        }
        Ok(self.pay_connection(company_id).await?.expect("the connection was just saved"))
    }

    pub async fn remove_pay_connection(&self, actor: &Actor, company_id: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        sqlx::query("DELETE FROM pay_connections WHERE company_id = ?1").bind(company_id).execute(&self.pool).await?;
        Ok(())
    }

    /// What to ask the payment service for, for what is still owed on an invoice.
    pub async fn pay_order(&self, actor: &Actor, company_id: i64, invoice_id: i64) -> StoreResult<PayOrder> {
        ensure(actor, Action::Administer)?;
        let mut conn = self.pool.acquire().await?;
        let invoice = invoice_row(&mut conn, company_id, invoice_id).await?;
        if !invoice.open() || invoice.owed_cents() <= 0 {
            return Err(StoreError::Conflict("a payment link is for an issued invoice that is still owed".into()));
        }
        if pay_link(&mut conn, invoice_id).await?.is_some() {
            return Err(StoreError::Conflict(format!("{} has a payment link already", invoice.called())));
        }
        let company = self.company_name(company_id).await?;
        Ok(PayOrder { description: format!("Invoice {} from {company}", invoice.called()), number: invoice.called().to_string(), amount_cents: invoice.owed_cents() })
    }

    /// Keeps a link the payment service made. Refused when the invoice changed in the meantime; the link then has to be closed.
    pub async fn save_pay_link(&self, actor: &Actor, company_id: i64, invoice_id: i64, bank_account_id: i64, made: &MadePayLink, amount_cents: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        if !made.url.starts_with("https://") {
            return invalid("the payment service gave a link that is not secure, so it was not kept");
        }
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        let invoice = invoice_row(&mut tx, company_id, invoice_id).await?;
        if !invoice.open() || invoice.owed_cents() != amount_cents || pay_link(&mut tx, invoice_id).await?.is_some() {
            return Err(StoreError::Conflict("the invoice changed while its payment link was made; try again".into()));
        }
        sqlx::query(
            "INSERT INTO pay_links (invoice_id, bank_account_id, external_id, url, amount_cents, on_pdf, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NOT EXISTS (SELECT 1 FROM invoice_files WHERE invoice_id = ?1), ?6, ?7)",
        )
        .bind(invoice_id)
        .bind(bank_account_id)
        .bind(&made.external_id)
        .bind(&made.url)
        .bind(amount_cents)
        .bind(actor.token_id)
        .bind(now())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Open links of a company. With `outdated`, only those whose invoice no longer owes what they ask for.
    pub async fn open_pay_links(&self, company_id: i64, outdated: bool) -> StoreResult<Vec<OpenPayLink>> {
        Ok(sqlx::query_as(
            "SELECT l.id, l.external_id, i.number FROM pay_links l JOIN invoices i ON i.id = l.invoice_id JOIN invoice_balances q ON q.invoice_id = i.id
             WHERE i.company_id = ?1 AND l.closed_at IS NULL AND (?2 = 0 OR i.voided_at IS NOT NULL OR q.owed_cents <> l.amount_cents) ORDER BY l.id",
        )
        .bind(company_id)
        .bind(outdated)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Notes that the payment service takes no more money for a link.
    pub async fn pay_link_closed(&self, id: i64) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE pay_links SET closed_at = ?2 WHERE id = ?1 AND closed_at IS NULL").bind(id).bind(now()).execute(&self.pool).await?;
        Ok(())
    }
}
