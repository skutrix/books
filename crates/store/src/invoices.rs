//! Invoices from draft to issued, void and credited, with the entries each step posts.
//!
//! Issuing gives an invoice its number and keeps everything on it as it is then. In books on the accrual basis it is
//! booked at that moment. In books on the cash basis nothing is booked until money comes in, so what customers still
//! owe is known from the invoices alone.

use std::collections::HashMap;

use skutrix_books_core::invoices::{combine, credit_totals, reallocate, state_of, sum, totals, InvoiceState, InvoicedLine, Part, PricedLine, Reallocation, Tax, TaxTotal};
use skutrix_books_core::ledger::{EntryDraft, LineDraft};
use skutrix_books_core::money::format_cents;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::salestax::{LineTax, TaxCategory};
use skutrix_books_core::{Actor, Role, TaxBasis};
use chrono::{Days, NaiveDate};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection};

use crate::customers::{account_for, account_of_kind, block, invalid, next_number, settings, Uses};
use crate::journal::{post_entry, post_entry_reversing};
use crate::platforms::{locked_through, parse_day};
use crate::register::{months, MonthCount, RegisterFilter};
use crate::salestax::Automatic;
use crate::{not_found, now, InvoiceDeposit, InvoiceEmail, InvoicePayment, InvoiceSettings, PayLink, Store, StoreError, StoreResult};

