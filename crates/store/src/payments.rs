//! What customers pay: recorded by the owner, found at the bank by fixed rules, or proposed by an assistant.
//!
//! Every payment is one journal entry and says which invoices it went to. What it leaves over is the customer's
//! credit, a liability, until it pays another invoice or is paid back. A payment counts for as long as its entry
//! does, so taking one off is reversing its entry.

use skutrix_books_core::invoices::{combine, deposit, divide, sum, Aging, Deposit, OpenInvoice, Part};
use skutrix_books_core::ledger::{EntryDraft, LineDraft};
use skutrix_books_core::money::format_cents;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, Feed, ProposalKind, Role};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::customers::{account_for, account_of_kind, block, invalid, Uses};
use crate::entrypage::{post_correction, reverse_for_correction};
use crate::invoices::{cancel_entry, ensure_sound, entry_lines, invoice_row, invoice_rows, json, name_payee, standing, InvoiceRow};
use crate::journal::post_entry;
use crate::platforms::{locked_through, parse_day, OPEN};
use crate::proposals::{insert_proposal, mark_posted};
use crate::vendors::{key_of, words_of};
use crate::{not_found, now, Invoice, ProposalDetail, Store, StoreError, StoreResult, SYSTEM_TOKEN_ID};

/// How much of a payment goes to an invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaidInvoice {
    pub invoice_id: i64,
    pub amount_cents: i64,
}

/// A payment as the owner records it. From a line at the bank, or by hand with a day, an amount and an account.
#[derive(Debug, Clone, Deserialize)]
pub struct PaymentDraft {
    /// Needed only when no invoice says who paid.
    pub customer_id: Option<i64>,
    pub bank_transaction_id: Option<i64>,
    pub date: Option<NaiveDate>,
    pub amount_cents: Option<i64>,
    /// Where the money went: a bank account's ledger account, or another asset such as cash not yet deposited.
    pub account_id: Option<i64>,
    #[serde(default)]
    pub note: String,
    /// What this does not use up becomes the customer's credit.
    pub invoices: Vec<PaidInvoice>,
}

