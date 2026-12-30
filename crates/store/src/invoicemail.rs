//! Invoices sent by email: the mailbox they are sent from, and what was sent. The sending itself is the server's part.

use skutrix_books_core::invoices::{letter, pay_line, Letter};
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::Actor;
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};

use crate::customers::invalid;
use crate::invoices::invoice_row;
use crate::platforms::parse_day;
use crate::{now, Store, StoreError, StoreResult};

/// That the owner turned sending on, and from which mailbox.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct MailSending {
    pub mailbox_id: i64,
    pub address: String,
    pub host: String,
    pub port: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct InvoiceEmail {
    pub sender: String,
    pub recipients: String,
    pub subject: String,
    pub body: String,
    pub sent_by: String,
    pub sent_at: String,
}

/// An email about an invoice, before the owner looks at it.
#[derive(Debug, Clone, Serialize)]
pub struct InvoiceLetter {
    /// The customer's address, or empty.
    pub to: String,
    #[serde(flatten)]
    pub letter: Letter,
    /// The part of it that offers to pay online, when the invoice has a payment link.
    pub pay_line: Option<String>,
}

pub(crate) async fn emails_of(conn: &mut SqliteConnection, invoice_id: i64) -> StoreResult<Vec<InvoiceEmail>> {
    Ok(sqlx::query_as(
        "SELECT m.sender, m.recipients, m.subject, m.body, t.label AS sent_by, m.sent_at FROM invoice_emails m JOIN api_tokens t ON t.id = m.sent_by WHERE m.invoice_id = ?1 ORDER BY m.id DESC",
    )
    .bind(invoice_id)
    .fetch_all(conn)
    .await?)
}

impl Store {
    pub async fn mail_sending(&self, company_id: i64) -> StoreResult<Option<MailSending>> {
        self.company(company_id).await?;
        Ok(sqlx::query_as("SELECT s.mailbox_id, m.address, s.host, s.port FROM mail_sending s JOIN mailboxes m ON m.id = s.mailbox_id WHERE s.company_id = ?1").bind(company_id).fetch_optional(&self.pool).await?)
    }

    pub async fn set_mail_sending(&self, actor: &Actor, company_id: i64, mailbox_id: i64, host: &str, port: u16) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        self.mailbox(company_id, mailbox_id).await?;
        if host.is_empty() || port == 0 {
            return invalid("the name and port of the server for outgoing mail are required");
        }
        let _guard = self.write.lock().await;
        sqlx::query(
            "INSERT INTO mail_sending (company_id, mailbox_id, host, port, turned_on_by, turned_on_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (company_id) DO UPDATE SET mailbox_id = excluded.mailbox_id, host = excluded.host, port = excluded.port, turned_on_by = excluded.turned_on_by, turned_on_at = excluded.turned_on_at",
        )
        .bind(company_id)
        .bind(mailbox_id)
        .bind(host)
        .bind(port as i64)
        .bind(actor.token_id)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn stop_mail_sending(&self, actor: &Actor, company_id: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        sqlx::query("DELETE FROM mail_sending WHERE company_id = ?1").bind(company_id).execute(&self.pool).await?;
        Ok(())
    }

    /// A first version of the email for an issued invoice: the invoice itself, or a reminder once it is late.
    pub async fn invoice_letter(&self, company_id: i64, id: i64, today: NaiveDate) -> StoreResult<InvoiceLetter> {
        let customer = {
            let mut conn = self.pool.acquire().await?;
            let invoice = invoice_row(&mut conn, company_id, id).await?;
            if !invoice.open() {
                return Err(StoreError::Conflict(if invoice.issued_at.is_some() { "this invoice is void, so it is not sent" } else { "issue the invoice before you send it" }.into()));
            }
            invoice.customer_id
        };
        let page = self.invoice(company_id, id, today).await?;
        let company = self.paper(company_id, crate::PaperOf::Invoice(id)).await?.letterhead.name;
        let pay = page.pay_link.as_ref().map(|l| (l.service.as_str(), l.url.as_str()));
        let letter = letter(
            page.invoice.number.as_deref().unwrap_or_default(),
            &company,
            (page.invoice.owed_cents > 0).then(|| crate::dollars(page.invoice.owed_cents)).as_deref(),
            parse_day(&page.invoice.due_date)?,
            today,
            !page.emails.is_empty(),
            pay,
        );
        Ok(InvoiceLetter { to: self.customer(company_id, customer).await?.email, letter, pay_line: pay.map(pay_line) })
    }

    /// Notes an email the mail server has taken.
    pub async fn invoice_sent(&self, actor: &Actor, company_id: i64, id: i64, sender: &str, recipients: &str, letter: &Letter) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        invoice_row(&mut tx, company_id, id).await?;
        sqlx::query("INSERT INTO invoice_emails (invoice_id, sender, recipients, subject, body, sent_by, sent_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")
            .bind(id)
            .bind(sender)
            .bind(recipients)
            .bind(&letter.subject)
            .bind(&letter.body)
            .bind(actor.token_id)
            .bind(now())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