#[derive(Debug, Clone, Deserialize)]
pub struct InvoiceLineDraft {
    pub product_id: Option<i64>,
    #[serde(default)]
    pub description: String,
    /// Thousandths: 1500 is one and a half.
    pub quantity: i64,
    /// Left out with a product, the line takes its description, price, account and tax from the product.
    pub unit_price_cents: Option<i64>,
    /// The income account. Left out, it is the one in the invoice settings.
    pub account_id: Option<i64>,
    pub tax_rate_id: Option<i64>,
    /// Whether the app settles the tax. Left out, it does so unless `tax_rate_id` names a rate.
    pub tax_auto: Option<bool>,
    /// What is sold, when it is not what the product says.
    pub tax_category: Option<TaxCategory>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InvoiceDraft {
    pub customer_id: i64,
    pub issue_date: NaiveDate,
    /// Left out, it follows from the days the customer has to pay.
    pub due_date: Option<NaiveDate>,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub note: String,
    pub lines: Vec<InvoiceLineDraft>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct InvoiceLine {
    pub id: i64,
    pub product_id: Option<i64>,
    pub description: String,
    pub quantity: i64,
    pub unit_price_cents: i64,
    pub amount_cents: i64,
    pub account_id: Option<i64>,
    pub tax_rate_id: Option<i64>,
    pub tax_name: Option<String>,
    pub tax_ppm: Option<i64>,
    pub tax_category: Option<String>,
    /// Whether the app settled the tax, and not a person.
    pub tax_auto: bool,
    /// Where the rate that was looked up applies.
    pub tax_place: Option<String>,
    /// Why the tax is not settled yet. Until it is, the invoice is not issued.
    pub tax_open: Option<String>,
    /// Taken off by credit notes that count, before tax.
    pub credited_cents: i64,
}

impl InvoiceLine {
    fn tax(&self) -> Option<Tax> {
        Some(Tax { name: self.tax_name.clone()?, rate_ppm: self.tax_ppm? })
    }
}

/// An invoice as lists show it.
#[derive(Debug, Clone, Serialize)]
pub struct Invoice {
    pub id: i64,
    /// None while it is a draft.
    pub number: Option<String>,
    pub customer_id: i64,
    pub customer: String,
    pub issue_date: String,
    pub due_date: String,
    pub reference: String,
    pub total_cents: i64,
    pub paid_cents: i64,
    pub credited_cents: i64,
    /// Zero for a draft and for a void invoice.
    pub owed_cents: i64,
    pub state: InvoiceState,
    /// Days since it was due, while something is owed on it.
    pub days_late: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BillTo {
    pub name: String,
    pub address: String,
    pub tax_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Letterhead {
    pub name: String,
    pub address: String,
    pub contact: String,
    pub tax_id: String,
    pub color: String,
    pub payment_instructions: String,
    pub footer: String,
}

impl From<InvoiceSettings> for Letterhead {
    fn from(s: InvoiceSettings) -> Self {
        Letterhead { name: s.name, address: s.address, contact: s.contact, tax_id: s.tax_id, color: s.color, payment_instructions: s.payment_instructions, footer: s.footer }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CreditNote {
    pub id: i64,
    pub number: String,
    pub issue_date: String,
    pub reason: String,
    pub total_cents: i64,
    /// Of that, what had been paid already and became the customer's credit.
    pub excess_cents: i64,
    pub entry_id: Option<i64>,
    pub voided_at: Option<String>,
    pub void_reason: Option<String>,
}

/// One invoice with everything that happened to it.
#[derive(Debug, Clone, Serialize)]
pub struct InvoicePage {
    #[serde(flatten)]
    pub invoice: Invoice,
    pub note: String,
    pub net_cents: i64,
    pub tax_cents: i64,
    pub taxes: Vec<TaxTotal>,
    pub lines: Vec<InvoiceLine>,
    /// How it was booked when it was issued.
    pub basis: Option<String>,
    pub entry_id: Option<i64>,
    pub created_by: String,
    pub created_at: String,
    pub issued_by: Option<String>,
    pub issued_at: Option<String>,
    pub voided_by: Option<String>,
    pub voided_at: Option<String>,
    pub void_reason: Option<String>,
    pub payments: Vec<InvoicePayment>,
    pub credit_notes: Vec<CreditNote>,
    /// What the customer paid beyond their invoices, which can go towards this one.
    pub customer_credit_cents: i64,
    /// The link it can be paid with, when one was made and it is still owed.
    pub pay_link: Option<PayLink>,
    /// Every time it was sent by email, newest first.
    pub emails: Vec<InvoiceEmail>,
    /// Deposits at the bank that are not in the books yet and may be for this invoice.
    pub deposits: Vec<InvoiceDeposit>,
}

/// What a credit note takes off one line, before tax.
#[derive(Debug, Clone, Deserialize)]
pub struct CreditLine {
    pub invoice_line_id: i64,
    pub amount_cents: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreditNoteDraft {
    pub issue_date: NaiveDate,
    pub reason: String,
    pub lines: Vec<CreditLine>,
}

/// A line as it is printed. A credit note's lines have no quantity and price.
#[derive(Debug, Clone, Serialize)]
pub struct PaperLine {
    pub description: String,
    pub quantity: Option<i64>,
    pub unit_price_cents: Option<i64>,
    pub amount_cents: i64,
}

/// A part of the invoices, for a list that reads them as it is scrolled.
#[derive(Debug, Clone, Serialize)]
pub struct InvoiceList {
    /// How many there are in all, and how many the view and the filter kept.
    pub all_invoices: i64,
    pub shown_invoices: i64,
    /// The months of the ones kept, by the invoice's date, newest first.
    pub months: Vec<MonthCount>,
    pub invoices: Vec<Invoice>,
}

/// Everything that is on the page of an invoice or a credit note.
#[derive(Debug, Clone, Serialize)]
pub struct Paper {
    /// None for a draft.
    pub number: Option<String>,
    /// For a credit note, the number of its invoice and the reason.
    pub credits: Option<(String, String)>,
    pub issue_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub reference: String,
    pub letterhead: Letterhead,
    #[serde(skip)]
    pub logo: Option<(String, Vec<u8>)>,
    pub bill_to: BillTo,
    pub lines: Vec<PaperLine>,
    pub net_cents: i64,
    pub taxes: Vec<TaxTotal>,
    pub total_cents: i64,
    pub note: String,
    pub pay_online: Option<PayOnline>,
}

/// Where the customer can pay an invoice online.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PayOnline {
    /// The payment service, as customers know it: "Stripe".
    pub service: String,
    pub url: String,
}

/// Which PDF is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaperOf {
    Invoice(i64),
    CreditNote(i64),
}

#[derive(Debug, Clone, FromRow)]
pub(crate) struct InvoiceRow {
    pub id: i64,
    pub customer_id: i64,
    pub customer: String,
    pub issue_date: String,
    pub due_date: String,
    pub reference: String,
    pub note: String,
    pub created_by: i64,
    pub created_by_label: String,
    pub created_at: String,
    pub net_cents: i64,
    pub tax_cents: i64,
    pub total_cents: i64,
    pub taxes: String,
    pub number: Option<String>,
    pub basis: Option<String>,
    pub bill_to: Option<String>,
    pub letterhead: Option<String>,
    pub logo_id: Option<i64>,
    pub parts: Option<String>,
    pub receivable_account_id: Option<i64>,
    pub tax_account_id: Option<i64>,
    pub entry_id: Option<i64>,
    pub issued_by_label: Option<String>,
    pub issued_at: Option<String>,
    pub voided_by_label: Option<String>,
    pub voided_at: Option<String>,
    pub void_reason: Option<String>,
    pub paid_cents: i64,
    pub credited_cents: i64,
}

const INVOICES: &str = "SELECT i.*, c.name AS customer, m.label AS created_by_label, s.label AS issued_by_label, v.label AS voided_by_label,
        COALESCE(b.paid_cents, 0) AS paid_cents, COALESCE(b.credited_cents, 0) AS credited_cents
     FROM invoices i JOIN customers c ON c.id = i.customer_id JOIN api_tokens m ON m.id = i.created_by
     LEFT JOIN api_tokens s ON s.id = i.issued_by LEFT JOIN api_tokens v ON v.id = i.voided_by LEFT JOIN invoice_balances b ON b.invoice_id = i.id";

const LINES: &str = "SELECT l.*, COALESCE((SELECT SUM(x.amount_cents) FROM credit_note_lines x JOIN credit_notes n ON n.id = x.credit_note_id
        WHERE x.invoice_line_id = l.id AND n.voided_at IS NULL), 0) AS credited_cents
     FROM invoice_lines l WHERE l.invoice_id = ?1 ORDER BY l.line_no";

impl InvoiceRow {
    pub fn open(&self) -> bool {
        self.issued_at.is_some() && self.voided_at.is_none()
    }

    pub fn owed_cents(&self) -> i64 {
        if self.open() {
            self.total_cents - self.paid_cents - self.credited_cents
        } else {
            0
        }
    }

    pub fn accrual(&self) -> bool {
        self.basis.as_deref() == Some(TaxBasis::Accrual.as_str())
    }

    /// Its number, or what it is called while it has none.
    pub fn called(&self) -> &str {
        self.number.as_deref().unwrap_or("this draft")
    }

    pub fn listed(&self, today: NaiveDate) -> StoreResult<Invoice> {
        let owed_cents = self.owed_cents();
        Ok(Invoice {
            id: self.id,
            number: self.number.clone(),
            customer_id: self.customer_id,
            customer: self.customer.clone(),
            issue_date: self.issue_date.clone(),
            due_date: self.due_date.clone(),
            reference: self.reference.clone(),
            total_cents: self.total_cents,
            paid_cents: self.paid_cents,
            credited_cents: self.credited_cents,
            owed_cents,
            state: state_of(self.issued_at.is_some(), self.voided_at.is_some(), self.total_cents, self.paid_cents, self.credited_cents),
            days_late: if owed_cents > 0 { (today - parse_day(&self.due_date)?).num_days().max(0) } else { 0 },
        })
    }
}

pub(crate) fn stored<T: DeserializeOwned>(json: &str) -> StoreResult<T> {
    serde_json::from_str(json).or_else(|e| invalid(format!("a stored invoice could not be read: {e}")))
}

pub(crate) fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("invoice data serializes")
}

/// The invoices of a company that `narrow` leaves, whose values start at `?2`.
pub(crate) async fn invoice_rows(conn: &mut SqliteConnection, company_id: i64, narrow: &str, value: Option<i64>) -> StoreResult<Vec<InvoiceRow>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("{INVOICES} WHERE i.company_id = ?1 AND {narrow} ORDER BY i.issue_date DESC, i.id DESC")))
        .bind(company_id)
        .bind(value)
        .fetch_all(conn)
        .await?)
}

pub(crate) async fn invoice_row(conn: &mut SqliteConnection, company_id: i64, id: i64) -> StoreResult<InvoiceRow> {
    match invoice_rows(conn, company_id, "i.id = ?2", Some(id)).await?.pop() {
        Some(row) => Ok(row),
        None => not_found(format!("invoice {id}")),
    }
}

async fn lines_of(conn: &mut SqliteConnection, invoice_id: i64) -> StoreResult<Vec<InvoiceLine>> {
    Ok(sqlx::query_as(LINES).bind(invoice_id).fetch_all(conn).await?)
}