/// What a recorded payment was after all. With neither, it is taken off.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PaymentChange {
    /// The invoices it paid. None of them leaves all of it as the customer's credit.
    pub invoices: Option<Vec<PaidInvoice>>,
    /// Not a payment on an invoice: the account it belongs to.
    pub account_id: Option<i64>,
    pub reason: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreditUse {
    pub date: NaiveDate,
    pub invoices: Vec<PaidInvoice>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RefundDraft {
    pub date: NaiveDate,
    pub amount_cents: i64,
    /// Where the money came from.
    pub account_id: i64,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct AppliedTo {
    pub invoice_id: i64,
    pub number: String,
    pub amount_cents: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct InvoicePayment {
    pub id: i64,
    pub customer_id: i64,
    /// `received`, `credit` when the customer's credit was used, or `refund`.
    pub kind: String,
    pub date: String,
    pub amount_cents: i64,
    pub note: String,
    pub entry_id: i64,
    pub seq: i64,
    /// Made from a line at the bank, so the money is a fact and only what it was for can change.
    pub from_bank: bool,
    pub recorded_by: String,
    #[sqlx(skip)]
    pub invoices: Vec<AppliedTo>,
}

/// A deposit that may be for an invoice.
#[derive(Debug, Clone, Serialize)]
pub struct InvoiceDeposit {
    pub bank_transaction_id: i64,
    pub bank_account: String,
    pub posted_date: String,
    pub amount_cents: i64,
    pub description: String,
    /// `number` or `name` when the bank's words hold it, `amount` when only the amount is the same.
    pub why: &'static str,
}

/// An open invoice that a deposit may be for.
#[derive(Debug, Clone, Serialize)]
pub struct InvoiceForDeposit {
    #[serde(flatten)]
    pub invoice: Invoice,
    /// As in `InvoiceDeposit`; `other` when nothing points to it.
    pub why: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct OwedBy {
    pub customer_id: i64,
    pub customer: String,
    pub owed_cents: i64,
    pub overdue_cents: i64,
    pub aging: Aging,
    /// What the customer paid beyond their invoices.
    pub credit_cents: i64,
}

/// What the account for unpaid invoices says, next to the invoices themselves.
#[derive(Debug, Clone, Serialize)]
pub struct ReceivableCheck {
    pub account_id: i64,
    pub account: String,
    pub ledger_cents: i64,
    pub invoices_cents: i64,
    /// What is in the account and on no invoice here. It is shown, never corrected.
    pub difference_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Owed {
    pub total_cents: i64,
    pub overdue_cents: i64,
    pub aging: Aging,
    pub customers: Vec<OwedBy>,
    /// One for each account that issued invoices were booked to. None in books on the cash basis.
    pub receivable: Vec<ReceivableCheck>,
}

/// A payment divided over invoices, ready to be booked.
struct Allocation {
    customer_id: i64,
    customer: String,
    invoices: Vec<(i64, i64, Vec<Part>)>,
    /// What is credited to which account. It adds up to the payment.
    credits: Vec<Part>,
    /// "INV-1001 and INV-1002", or empty.
    numbers: String,
}

/// The key under which a proposed entry says which invoices it pays.
const PROPOSED: &str = "customer_payment";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Proposed {
    customer_id: i64,
    invoices: Vec<PaidInvoice>,
}

struct BankLine {
    id: i64,
    date: NaiveDate,
    amount_cents: i64,
    ledger_account_id: i64,
}

async fn allocate(conn: &mut SqliteConnection, company_id: i64, amount_cents: i64, customer_id: Option<i64>, invoices: &[PaidInvoice], create: bool) -> StoreResult<Allocation> {
    if amount_cents <= 0 {
        return invalid("the amount has to be more than zero");
    }
    let mut payer = customer_id;
    let (mut applied, mut credits, mut numbers) = (Vec::new(), Vec::new(), Vec::new());
    for (i, paid) in invoices.iter().enumerate() {
        if invoices[..i].iter().any(|p| p.invoice_id == paid.invoice_id) {
            return invalid("each invoice is named once");
        }
        let invoice = invoice_row(conn, company_id, paid.invoice_id).await?;
        if !invoice.open() {
            return Err(StoreError::Conflict(format!("{} is {}, so nothing can be paid on it", invoice.called(), if invoice.issued_at.is_some() { "void" } else { "not issued yet" })));
        }
        if *payer.get_or_insert(invoice.customer_id) != invoice.customer_id {
            return invalid("one payment goes to the invoices of one customer");
        }
        if paid.amount_cents <= 0 || paid.amount_cents > invoice.owed_cents() {
            return Err(StoreError::Conflict(format!("${} is owed on {}, so ${} cannot go to it", format_cents(invoice.owed_cents()), invoice.called(), format_cents(paid.amount_cents))));
        }
        let parts = match invoice.receivable_account_id {
            Some(receivable) => {
                credits.push(Part { account_id: receivable, cents: paid.amount_cents });
                Vec::new()
            }
            None => {
                let (left, booked) = standing(conn, &invoice).await?;
                let parts = divide(paid.amount_cents, &combine(&left, &booked, -1))?;
                credits.extend(parts.iter().cloned());
                parts
            }
        };
        numbers.push(invoice.called().to_string());
        applied.push((paid.invoice_id, paid.amount_cents, parts));
    }
    let Some(customer_id) = payer else { return invalid("say which customer paid, or which invoices were paid") };
    let customer: Option<String> = sqlx::query_scalar("SELECT name FROM customers WHERE id = ?1 AND company_id = ?2").bind(customer_id).bind(company_id).fetch_optional(&mut *conn).await?;
    let Some(customer) = customer else { return not_found(format!("customer {customer_id}")) };
    let over = amount_cents - sum(&credits);
    if over < 0 {
        return invalid(format!("${} more is divided over the invoices than was paid", format_cents(-over)));
    }
    if over > 0 {
        credits.push(Part { account_id: account_for(conn, company_id, Uses::Credits, create).await?, cents: over });
    }
    let numbers = match numbers.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    Ok(Allocation { customer_id, customer, invoices: applied, credits, numbers })
}

impl Allocation {
    fn entry(&self, date: NaiveDate, from_account: i64, note: &str) -> EntryDraft {
        let mut booked = vec![Part { account_id: from_account, cents: sum(&self.credits) }];
        booked.extend(self.credits.iter().map(|p| Part { account_id: p.account_id, cents: -p.cents }));
        let mut memo = format!("Payment from {}", self.customer);
        if !self.numbers.is_empty() {
            memo += &format!(" for {}", self.numbers);
        }
        if !note.is_empty() {
            memo += &format!(": {note}");
        }
        EntryDraft { entry_date: date, memo, lines: entry_lines(&booked) }
    }

    /// Notes what a posted entry paid.
    async fn record(&self, conn: &mut SqliteConnection, company_id: i64, kind: &str, note: &str, entry_id: i64, by: i64) -> StoreResult<()> {
        let id = sqlx::query("INSERT INTO customer_payments (company_id, customer_id, kind, amount_cents, note, entry_id, recorded_by, recorded_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")
            .bind(company_id)
            .bind(self.customer_id)
            .bind(kind)
            .bind(sum(&self.credits))
            .bind(note)
            .bind(entry_id)
            .bind(by)
            .bind(now())
            .execute(&mut *conn)
            .await?
            .last_insert_rowid();
        for (invoice_id, cents, parts) in &self.invoices {
            sqlx::query("INSERT INTO payment_applications (payment_id, invoice_id, amount_cents, parts) VALUES (?1, ?2, ?3, ?4)")
                .bind(id)
                .bind(invoice_id)
                .bind(cents)
                .bind(json(parts))
                .execute(&mut *conn)
                .await?;
        }
        name_payee(conn, entry_id, &self.customer, by).await
    }
}

/// A deposit in a bank account of the company, for booking it. Whether it is free to be booked is checked with the entry.
async fn bank_line(conn: &mut SqliteConnection, company_id: i64, id: i64) -> StoreResult<BankLine> {
    let row: Option<(String, i64, i64, Option<String>)> = sqlx::query_as(
        "SELECT t.posted_date, t.amount_cents, b.ledger_account_id, (SELECT x.reason FROM bank_exclusions x WHERE x.bank_transaction_id = t.id)
         FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id WHERE t.id = ?1 AND t.company_id = ?2",
    )
    .bind(id)
    .bind(company_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((date, amount_cents, ledger_account_id, excluded)) = row else { return not_found(format!("bank transaction {id}")) };
    if excluded.is_some() {
        return Err(StoreError::Conflict("this line was left out of the books; put it back first".into()));
    }
    if amount_cents <= 0 {
        return invalid("this line is money that went out, so it pays no invoice");
    }
    Ok(BankLine { id, date: parse_day(&date)?, amount_cents, ledger_account_id })
}

/// Books a deposit as a payment, through a proposal that `actor` makes and approves: the owner, or the fixed rules.
async fn book_deposit(conn: &mut SqliteConnection, actor: &Actor, company_id: i64, line: &BankLine, paid: &Allocation, note: &str, why: &str) -> StoreResult<()> {
    let draft = paid.entry(line.date, line.ledger_account_id, note);
    let payload = payload(&draft, paid);
    crate::proposals::validate_payload(conn, company_id, ProposalKind::JournalEntry, &payload, Some(line.id)).await?;
    let proposal_id = insert_proposal(conn, company_id, ProposalKind::JournalEntry, &payload, why, Some(line.id), None, actor.token_id).await?;
    let entry_id = post_entry(conn, company_id, &draft, Some(proposal_id), Some(line.id), actor.token_id).await?;
    mark_posted(conn, proposal_id, actor.token_id, "", Some(entry_id), None).await?;
    paid.record(conn, company_id, "received", note, entry_id, actor.token_id).await
}

fn payload(draft: &EntryDraft, paid: &Allocation) -> serde_json::Value {
    let mut payload = serde_json::to_value(draft).expect("draft serializes");
    let invoices = paid.invoices.iter().map(|(invoice_id, amount_cents, _)| PaidInvoice { invoice_id: *invoice_id, amount_cents: *amount_cents }).collect();
    payload[PROPOSED] = serde_json::to_value(Proposed { customer_id: paid.customer_id, invoices }).expect("payment serializes");
    payload
}

/// The proposal does not pay an invoice after all: someone booked its line elsewhere.
pub(crate) fn forget_invoices(payload: &mut serde_json::Value) {
    if let Some(fields) = payload.as_object_mut() {
        fields.remove(PROPOSED);
    }
}

/// Works out again what a proposed payment does. It must still be exactly the proposed entry: the invoices may have
/// changed since, and what was reviewed is what is posted. `None` for an entry that pays no invoice.
async fn proposed(conn: &mut SqliteConnection, company_id: i64, payload: &serde_json::Value, bank_transaction_id: Option<i64>) -> StoreResult<Option<Allocation>> {
    let Some(given) = payload.get(PROPOSED) else { return Ok(None) };
    let given: Proposed = serde_json::from_value(given.clone()).or_else(|e| invalid(format!("which invoices are paid could not be read: {e}")))?;
    let draft: EntryDraft = serde_json::from_value(payload.clone()).or_else(|e| invalid(format!("journal entry payload: {e}")))?;
    let Some(line) = bank_transaction_id else { return invalid("an invoice payment is proposed for a line at the bank") };
    let line = bank_line(conn, company_id, line).await?;
    let paid = allocate(conn, company_id, line.amount_cents, Some(given.customer_id), &given.invoices, false).await?;
    let expected = paid.entry(line.date, line.ledger_account_id, "");
    if expected.lines != draft.lines || expected.entry_date != draft.entry_date {
        return Err(StoreError::Conflict("the invoices this pays have changed since it was proposed, so its amounts no longer fit; propose the payment again".into()));
    }
    Ok(Some(paid))
}

pub(crate) async fn ensure_proposed(conn: &mut SqliteConnection, company_id: i64, payload: &serde_json::Value, bank_transaction_id: Option<i64>) -> StoreResult<()> {
    proposed(conn, company_id, payload, bank_transaction_id).await.map(|_| ())
}

/// Notes the invoices that a proposal just posted as `entry_id` pays. The payment is worked out before the entry is
/// recorded as one, so posting it has not changed what is owed yet.
pub(crate) async fn record_proposed(conn: &mut SqliteConnection, company_id: i64, payload: &serde_json::Value, bank_transaction_id: Option<i64>, entry_id: i64, by: i64) -> StoreResult<()> {
    match proposed(conn, company_id, payload, bank_transaction_id).await? {
        Some(paid) => paid.record(conn, company_id, "received", "", entry_id, by).await,
        None => Ok(()),
    }
}

/// An invoice that is still owed on, with the words that point to it.
struct Awaited {
    invoice: InvoiceRow,
    number: Vec<String>,
    names: Vec<Vec<String>>,
    /// The payment services' accounts it had a payment link for.
    linked: Vec<i64>,
}

async fn awaited(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Vec<Awaited>> {
    let mut rows = invoice_rows(conn, company_id, "i.issued_at IS NOT NULL AND i.voided_at IS NULL AND ?2 IS NULL", None).await?;
    rows.retain(|r| r.owed_cents() > 0);
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM customers WHERE company_id = ?1 UNION ALL SELECT customer_id, name FROM customer_names WHERE company_id = ?1")
        .bind(company_id)
        .fetch_all(&mut *conn)
        .await?;
    let links: Vec<(i64, i64)> = sqlx::query_as("SELECT DISTINCT l.invoice_id, l.bank_account_id FROM pay_links l JOIN invoices i ON i.id = l.invoice_id WHERE i.company_id = ?1").bind(company_id).fetch_all(conn).await?;
    Ok(rows
        .into_iter()
        .map(|invoice| Awaited {
            number: words_of(invoice.called()),
            linked: links.iter().filter(|l| l.0 == invoice.id).map(|l| l.1).collect(),
            // One or two letters turn up by chance.
            names: names.iter().filter(|n| n.0 == invoice.customer_id).map(|n| key_of(&n.1)).filter(|k| k.iter().map(String::len).sum::<usize>() > 2).collect(),
            invoice,
        })
        .collect())
}

fn holds(words: &[String], looked_for: &[String]) -> bool {
    !looked_for.is_empty() && words.windows(looked_for.len()).any(|w| w == looked_for)
}

fn names_number(words: &[String], number: &[String]) -> bool {
    let joined = number.concat();
    // Digits alone could be anything a bank prints.
    joined.contains(char::is_alphabetic) && (holds(words, number) || words.contains(&joined))
}

impl Awaited {
    /// What the bank's words say about this invoice.
    fn seen_in(&self, words: &[String]) -> OpenInvoice {
        OpenInvoice {
            id: self.invoice.id,
            owed_cents: self.invoice.owed_cents(),
            by_number: names_number(words, &self.number),
            by_name: self.names.iter().any(|n| holds(words, n)),
        }
    }

    /// What a line says about this invoice, wherever the money arrived. A payment service sells other things too, some
    /// of them to the same customers, so there only the number counts, and only of an invoice that had a link to pay.
    fn paid_by(&self, line: &Incoming) -> Option<OpenInvoice> {
        if line.feed == Feed::Bank.as_str() {
            // An invoice cannot be paid before it was issued.
            return (self.invoice.issue_date <= line.posted_date).then(|| self.seen_in(&line.words()));
        }
        self.linked.contains(&line.bank_account_id).then(|| OpenInvoice { by_name: false, ..self.seen_in(&line.words()) })
    }
}

fn why(seen: &OpenInvoice, amount_cents: i64) -> &'static str {
    match seen {
        OpenInvoice { by_number: true, .. } => "number",
        OpenInvoice { by_name: true, .. } => "name",
        _ if seen.owed_cents == amount_cents => "amount",
        _ => "other",
    }
}

#[derive(FromRow)]
struct Incoming {
    id: i64,
    posted_date: String,
    amount_cents: i64,
    description: String,
    details: Option<String>,
    bank_account: String,
    bank_account_id: i64,
    feed: String,
}

impl Incoming {
    fn words(&self) -> Vec<String> {
        words_of(&format!("{} {}", self.description, self.details.as_deref().unwrap_or_default()))
    }
}

/// Money that came into the company's banks, or was paid through a payment service that has made links for
/// invoices, and is not in the books yet.
async fn incoming(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Vec<Incoming>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.id, t.posted_date, t.amount_cents, t.description, d.details, b.name AS bank_account, b.id AS bank_account_id, b.feed
         FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id LEFT JOIN bank_line_details d ON d.bank_transaction_id = t.id
         WHERE t.company_id = ?1 AND (b.feed = 'bank' OR t.kind = 'sale' AND b.id IN (SELECT bank_account_id FROM pay_links)) AND t.amount_cents > 0 AND {OPEN} ORDER BY t.posted_date, t.id"
    )))
    .bind(company_id)
    .fetch_all(conn)
    .await?)
}

/// What the rules make of each deposit that names a customer with an open invoice.
async fn judged(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Vec<(i64, Deposit)>> {
    let open = awaited(conn, company_id).await?;
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let judge = |line: Incoming| {
        let seen: Vec<OpenInvoice> = open.iter().filter_map(|a| a.paid_by(&line)).collect();
        (line.id, deposit(line.amount_cents, &seen))
    };
    Ok(incoming(conn, company_id).await?.into_iter().map(judge).filter(|(_, found)| *found != Deposit::Unrelated).collect())
}

/// Deposits that seem to be for an invoice, but not plainly for which. The categorization rules leave them alone:
/// booked as new income, the money would count twice or the invoice would stay open.
pub(crate) async fn unclear_deposits(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Vec<i64>> {
    let mut unclear: Vec<i64> = judged(conn, company_id).await?.into_iter().map(|(id, _)| id).collect();
    unclear.extend(linked_lines(conn, company_id).await?);
    Ok(unclear)
}

/// A payment service's lines for invoices that had a link: payments, and what was paid back or disputed. They are never
/// booked as the service's ordinary sales and refunds, because the invoice counts that income already.
pub(crate) async fn linked_lines(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Vec<i64>> {
    let links: Vec<(i64, String)> =
        sqlx::query_as("SELECT DISTINCT l.bank_account_id, i.number FROM pay_links l JOIN invoices i ON i.id = l.invoice_id WHERE i.company_id = ?1").bind(company_id).fetch_all(&mut *conn).await?;
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let links: Vec<(i64, Vec<String>)> = links.into_iter().map(|(account, number)| (account, words_of(&number))).collect();
    let lines: Vec<(i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.id, t.bank_account_id, t.description FROM bank_transactions t WHERE t.company_id = ?1 AND t.kind IN ('sale','refund','adjustment') AND {OPEN}"
    )))
    .bind(company_id)
    .fetch_all(conn)
    .await?;
    let named = |account: i64, text: &str| {
        let words = words_of(text);
        links.iter().any(|(of, number)| *of == account && names_number(&words, number))
    };
    Ok(lines.into_iter().filter(|(_, account, text)| named(*account, text)).map(|(id, ..)| id).collect())
}

/// Books the deposits that pay one invoice beyond doubt. Returns how many. One whose payment somebody turned down
/// is not tried again, and one in a locked period is left for the owner.
pub(crate) async fn settle_deposits(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<i64> {
    let system = Actor { token_id: SYSTEM_TOKEN_ID, role: Role::System, label: "Skutrix Books".into(), job_id: None };
    let locked = locked_through(conn, company_id).await?;
    let mut booked = 0;
    let mut settled: Vec<i64> = Vec::new();
    for (line_id, found) in judged(conn, company_id).await? {
        // Two deposits for one invoice: the first pays it, and the second is somebody's to look at.
        let Deposit::Pays(invoice_id) = found else { continue };
        if settled.contains(&invoice_id) {
            continue;
        }
        let refused: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM proposals WHERE bank_transaction_id = ?1 AND status IN ('rejected','withdrawn') AND json_extract(payload, '$.customer_payment') IS NOT NULL LIMIT 1",
        )
        .bind(line_id)
        .fetch_optional(&mut *conn)
        .await?;
        let line = bank_line(conn, company_id, line_id).await?;
        if refused.is_some() || locked.as_deref().is_some_and(|lock| line.date.to_string().as_str() <= lock) {
            continue;
        }
        let paid = allocate(conn, company_id, line.amount_cents, None, &[PaidInvoice { invoice_id, amount_cents: line.amount_cents }], false).await?;
        let reason = format!("The bank's words name {} and the amount is what was still owed on {}. No other open invoice fits.", paid.customer, paid.numbers);
        book_deposit(conn, &system, company_id, &line, &paid, "", &reason).await?;
        settled.push(invoice_id);
        booked += 1;
    }
    Ok(booked)
}

/// Deposits not in the books yet that may be for this invoice, the likeliest first.
pub(crate) async fn deposits_for(conn: &mut SqliteConnection, company_id: i64, invoice: &InvoiceRow) -> StoreResult<Vec<InvoiceDeposit>> {
    let Some(open) = awaited(conn, company_id).await?.into_iter().find(|a| a.invoice.id == invoice.id) else { return Ok(Vec::new()) };
    let mut found: Vec<InvoiceDeposit> = incoming(conn, company_id)
        .await?
        .into_iter()
        .filter_map(|line| {
            let from_bank = line.feed == Feed::Bank.as_str();
            let seen = if from_bank { open.seen_in(&line.words()) } else { open.paid_by(&line)? };
            let why = why(&seen, line.amount_cents);
            let fits = match why {
                "other" => false,
                "amount" => from_bank && line.posted_date >= invoice.issue_date,
                _ => true,
            };
            fits.then_some(InvoiceDeposit { bank_transaction_id: line.id, bank_account: line.bank_account, posted_date: line.posted_date, amount_cents: line.amount_cents, description: line.description, why })
        })
        .collect();
    found.sort_by_key(|d| (["number", "name", "amount"].iter().position(|w| *w == d.why), d.amount_cents != invoice.owed_cents(), std::cmp::Reverse(d.posted_date.clone())));
    Ok(found)
}

/// Payments that count, newest first.
pub(crate) async fn payments_where(conn: &mut SqliteConnection, company_id: i64, narrow: &str, value: i64) -> StoreResult<Vec<InvoicePayment>> {
    let mut payments: Vec<InvoicePayment> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT p.id, p.customer_id, p.kind, e.entry_date AS date, p.amount_cents, p.note, p.entry_id, e.seq, e.bank_transaction_id IS NOT NULL AS from_bank, t.label AS recorded_by
         FROM counted_payments p JOIN journal_entries e ON e.id = p.entry_id JOIN api_tokens t ON t.id = p.recorded_by
         WHERE p.company_id = ?1 AND {narrow} ORDER BY e.entry_date DESC, p.id DESC"
    )))
    .bind(company_id)
    .bind(value)
    .fetch_all(&mut *conn)
    .await?;
    for payment in &mut payments {
        payment.invoices = sqlx::query_as("SELECT a.invoice_id, i.number, a.amount_cents FROM payment_applications a JOIN invoices i ON i.id = a.invoice_id WHERE a.payment_id = ?1 ORDER BY i.seq")
            .bind(payment.id)
            .fetch_all(&mut *conn)
            .await?;
    }
    Ok(payments)
}