/// What an issued invoice still comes to for each account after its credit notes, and what payments booked for each.
/// The second is empty in books on the accrual basis, where payments are not divided.
pub(crate) async fn standing(conn: &mut SqliteConnection, invoice: &InvoiceRow) -> StoreResult<(Vec<Part>, Vec<Part>)> {
    let mut left: Vec<Part> = stored(invoice.parts.as_deref().unwrap_or("[]"))?;
    let mut booked: Vec<Part> = Vec::new();
    let notes: Vec<(String, String)> = sqlx::query_as("SELECT parts, change FROM credit_notes WHERE invoice_id = ?1 AND voided_at IS NULL").bind(invoice.id).fetch_all(&mut *conn).await?;
    for (parts, change) in notes {
        left = combine(&left, &stored::<Vec<Part>>(&parts)?, -1);
        booked = combine(&booked, &stored::<Vec<Part>>(&change)?, 1);
    }
    let paid: Vec<String> =
        sqlx::query_scalar("SELECT a.parts FROM payment_applications a JOIN counted_payments p ON p.id = a.payment_id WHERE a.invoice_id = ?1").bind(invoice.id).fetch_all(conn).await?;
    for parts in paid {
        booked = combine(&booked, &stored::<Vec<Part>>(&parts)?, 1);
    }
    Ok((left, booked))
}

/// Checks after something was undone that what is left still holds together: nothing is booked twice or below zero,
/// and no customer's credit was used that is not there any more.
pub(crate) async fn ensure_sound(conn: &mut SqliteConnection, company_id: i64, invoice_ids: &[i64], customer_id: i64) -> StoreResult<()> {
    let credit: i64 = sqlx::query_scalar("SELECT credit_cents FROM customer_credits WHERE customer_id = ?1").bind(customer_id).fetch_one(&mut *conn).await?;
    if credit < 0 {
        return Err(StoreError::Conflict(format!("${} of this has been used on another invoice or paid back since; undo that first", format_cents(-credit))));
    }
    for id in invoice_ids {
        let invoice = invoice_row(conn, company_id, *id).await?;
        let (left, booked) = standing(conn, &invoice).await?;
        let fits = booked.iter().all(|p| p.cents >= 0) && combine(&left, &booked, -1).iter().all(|p| p.cents >= 0);
        if invoice.paid_cents < 0 || invoice.owed_cents() < 0 || (!invoice.accrual() && !fits) {
            return Err(StoreError::Conflict(format!("{} was paid or credited again since; undo that first, starting with the newest", invoice.called())));
        }
    }
    Ok(())
}

/// Turns amounts for accounts into entry lines, one for each account, and leaves out what comes to nothing.
pub(crate) fn entry_lines(debits: &[Part]) -> Vec<LineDraft> {
    combine(&[], debits, 1).into_iter().filter(|p| p.cents != 0).map(|p| LineDraft { account_id: p.account_id, amount_cents: p.cents, memo: String::new() }).collect()
}

pub(crate) async fn name_payee(conn: &mut SqliteConnection, entry_id: i64, customer: &str, actor_id: i64) -> StoreResult<()> {
    sqlx::query("INSERT INTO entry_payees (entry_id, payee, set_by, set_at) VALUES (?1, ?2, ?3, ?4)").bind(entry_id).bind(customer).bind(actor_id).bind(now()).execute(conn).await?;
    Ok(())
}

/// Cancels an entry on its own day, or today when that day is locked.
pub(crate) async fn cancel_entry(conn: &mut SqliteConnection, actor: &Actor, company_id: i64, entry_id: i64, today: NaiveDate, why: &str) -> StoreResult<i64> {
    let (seq, day, memo): (i64, String, String) = sqlx::query_as("SELECT seq, entry_date, memo FROM journal_entries WHERE id = ?1").bind(entry_id).fetch_one(&mut *conn).await?;
    let lines: Vec<(i64, i64, String)> = sqlx::query_as("SELECT account_id, amount_cents, memo FROM journal_lines WHERE entry_id = ?1 ORDER BY line_no").bind(entry_id).fetch_all(&mut *conn).await?;
    let locked = locked_through(conn, company_id).await?.is_some_and(|lock| day <= lock);
    let draft = EntryDraft {
        entry_date: if locked { today } else { parse_day(&day)? },
        memo: format!("Reversal of entry #{seq} ({day}), {why}: {memo}"),
        lines: lines.into_iter().map(|(account_id, cents, memo)| LineDraft { account_id, amount_cents: -cents, memo }).collect(),
    };
    post_entry_reversing(conn, company_id, &draft, None, None, Some(entry_id), actor.token_id).await
}

/// An entry that invoices rest on is undone there, not in the journal, or the two would no longer agree.
pub(crate) async fn ensure_not_of_invoice(conn: &mut SqliteConnection, entry_id: i64) -> StoreResult<()> {
    match held_by_invoice(conn, entry_id).await? {
        Some(why) => Err(StoreError::Conflict(why)),
        None => Ok(()),
    }
}

/// Why an entry cannot be corrected or reversed by itself, when an invoice rests on it.
pub(crate) async fn held_by_invoice(conn: &mut SqliteConnection, entry_id: i64) -> StoreResult<Option<String>> {
    let found: Option<(String, String)> = sqlx::query_as(
        "SELECT 'invoice', number FROM invoices WHERE entry_id = ?1 AND voided_at IS NULL
         UNION ALL SELECT 'note', number FROM credit_notes WHERE entry_id = ?1 AND voided_at IS NULL
         UNION ALL SELECT 'payment', c.name FROM counted_payments p JOIN customers c ON c.id = p.customer_id WHERE p.entry_id = ?1",
    )
    .bind(entry_id)
    .fetch_optional(conn)
    .await?;
    Ok(found.map(|(kind, name)| match kind.as_str() {
        "invoice" => format!("This entry books invoice {name}. Void the invoice or give a credit note on its page, and the books follow."),
        "note" => format!("This entry books credit note {name}. Void the credit note on its invoice's page, and the books follow."),
        _ => format!("This entry books a payment from or to {name}. Change or take off the payment on the invoice or the customer's page, and the books follow."),
    }))
}

fn paper_line(line: &InvoiceLine) -> PaperLine {
    PaperLine { description: line.description.clone(), quantity: Some(line.quantity), unit_price_cents: Some(line.unit_price_cents), amount_cents: line.amount_cents }
}

async fn logo_of(conn: &mut SqliteConnection, id: Option<i64>) -> StoreResult<Option<(String, Vec<u8>)>> {
    Ok(sqlx::query_as("SELECT media_type, bytes FROM invoice_logos WHERE id = ?1").bind(id).fetch_optional(conn).await?)
}

async fn bill_to(conn: &mut SqliteConnection, customer_id: i64) -> StoreResult<BillTo> {
    Ok(sqlx::query_as("SELECT name, address, tax_id FROM customers WHERE id = ?1").bind(customer_id).fetch_one(conn).await?)
}

fn priced(lines: &[InvoiceLine], sales: i64) -> Vec<PricedLine> {
    lines.iter().map(|l| PricedLine { quantity: l.quantity, unit_price_cents: l.unit_price_cents, account_id: l.account_id.unwrap_or(sales), tax: l.tax() }).collect()
}

async fn invoice_page(conn: &mut SqliteConnection, company_id: i64, id: i64, today: NaiveDate) -> StoreResult<InvoicePage> {
    let row = invoice_row(conn, company_id, id).await?;
    let lines = lines_of(conn, id).await?;
    type Note = (i64, String, String, String, i64, i64, Option<i64>, Option<String>, Option<String>);
    let notes: Vec<Note> =
        sqlx::query_as("SELECT id, number, issue_date, reason, total_cents, excess_cents, entry_id, voided_at, void_reason FROM credit_notes WHERE invoice_id = ?1 ORDER BY id")
            .bind(id)
            .fetch_all(&mut *conn)
            .await?;
    let customer_credit_cents: i64 = sqlx::query_scalar("SELECT credit_cents FROM customer_credits WHERE customer_id = ?1").bind(row.customer_id).fetch_one(&mut *conn).await?;
    let payments = crate::payments::payments_where(conn, company_id, "p.id IN (SELECT payment_id FROM payment_applications WHERE invoice_id = ?2)", id).await?;
    let deposits = if row.owed_cents() > 0 { crate::payments::deposits_for(conn, company_id, &row).await? } else { Vec::new() };
    let pay_link = if row.owed_cents() > 0 { crate::paylinks::pay_link(conn, id).await? } else { None };
    let emails = crate::invoicemail::emails_of(conn, id).await?;
    Ok(InvoicePage {
        invoice: row.listed(today)?,
        taxes: stored(&row.taxes)?,
        note: row.note,
        net_cents: row.net_cents,
        tax_cents: row.tax_cents,
        lines,
        basis: row.basis,
        entry_id: row.entry_id,
        created_by: row.created_by_label,
        created_at: row.created_at,
        issued_by: row.issued_by_label,
        issued_at: row.issued_at,
        voided_by: row.voided_by_label,
        voided_at: row.voided_at,
        void_reason: row.void_reason,
        payments,
        credit_notes: notes
            .into_iter()
            .map(|(id, number, issue_date, reason, total_cents, excess_cents, entry_id, voided_at, void_reason)| CreditNote { id, number, issue_date, reason, total_cents, excess_cents, entry_id, voided_at, void_reason })
            .collect(),
        customer_credit_cents,
        pay_link,
        emails,
        deposits,
    })
}

impl Store {
    pub async fn invoices(&self, company_id: i64, customer_id: Option<i64>, today: NaiveDate) -> StoreResult<Vec<Invoice>> {
        self.company(company_id).await?;
        let rows = invoice_rows(&mut *self.pool.acquire().await?, company_id, "(?2 IS NULL OR i.customer_id = ?2)", customer_id).await?;
        rows.iter().map(|r| r.listed(today)).collect()
    }

    /// A part of a company's invoices, newest first, with the count and months of all that fit. `view` is `all`, `draft`,
    /// `open` for what is still owed, `late` or `paid`.
    pub async fn invoice_list(&self, company_id: i64, view: &str, filter: &RegisterFilter, limit: i64, today: NaiveDate) -> StoreResult<InvoiceList> {
        let fits: fn(&Invoice) -> bool = match view {
            "all" => |_| true,
            "draft" => |i| i.state == InvoiceState::Draft,
            "open" => |i| i.owed_cents > 0,
            "late" => |i| i.days_late > 0,
            "paid" => |i| i.state == InvoiceState::Paid,
            _ => return invalid(format!("unknown view {view:?}; use all, draft, open, late or paid")),
        };
        let narrow = filter.narrow()?;
        let mut invoices = self.invoices(company_id, None, today).await?;
        let all_invoices = invoices.len() as i64;
        invoices.retain(|i| {
            let text = [i.number.as_deref().unwrap_or("draft"), &i.customer, &i.reference, &crate::dollars(i.total_cents)].join(" ");
            fits(i) && narrow.keeps(&i.issue_date, &[i.total_cents], &text)
        });
        let months = months(invoices.iter().map(|i| i.issue_date.as_str()));
        Ok(InvoiceList { all_invoices, shown_invoices: invoices.len() as i64, months, invoices: narrow.part(invoices, limit) })
    }

    pub async fn invoice(&self, company_id: i64, id: i64, today: NaiveDate) -> StoreResult<InvoicePage> {
        invoice_page(&mut *self.pool.acquire().await?, company_id, id, today).await
    }

    /// What a draft would come to, worked out as when it is saved. Nothing is kept.
    pub async fn try_invoice_draft(&self, actor: &Actor, company_id: i64, draft: &InvoiceDraft, today: NaiveDate) -> StoreResult<InvoicePage> {
        ensure(actor, Action::Propose)?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        let id = write_draft(&mut tx, actor, company_id, None, draft).await?;
        let page = invoice_page(&mut tx, company_id, id, today).await?;
        tx.rollback().await?;
        Ok(page)
    }