impl Store {
    pub async fn customer_payments(&self, company_id: i64, customer_id: i64) -> StoreResult<Vec<InvoicePayment>> {
        self.customer(company_id, customer_id).await?;
        payments_where(&mut *self.pool.acquire().await?, company_id, "p.customer_id = ?2", customer_id).await
    }

    /// Records money a customer paid. The owner does this directly; an assistant uses `propose_invoice_payment`.
    pub async fn record_invoice_payment(&self, actor: &Actor, company_id: i64, draft: &PaymentDraft) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        let note = block(&draft.note, 500, "the note")?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        if let Some(line) = draft.bank_transaction_id {
            let line = bank_line(&mut tx, company_id, line).await?;
            let paid = allocate(&mut tx, company_id, line.amount_cents, draft.customer_id, &draft.invoices, true).await?;
            book_deposit(&mut tx, actor, company_id, &line, &paid, &note, "Recorded by the owner as a customer's payment.").await?;
        } else {
            let (Some(date), Some(amount), Some(account)) = (draft.date, draft.amount_cents, draft.account_id) else {
                return invalid("say when it was paid, how much, and where the money went");
            };
            account_of_kind(&mut tx, company_id, account, &["asset"]).await?;
            let paid = allocate(&mut tx, company_id, amount, draft.customer_id, &draft.invoices, true).await?;
            if paid.credits.iter().any(|p| p.account_id == account) {
                return invalid("choose where the money went; this account only says what customers still owe");
            }
            let entry = post_entry(&mut tx, company_id, &paid.entry(date, account, &note), None, None, actor.token_id).await?;
            paid.record(&mut tx, company_id, "received", &note, entry, actor.token_id).await?;
            // The bank may have shown this money already.
            crate::reconcile::auto_match_company(&mut tx, company_id).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Proposes that a deposit pays these invoices. The entry is worked out here and again when it is approved.
    pub async fn propose_invoice_payment(&self, actor: &Actor, company_id: i64, bank_transaction_id: i64, customer_id: Option<i64>, invoices: &[PaidInvoice], rationale: &str) -> StoreResult<ProposalDetail> {
        ensure(actor, Action::Propose)?;
        let payload = {
            let mut conn = self.pool.acquire().await?;
            let line = bank_line(&mut conn, company_id, bank_transaction_id).await?;
            let paid = allocate(&mut conn, company_id, line.amount_cents, customer_id, invoices, false).await?;
            payload(&paid.entry(line.date, line.ledger_account_id, ""), &paid)
        };
        self.propose(actor, company_id, ProposalKind::JournalEntry, payload, rationale, Some(bank_transaction_id)).await
    }

    /// Uses what a customer paid too much on their invoices.
    pub async fn use_customer_credit(&self, actor: &Actor, company_id: i64, customer_id: i64, given: &CreditUse) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        let amount = given.invoices.iter().map(|p| p.amount_cents).sum();
        ensure_credit(&mut tx, customer_id, amount).await?;
        let paid = allocate(&mut tx, company_id, amount, Some(customer_id), &given.invoices, true).await?;
        let credits = account_for(&mut tx, company_id, Uses::Credits, true).await?;
        let mut draft = paid.entry(given.date, credits, "");
        draft.memo = format!("Credit of {} used for {}", paid.customer, paid.numbers);
        let entry = post_entry(&mut tx, company_id, &draft, None, None, actor.token_id).await?;
        paid.record(&mut tx, company_id, "credit", "", entry, actor.token_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Records that a customer got back what they had paid too much. The money itself is sent at the bank.
    pub async fn refund_customer(&self, actor: &Actor, company_id: i64, customer_id: i64, refund: &RefundDraft) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let customer = self.customer(company_id, customer_id).await?.name;
        let note = block(&refund.note, 500, "the note")?;
        if refund.amount_cents <= 0 {
            return invalid("the amount has to be more than zero");
        }
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        ensure_credit(&mut tx, customer_id, refund.amount_cents).await?;
        account_of_kind(&mut tx, company_id, refund.account_id, &["asset"]).await?;
        let credits = account_for(&mut tx, company_id, Uses::Credits, true).await?;
        let line = |account_id: i64, amount_cents: i64| LineDraft { account_id, amount_cents, memo: String::new() };
        let draft = EntryDraft {
            entry_date: refund.date,
            memo: format!("Paid back to {customer}{}{note}", if note.is_empty() { "" } else { ": " }),
            lines: vec![line(credits, refund.amount_cents), line(refund.account_id, -refund.amount_cents)],
        };
        let entry = post_entry(&mut tx, company_id, &draft, None, None, actor.token_id).await?;
        let paid = Allocation { customer_id, customer, invoices: Vec::new(), credits: vec![Part { account_id: credits, cents: refund.amount_cents }], numbers: String::new() };
        paid.record(&mut tx, company_id, "refund", &note, entry, actor.token_id).await?;
        crate::reconcile::auto_match_company(&mut tx, company_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Puts a recorded payment right: to other invoices, to another account, or off the books. Money that a bank line
    /// shows was received, so such a payment is only ever moved.
    pub async fn change_invoice_payment(&self, actor: &Actor, company_id: i64, id: i64, change: &PaymentChange) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        let reason = block(&change.reason, 500, "the reason")?;
        if reason.is_empty() {
            return invalid("say what was wrong; the reason is kept with the correction");
        }
        if change.invoices.is_some() && change.account_id.is_some() {
            return invalid("choose either invoices or an account");
        }
        let today = chrono::Local::now().date_naive();
        let payment = payments_where(&mut *self.pool.acquire().await?, company_id, "p.id = ?2", id).await?.pop();
        let Some(payment) = payment else { return not_found(format!("payment {id}")) };
        let original = self.journal_entry(payment.entry_id).await?;
        let before: Vec<i64> = payment.invoices.iter().map(|a| a.invoice_id).collect();

        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        if change.invoices.is_none() && change.account_id.is_none() {
            if payment.from_bank {
                return invalid("the bank shows this money, so it stays in the books; choose what it was for instead");
            }
            crate::reconcile::unlink_entry(&mut tx, actor, payment.entry_id).await?;
            cancel_entry(&mut tx, actor, company_id, payment.entry_id, today, &reason).await?;
        } else {
            if payment.kind != "received" {
                return invalid("credit that was used and money that was paid back can only be taken off, and then recorded again");
            }
            let date = parse_day(&payment.date)?;
            // The account the money went to is the only one the entry debits.
            let Some(received_in) = original.lines.iter().find(|l| l.amount_cents > 0).map(|l| l.account_id) else { return invalid("this payment's entry has no account that took the money") };
            reverse_for_correction(&mut tx, actor, &original, &reason).await?;
            // From here on the old payment no longer counts, so its invoices are open again.
            if let Some(account) = change.account_id {
                account_of_kind(&mut tx, company_id, account, &["asset", "liability", "equity", "income", "expense"]).await?;
                if account == received_in {
                    return invalid("choose another account than the one the money went to");
                }
                let draft = EntryDraft {
                    entry_date: date,
                    memo: original.memo.clone(),
                    lines: entry_lines(&[Part { account_id: received_in, cents: payment.amount_cents }, Part { account_id: account, cents: -payment.amount_cents }]),
                };
                post_correction(&mut tx, actor, &original, &draft).await?;
            } else {
                let invoices = change.invoices.as_deref().unwrap_or_default();
                let customer = if invoices.is_empty() { Some(payment.customer_id) } else { None };
                let paid = allocate(&mut tx, company_id, payment.amount_cents, customer, invoices, true).await?;
                let entry = post_correction(&mut tx, actor, &original, &paid.entry(date, received_in, &payment.note)).await?;
                paid.record(&mut tx, company_id, "received", &payment.note, entry, actor.token_id).await?;
            }
        }
        ensure_sound(&mut tx, company_id, &before, payment.customer_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The open invoices a deposit could be for, the likeliest first.
    pub async fn invoices_for_deposit(&self, company_id: i64, bank_transaction_id: i64, today: NaiveDate) -> StoreResult<Vec<InvoiceForDeposit>> {
        let Some(line) = self.bank_transaction(company_id, bank_transaction_id).await? else { return not_found(format!("bank transaction {bank_transaction_id}")) };
        if line.amount_cents <= 0 {
            return Ok(Vec::new());
        }
        let words = words_of(&format!("{} {}", line.description, line.details.as_deref().unwrap_or_default()));
        let mut found = Vec::new();
        for open in awaited(&mut *self.pool.acquire().await?, company_id).await? {
            found.push(InvoiceForDeposit { why: why(&open.seen_in(&words), line.amount_cents), invoice: open.invoice.listed(today)? });
        }
        found.sort_by_key(|f| (["number", "name", "amount", "other"].iter().position(|w| *w == f.why), f.invoice.owed_cents != line.amount_cents, f.invoice.due_date.clone()));
        Ok(found)
    }

    /// What customers owe, how late it is, and whether the ledger says the same.
    pub async fn owed(&self, company_id: i64, today: NaiveDate) -> StoreResult<Owed> {
        self.company(company_id).await?;
        let mut conn = self.pool.acquire().await?;
        let rows = invoice_rows(&mut conn, company_id, "i.issued_at IS NOT NULL AND i.voided_at IS NULL AND ?2 IS NULL", None).await?;
        let credits: Vec<(i64, String, i64)> =
            sqlx::query_as("SELECT c.id, c.name, k.credit_cents FROM customers c JOIN customer_credits k ON k.customer_id = c.id WHERE c.company_id = ?1 ORDER BY c.name").bind(company_id).fetch_all(&mut *conn).await?;
        let mut all = Aging::default();
        let mut customers = Vec::new();
        for (customer_id, customer, credit_cents) in credits {
            let mut aging = Aging::default();
            let mut owed_cents = 0;
            for invoice in rows.iter().filter(|r| r.customer_id == customer_id) {
                let due = parse_day(&invoice.due_date)?;
                aging.add(due, today, invoice.owed_cents());
                all.add(due, today, invoice.owed_cents());
                owed_cents += invoice.owed_cents();
            }
            if owed_cents != 0 || credit_cents != 0 {
                customers.push(OwedBy { customer_id, customer, owed_cents, overdue_cents: aging.overdue_cents(), aging, credit_cents });
            }
        }
        let accounts: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT a.id, a.code || ' ' || a.name, COALESCE((SELECT SUM(l.amount_cents) FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id WHERE l.account_id = a.id AND e.posted = 1), 0)
             FROM accounts a WHERE a.id IN (SELECT receivable_account_id FROM invoices WHERE company_id = ?1) ORDER BY a.code",
        )
        .bind(company_id)
        .fetch_all(&mut *conn)
        .await?;
        let receivable = accounts
            .into_iter()
            .map(|(account_id, account, ledger_cents)| {
                let invoices_cents = rows.iter().filter(|r| r.receivable_account_id == Some(account_id)).map(InvoiceRow::owed_cents).sum();
                ReceivableCheck { account_id, account, ledger_cents, invoices_cents, difference_cents: ledger_cents - invoices_cents }
            })
            .collect();
        Ok(Owed { total_cents: customers.iter().map(|c| c.owed_cents).sum(), overdue_cents: all.overdue_cents(), aging: all, customers, receivable })
    }
}

async fn ensure_credit(conn: &mut SqliteConnection, customer_id: i64, amount_cents: i64) -> StoreResult<()> {
    let credit: Option<i64> = sqlx::query_scalar("SELECT credit_cents FROM customer_credits WHERE customer_id = ?1").bind(customer_id).fetch_optional(conn).await?;
    match credit {
        None => not_found(format!("customer {customer_id}")),
        Some(credit) if credit < amount_cents => Err(StoreError::Conflict(format!("the customer has ${} of credit, not ${}", format_cents(credit), format_cents(amount_cents)))),
        Some(_) => Ok(()),
    }
}