    /// Writes a new draft, or replaces the one with this id. An assistant may only replace its own.
    pub async fn save_invoice_draft(&self, actor: &Actor, company_id: i64, id: Option<i64>, draft: &InvoiceDraft, today: NaiveDate) -> StoreResult<InvoicePage> {
        ensure(actor, Action::Propose)?;
        let id = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let id = write_draft(&mut tx, actor, company_id, id, draft).await?;
            tx.commit().await?;
            id
        };
        self.invoice(company_id, id, today).await
    }

    pub async fn delete_invoice_draft(&self, actor: &Actor, company_id: i64, id: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        if invoice_row(&mut tx, company_id, id).await?.issued_at.is_some() {
            return Err(StoreError::Conflict("an issued invoice is never deleted; void it instead".into()));
        }
        sqlx::query("DELETE FROM invoice_lines WHERE invoice_id = ?1").bind(id).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM invoices WHERE id = ?1").bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Gives a draft its number, keeps it as it is now, and books it when the books are on the accrual basis.
    /// A deposit that has been waiting for it is settled at once.
    pub async fn issue_invoice(&self, actor: &Actor, company_id: i64, id: i64, today: NaiveDate) -> StoreResult<InvoicePage> {
        ensure(actor, Action::Administer)?;
        let company = self.company(company_id).await?;
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let draft = invoice_row(&mut tx, company_id, id).await?;
            if draft.issued_at.is_some() {
                return Err(StoreError::Conflict(format!("{} has been issued already", draft.called())));
            }
            let lines = lines_of(&mut tx, id).await?;
            ensure_tax_settled(&mut tx, company_id, &draft, &lines).await?;
            let sales = if lines.iter().any(|l| l.account_id.is_none()) { account_for(&mut tx, company_id, Uses::Sales, true).await? } else { 0 };
            for account in lines.iter().filter_map(|l| l.account_id) {
                account_of_kind(&mut tx, company_id, account, &["income"]).await?;
            }
            let tax_account = if draft.tax_cents > 0 { Some(account_for(&mut tx, company_id, Uses::Tax, true).await?) } else { None };
            let totals = totals(&priced(&lines, sales), tax_account.unwrap_or(0))?;
            let accrual = company.tax_basis == TaxBasis::Accrual.as_str();
            let receivable = if accrual { Some(account_for(&mut tx, company_id, Uses::Receivable, true).await?) } else { None };
            let (settings, _) = settings(&mut tx, company_id).await?;
            let (seq, number) = next_number(&mut tx, company_id, &settings).await?;
            let bill_to = bill_to(&mut tx, draft.customer_id).await?;
            let entry_id = match receivable {
                Some(receivable) => {
                    let mut booked = vec![Part { account_id: receivable, cents: totals.total_cents }];
                    booked.extend(totals.parts.iter().map(|p| Part { account_id: p.account_id, cents: -p.cents }));
                    let entry = EntryDraft { entry_date: parse_day(&draft.issue_date)?, memo: format!("Invoice {number} to {}", bill_to.name), lines: entry_lines(&booked) };
                    let entry_id = post_entry(&mut tx, company_id, &entry, None, None, actor.token_id).await?;
                    name_payee(&mut tx, entry_id, &bill_to.name, actor.token_id).await?;
                    Some(entry_id)
                }
                None => None,
            };
            sqlx::query("UPDATE invoice_lines SET account_id = ?2 WHERE invoice_id = ?1 AND account_id IS NULL").bind(id).bind(sales).execute(&mut *tx).await?;
            let logo_id = settings.logo_id;
            sqlx::query(
                "UPDATE invoices SET net_cents = ?2, tax_cents = ?3, total_cents = ?4, taxes = ?5, parts = ?6, seq = ?7, number = ?8, basis = ?9, bill_to = ?10, letterhead = ?11, logo_id = ?12,
                        receivable_account_id = ?13, tax_account_id = ?14, entry_id = ?15, issued_by = ?16, issued_at = ?17 WHERE id = ?1",
            )
            .bind(id)
            .bind(totals.net_cents)
            .bind(totals.tax_cents)
            .bind(totals.total_cents)
            .bind(json(&totals.taxes))
            .bind(json(&totals.parts))
            .bind(seq)
            .bind(&number)
            .bind(&company.tax_basis)
            .bind(json(&bill_to))
            .bind(json(&Letterhead::from(settings)))
            .bind(logo_id)
            .bind(receivable)
            .bind(tax_account)
            .bind(entry_id)
            .bind(actor.token_id)
            .bind(now())
            .execute(&mut *tx)
            .await?;
            crate::payments::settle_deposits(&mut tx, company_id).await?;
            tx.commit().await?;
        }
        self.invoice(company_id, id, today).await
    }

    /// Takes back an invoice nothing was paid or credited on. It keeps its number.
    pub async fn void_invoice(&self, actor: &Actor, company_id: i64, id: i64, reason: &str, today: NaiveDate) -> StoreResult<InvoicePage> {
        ensure(actor, Action::Administer)?;
        let reason = block(reason, 500, "the reason")?;
        if reason.is_empty() {
            return invalid("say why the invoice is void; the reason is kept with it");
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let invoice = invoice_row(&mut tx, company_id, id).await?;
            if !invoice.open() {
                return Err(StoreError::Conflict(if invoice.issued_at.is_some() { "this invoice is void already" } else { "a draft is deleted, not voided" }.into()));
            }
            if invoice.paid_cents != 0 || invoice.credited_cents != 0 {
                return Err(StoreError::Conflict(format!("{} has payments or credit notes; take those off first, or give a credit note for the rest", invoice.called())));
            }
            sqlx::query("UPDATE invoices SET voided_by = ?2, voided_at = ?3, void_reason = ?4 WHERE id = ?1").bind(id).bind(actor.token_id).bind(now()).bind(&reason).execute(&mut *tx).await?;
            if let Some(entry_id) = invoice.entry_id {
                cancel_entry(&mut tx, actor, company_id, entry_id, today, &format!("invoice void, {reason}")).await?;
            }
            tx.commit().await?;
        }
        self.invoice(company_id, id, today).await
    }

    /// Takes something off an issued invoice. What was paid for it becomes the customer's credit.
    pub async fn issue_credit_note(&self, actor: &Actor, company_id: i64, invoice_id: i64, draft: &CreditNoteDraft, today: NaiveDate) -> StoreResult<InvoicePage> {
        ensure(actor, Action::Administer)?;
        let reason = block(&draft.reason, 500, "the reason")?;
        if reason.is_empty() {
            return invalid("say what the credit is for; the customer sees it on the credit note");
        }
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            write_credit_note(&mut tx, actor, company_id, invoice_id, draft, &reason).await?;
            tx.commit().await?;
        }
        self.invoice(company_id, invoice_id, today).await
    }

    /// Takes back the newest credit note of an invoice. It keeps its number.
    pub async fn void_credit_note(&self, actor: &Actor, company_id: i64, id: i64, reason: &str, today: NaiveDate) -> StoreResult<InvoicePage> {
        ensure(actor, Action::Administer)?;
        let reason = block(reason, 500, "the reason")?;
        if reason.is_empty() {
            return invalid("say why the credit note is void; the reason is kept with it");
        }
        let invoice_id = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let note: Option<(i64, Option<i64>, Option<String>)> =
                sqlx::query_as("SELECT invoice_id, entry_id, voided_at FROM credit_notes WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(&mut *tx).await?;
            let Some((invoice_id, entry_id, voided_at)) = note else { return not_found(format!("credit note {id}")) };
            if voided_at.is_some() {
                return Err(StoreError::Conflict("this credit note is void already".into()));
            }
            let later: Option<String> =
                sqlx::query_scalar("SELECT number FROM credit_notes WHERE invoice_id = ?1 AND id > ?2 AND voided_at IS NULL LIMIT 1").bind(invoice_id).bind(id).fetch_optional(&mut *tx).await?;
            if let Some(later) = later {
                return Err(StoreError::Conflict(format!("credit note {later} was worked out after this one; void that one first")));
            }
            sqlx::query("UPDATE credit_notes SET voided_by = ?2, voided_at = ?3, void_reason = ?4 WHERE id = ?1").bind(id).bind(actor.token_id).bind(now()).bind(&reason).execute(&mut *tx).await?;
            if let Some(entry_id) = entry_id {
                cancel_entry(&mut tx, actor, company_id, entry_id, today, &format!("credit note void, {reason}")).await?;
            }
            let customer_id = invoice_row(&mut tx, company_id, invoice_id).await?.customer_id;
            ensure_sound(&mut tx, company_id, &[invoice_id], customer_id).await?;
            tx.commit().await?;
            invoice_id
        };
        self.invoice(company_id, invoice_id, today).await
    }

    /// What is on the page: of an issued invoice or a credit note as it was issued, of a draft as it is now.
    pub async fn paper(&self, company_id: i64, of: PaperOf) -> StoreResult<Paper> {
        let mut conn = self.pool.acquire().await?;
        let (invoice_id, note_id) = match of {
            PaperOf::Invoice(id) => (id, None),
            PaperOf::CreditNote(id) => {
                let invoice: Option<i64> = sqlx::query_scalar("SELECT invoice_id FROM credit_notes WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(&mut *conn).await?;
                let Some(invoice) = invoice else { return not_found(format!("credit note {id}")) };
                (invoice, Some(id))
            }
        };
        let invoice = invoice_row(&mut conn, company_id, invoice_id).await?;
        let lines = lines_of(&mut conn, invoice_id).await?;
        let (letterhead, bill_to, logo_id) = match (&invoice.letterhead, &invoice.bill_to) {
            (Some(letterhead), Some(bill_to)) => (stored(letterhead)?, stored(bill_to)?, invoice.logo_id),
            _ => {
                let (settings, _) = settings(&mut conn, company_id).await?;
                let logo_id = settings.logo_id;
                (settings.into(), bill_to(&mut conn, invoice.customer_id).await?, logo_id)
            }
        };
        let mut paper = Paper {
            issue_date: parse_day(&invoice.issue_date)?,
            due_date: Some(parse_day(&invoice.due_date)?),
            credits: None,
            letterhead,
            logo: logo_of(&mut conn, logo_id).await?,
            bill_to,
            lines: lines.iter().map(paper_line).collect(),
            net_cents: invoice.net_cents,
            taxes: stored(&invoice.taxes)?,
            total_cents: invoice.total_cents,
            number: invoice.number,
            reference: invoice.reference,
            note: invoice.note,
            pay_online: crate::paylinks::pay_link(&mut conn, invoice_id).await?.map(|l| PayOnline { service: l.service, url: l.url }),
        };
        if let Some(id) = note_id {
            let (number, day, reason, net, taxes, total): (String, String, String, i64, String, i64) =
                sqlx::query_as("SELECT number, issue_date, reason, net_cents, taxes, total_cents FROM credit_notes WHERE id = ?1").bind(id).fetch_one(&mut *conn).await?;
            let credited: HashMap<i64, i64> =
                sqlx::query_as("SELECT invoice_line_id, amount_cents FROM credit_note_lines WHERE credit_note_id = ?1").bind(id).fetch_all(&mut *conn).await?.into_iter().collect();
            paper.credits = Some((paper.number.replace(number).unwrap_or_default(), reason));
            paper.lines = lines
                .iter()
                .filter_map(|l| Some(PaperLine { description: l.description.clone(), quantity: None, unit_price_cents: None, amount_cents: *credited.get(&l.id)? }))
                .collect();
            (paper.issue_date, paper.due_date, paper.net_cents, paper.taxes, paper.total_cents) = (parse_day(&day)?, None, net, stored(&taxes)?, total);
            paper.note = String::new();
            paper.letterhead.payment_instructions = String::new();
            paper.pay_online = None;
        }
        Ok(paper)
    }

    /// The PDF kept for an issued invoice or a credit note. None when there is none yet, or none with the payment link
    /// that the invoice got since.
    pub async fn invoice_file(&self, company_id: i64, of: PaperOf) -> StoreResult<Option<Vec<u8>>> {
        let (column, id) = file_key(of);
        if let PaperOf::Invoice(id) = of {
            let later: Option<Option<Vec<u8>>> = sqlx::query_scalar(
                "SELECT f.bytes FROM pay_links l JOIN invoices i ON i.id = l.invoice_id LEFT JOIN pay_link_files f ON f.pay_link_id = l.id
                 WHERE l.invoice_id = ?1 AND i.company_id = ?2 AND l.on_pdf = 0 AND (l.closed_at IS NULL OR f.pay_link_id IS NOT NULL) ORDER BY l.id DESC LIMIT 1",
            )
            .bind(id)
            .bind(company_id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(bytes) = later {
                return Ok(bytes);
            }
        }
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT bytes FROM invoice_files WHERE company_id = ?1 AND {column} = ?2"))).bind(company_id).bind(id).fetch_optional(&self.pool).await?)
    }

    /// Keeps the PDF of an issued invoice or a credit note, so that every later copy is the same file. The first one
    /// stays. One with a payment link that came later is kept beside it. `pay_url` is the link on the PDF.
    pub async fn keep_invoice_file(&self, actor: &Actor, company_id: i64, of: PaperOf, pay_url: Option<&str>, bytes: &[u8]) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let paper = self.paper(company_id, of).await?;
        if paper.number.is_none() {
            return invalid("the PDF of a draft is not kept, because the draft can still change");
        }
        if paper.pay_online.as_ref().map(|p| p.url.as_str()) != pay_url {
            // The link was made or closed while this was drawn. It is drawn again the next time.
            return Ok(());
        }
        let (column, id) = file_key(of);
        if let PaperOf::Invoice(id) = of {
            let later: Option<i64> = sqlx::query_scalar("SELECT id FROM pay_links WHERE invoice_id = ?1 AND closed_at IS NULL AND on_pdf = 0").bind(id).fetch_optional(&self.pool).await?;
            if let Some(link) = later {
                sqlx::query("INSERT INTO pay_link_files (pay_link_id, bytes, sha256) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING")
                    .bind(link)
                    .bind(bytes)
                    .bind(hex::encode(Sha256::digest(bytes)))
                    .execute(&self.pool)
                    .await?;
                return Ok(());
            }
        }
        sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO invoice_files (company_id, {column}, bytes, sha256) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING")))
            .bind(company_id)
            .bind(id)
            .bind(bytes)
            .bind(hex::encode(Sha256::digest(bytes)))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The number of the company's own invoice or credit note that a file is, when it is one.
    pub(crate) async fn own_invoice(&self, company_id: i64, sha256: &str) -> StoreResult<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT COALESCE(i.number, n.number) FROM invoice_files f LEFT JOIN invoices i ON i.id = f.invoice_id LEFT JOIN credit_notes n ON n.id = f.credit_note_id
             WHERE f.company_id = ?1 AND f.sha256 = ?2
             UNION SELECT i.number FROM pay_link_files f JOIN pay_links l ON l.id = f.pay_link_id JOIN invoices i ON i.id = l.invoice_id WHERE i.company_id = ?1 AND f.sha256 = ?2",
        )
        .bind(company_id)
        .bind(sha256)
        .fetch_optional(&self.pool)
        .await?)
    }
}

fn file_key(of: PaperOf) -> (&'static str, i64) {
    match of {
        PaperOf::Invoice(id) => ("invoice_id", id),
        PaperOf::CreditNote(id) => ("credit_note_id", id),
    }
}

/// Settles the tax of a line that was left to the app.
async fn settle(conn: &mut SqliteConnection, company_id: i64, automatic: &Automatic, line: &mut InvoiceLine) -> StoreResult<()> {
    let of_product: Option<(i64, String, i64)> =
        sqlx::query_as("SELECT t.id, t.name, t.rate_ppm FROM products p JOIN tax_rates t ON t.id = p.tax_rate_id WHERE p.id = ?1 AND p.company_id = ?2").bind(line.product_id).bind(company_id).fetch_optional(conn).await?;
    (line.tax_rate_id, line.tax_name, line.tax_ppm, line.tax_place, line.tax_open) = (None, None, None, None, None);
    match automatic.line(line.tax_category.as_deref(), of_product.is_some())? {
        LineTax::None => {}
        LineTax::OfProduct => {
            if let Some((id, name, ppm)) = of_product {
                (line.tax_rate_id, line.tax_name, line.tax_ppm) = (Some(id), Some(name), Some(ppm));
            }
        }
        LineTax::Rate { rate_ppm, place } => (line.tax_name, line.tax_ppm, line.tax_place) = (Some("Sales tax".into()), Some(rate_ppm), Some(place)),
        LineTax::Open(why) => line.tax_open = Some(why),
    }
    Ok(())
}

/// An invoice is issued with the tax its draft shows, so a draft whose tax is open, or would come out differently
/// by now, goes back to the owner.
async fn ensure_tax_settled(conn: &mut SqliteConnection, company_id: i64, draft: &InvoiceRow, lines: &[InvoiceLine]) -> StoreResult<()> {
    let automatic = Automatic::load(conn, company_id, draft.customer_id, parse_day(&draft.issue_date)?).await?;
    for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.tax_auto) {
        if let Some(why) = &line.tax_open {
            return Err(StoreError::Conflict(format!("the sales tax of line {} is not settled: {why}. Edit the draft to settle it", i + 1)));
        }
        let mut now = line.clone();
        settle(conn, company_id, &automatic, &mut now).await?;
        if (now.tax(), now.tax_open) != (line.tax(), None) {
            return Err(StoreError::Conflict(format!("the sales tax of line {} has changed since this draft was saved. Edit the draft, check the tax and save it again", i + 1)));
        }
    }
    Ok(())
}

async fn write_draft(conn: &mut SqliteConnection, actor: &Actor, company_id: i64, id: Option<i64>, draft: &InvoiceDraft) -> StoreResult<i64> {
    let customer: Option<Option<i64>> = sqlx::query_scalar("SELECT terms_days FROM customers WHERE id = ?1 AND company_id = ?2").bind(draft.customer_id).bind(company_id).fetch_optional(&mut *conn).await?;
    let Some(terms) = customer else { return not_found(format!("customer {}", draft.customer_id)) };
    let (settings, _) = settings(conn, company_id).await?;
    let due = match draft.due_date {
        Some(due) => due,
        None => match draft.issue_date.checked_add_days(Days::new(terms.unwrap_or(settings.terms_days) as u64)) {
            Some(due) => due,
            None => return invalid("the invoice date is out of range"),
        },
    };
    if due < draft.issue_date {
        return invalid("the invoice is due before its own date");
    }
    let automatic = Automatic::load(conn, company_id, draft.customer_id, draft.issue_date).await?;
    let mut lines = Vec::new();
    for (i, given) in draft.lines.iter().enumerate() {
        let mut line = InvoiceLine {
            id: 0,
            product_id: given.product_id,
            description: block(&given.description, 1000, "a line's description")?,
            quantity: given.quantity,
            unit_price_cents: given.unit_price_cents.unwrap_or(0),
            amount_cents: 0,
            account_id: given.account_id,
            tax_rate_id: given.tax_rate_id.filter(|_| given.tax_auto != Some(true)),
            tax_name: None,
            tax_ppm: None,
            tax_category: given.tax_category.map(|c| c.as_str().to_string()),
            tax_auto: given.tax_auto.unwrap_or(given.tax_rate_id.is_none()),
            tax_place: None,
            tax_open: None,
            credited_cents: 0,
        };
        if let Some(product_id) = given.product_id {
            let product: Option<crate::Product> = sqlx::query_as("SELECT * FROM products WHERE id = ?1 AND company_id = ?2").bind(product_id).bind(company_id).fetch_optional(&mut *conn).await?;
            let Some(product) = product else { return not_found(format!("product {product_id}")) };
            if line.tax_category.is_none() {
                line.tax_category = product.tax_category.clone();
            }
            if given.unit_price_cents.is_none() {
                line.unit_price_cents = product.unit_price_cents;
                line.account_id = given.account_id.or(product.account_id);
                if line.description.is_empty() {
                    line.description = if product.description.is_empty() { product.name } else { product.description };
                }
            }
        } else if given.unit_price_cents.is_none() {
            return invalid(format!("line {} needs a price", i + 1));
        }
        if line.description.is_empty() {
            return invalid(format!("line {} needs a description", i + 1));
        }
        if let Some(account) = line.account_id {
            account_of_kind(conn, company_id, account, &["income"]).await?;
        }
        if line.tax_auto {
            settle(conn, company_id, &automatic, &mut line).await?;
        } else if let Some(rate) = line.tax_rate_id {
            let rate: Option<(String, i64)> = sqlx::query_as("SELECT name, rate_ppm FROM tax_rates WHERE id = ?1 AND company_id = ?2").bind(rate).bind(company_id).fetch_optional(&mut *conn).await?;
            let Some((name, ppm)) = rate else { return not_found(format!("the tax rate of line {}", i + 1)) };
            (line.tax_name, line.tax_ppm) = (Some(name), Some(ppm));
        }
        lines.push(line);
    }
    // Accounts that are not chosen yet stand for themselves here. They are settled when it is issued.
    let priced = priced(&lines, 0);
    let totals = totals(&priced, -1)?;
    let id = match id {
        Some(id) => {
            let before = invoice_row(conn, company_id, id).await?;
            if before.issued_at.is_some() {
                return Err(StoreError::Conflict(format!("{} has been issued and does not change any more; void it, or give a credit note", before.called())));
            }
            if actor.role != Role::Human && before.created_by != actor.token_id {
                return Err(skutrix_books_core::CoreError::Forbidden("only the owner changes a draft that someone else wrote".into()).into());
            }
            sqlx::query("DELETE FROM invoice_lines WHERE invoice_id = ?1").bind(id).execute(&mut *conn).await?;
            id
        }
        None => sqlx::query(
            "INSERT INTO invoices (company_id, customer_id, issue_date, due_date, created_by, created_at, updated_at, net_cents, tax_cents, total_cents, taxes) VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?5, 0, 0, 0, '[]')",
        )
        .bind(company_id)
        .bind(draft.customer_id)
        .bind(draft.issue_date.to_string())
        .bind(actor.token_id)
        .bind(now())
        .execute(&mut *conn)
        .await?
        .last_insert_rowid(),
    };
    sqlx::query("UPDATE invoices SET customer_id = ?2, issue_date = ?3, due_date = ?4, reference = ?5, note = ?6, updated_at = ?7, net_cents = ?8, tax_cents = ?9, total_cents = ?10, taxes = ?11 WHERE id = ?1")
        .bind(id)
        .bind(draft.customer_id)
        .bind(draft.issue_date.to_string())
        .bind(due.to_string())
        .bind(block(&draft.reference, 120, "the reference")?)
        .bind(block(&draft.note, 2000, "the note")?)
        .bind(now())
        .bind(totals.net_cents)
        .bind(totals.tax_cents)
        .bind(totals.total_cents)
        .bind(json(&totals.taxes))
        .execute(&mut *conn)
        .await?;
    for (i, (line, priced)) in lines.iter().zip(&priced).enumerate() {
        sqlx::query(
            "INSERT INTO invoice_lines (invoice_id, line_no, product_id, description, quantity, unit_price_cents, amount_cents, account_id, tax_rate_id, tax_name, tax_ppm, tax_category, tax_auto, tax_place, tax_open)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        )
        .bind(id)
        .bind(i as i64 + 1)
        .bind(line.product_id)
        .bind(&line.description)
        .bind(line.quantity)
        .bind(line.unit_price_cents)
        .bind(priced.amount())
        .bind(line.account_id)
        .bind(line.tax_rate_id)
        .bind(&line.tax_name)
        .bind(line.tax_ppm)
        .bind(&line.tax_category)
        .bind(line.tax_auto)
        .bind(&line.tax_place)
        .bind(&line.tax_open)
        .execute(&mut *conn)
        .await?;
    }
    Ok(id)
}

async fn write_credit_note(conn: &mut SqliteConnection, actor: &Actor, company_id: i64, invoice_id: i64, draft: &CreditNoteDraft, reason: &str) -> StoreResult<()> {
    let invoice = invoice_row(conn, company_id, invoice_id).await?;
    if !invoice.open() {
        return Err(StoreError::Conflict("only an issued invoice that is not void can be credited".into()));
    }
    let lines = lines_of(conn, invoice_id).await?;
    let mut credits: HashMap<i64, i64> = HashMap::new();
    for line in &draft.lines {
        if !lines.iter().any(|l| l.id == line.invoice_line_id) || credits.insert(line.invoice_line_id, line.amount_cents).is_some() {
            return invalid("each line of a credit note names one line of its invoice, once");
        }
    }
    let invoiced: Vec<InvoicedLine> = lines
        .iter()
        .map(|l| InvoicedLine {
            amount_cents: l.amount_cents,
            account_id: l.account_id.unwrap_or(0),
            tax: l.tax(),
            credited_cents: l.credited_cents,
            credit_cents: credits.get(&l.id).copied().unwrap_or(0),
        })
        .collect();
    let mut returned: Vec<TaxTotal> = Vec::new();
    let earlier: Vec<String> = sqlx::query_scalar("SELECT taxes FROM credit_notes WHERE invoice_id = ?1 AND voided_at IS NULL").bind(invoice_id).fetch_all(&mut *conn).await?;
    for taxes in earlier {
        returned.extend(stored::<Vec<TaxTotal>>(&taxes)?);
    }
    let (left, booked) = standing(conn, &invoice).await?;
    let totals = credit_totals(&invoiced, &stored::<Vec<TaxTotal>>(&invoice.taxes)?, &returned, &left, invoice.tax_account_id.unwrap_or(0))?;
    let Reallocation { change, excess_cents } = match invoice.receivable_account_id {
        // What is still owed goes down first. Only what is credited beyond that had been paid.
        Some(_) => Reallocation { change: Vec::new(), excess_cents: (totals.total_cents - invoice.owed_cents()).max(0) },
        None => reallocate(&booked, &combine(&left, &totals.parts, -1))?,
    };
    // Debits are positive: income and tax go down, and so does what the customer owes.
    let mut debits: Vec<Part> = match invoice.receivable_account_id {
        Some(receivable) => {
            let mut debits = totals.parts.clone();
            debits.push(Part { account_id: receivable, cents: excess_cents - totals.total_cents });
            debits
        }
        None => change.iter().map(|p| Part { account_id: p.account_id, cents: -p.cents }).collect(),
    };
    if excess_cents > 0 {
        debits.push(Part { account_id: account_for(conn, company_id, Uses::Credits, true).await?, cents: -excess_cents });
    }
    debug_assert_eq!(sum(&debits), 0);
    let seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) + 1 FROM credit_notes WHERE company_id = ?1").bind(company_id).fetch_one(&mut *conn).await?;
    let number = format!("CN-{seq}");
    let entry = entry_lines(&debits);
    let entry_id = if entry.is_empty() {
        None
    } else {
        let draft = EntryDraft { entry_date: draft.issue_date, memo: format!("Credit note {number} for invoice {}, {}: {reason}", invoice.called(), invoice.customer), lines: entry };
        let id = post_entry(conn, company_id, &draft, None, None, actor.token_id).await?;
        name_payee(conn, id, &invoice.customer, actor.token_id).await?;
        Some(id)
    };
    let id = sqlx::query(
        "INSERT INTO credit_notes (company_id, invoice_id, seq, number, issue_date, reason, net_cents, tax_cents, total_cents, taxes, parts, change, excess_cents, entry_id, issued_by, issued_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )
    .bind(company_id)
    .bind(invoice_id)
    .bind(seq)
    .bind(&number)
    .bind(draft.issue_date.to_string())
    .bind(reason)
    .bind(totals.net_cents)
    .bind(totals.tax_cents)
    .bind(totals.total_cents)
    .bind(json(&totals.taxes))
    .bind(json(&totals.parts))
    .bind(json(&change))
    .bind(excess_cents)
    .bind(entry_id)
    .bind(actor.token_id)
    .bind(now())
    .execute(&mut *conn)
    .await?
    .last_insert_rowid();
    for (line, cents) in credits.into_iter().filter(|c| c.1 != 0) {
        sqlx::query("INSERT INTO credit_note_lines (credit_note_id, invoice_line_id, amount_cents) VALUES (?1, ?2, ?3)").bind(id).bind(line).bind(cents).execute(&mut *conn).await?;
    }
    Ok(())
}
