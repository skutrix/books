//! What an invoice comes to, how a payment is divided over what was sold, and which invoice a deposit pays.
//!
//! An invoice is booked to one or more accounts: income for what was sold, and a liability for the sales tax in it.
//! Those amounts are its parts. Books kept on the accrual basis book them all when the invoice is issued. Books kept
//! on the cash basis book each part as it is paid, so a partial payment has to be divided over the parts.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::money::format_cents;
use crate::platforms::AccountNeed;
use crate::{invalid, text_enum, AccountType, CoreResult};

/// A quantity of one.
pub const ONE: i64 = 1000;
/// A tax rate of 100%, in parts per million.
pub const WHOLE: i64 = 1_000_000;
pub const MAX_LINES: usize = 200;
/// A hundred million dollars. Far above any invoice here, and far below where cents would overflow.
const MAX_CENTS: i64 = 10_000_000_000;

const fn need(label: &'static str, help: &'static str, kind: &'static [AccountType], new_name: &'static str, code_from: i64, like: &'static [&'static [&'static str]]) -> AccountNeed {
    AccountNeed { label, help, kinds: kind, new_name, code_from, like }
}

pub const RECEIVABLE: AccountNeed = need(
    "Unpaid invoices",
    "What customers owe you. Used only when the books count income as it is invoiced.",
    &[AccountType::Asset],
    "Accounts Receivable",
    1100,
    &[&["accounts receivable"], &["trade receivable"]],
);
pub const INVOICE_SALES: AccountNeed =
    need("Sales", "Income from invoice lines that name no account of their own.", &[AccountType::Income], "Sales - Invoices", 4030, &[&["sales", "invoice"]]);
pub const CUSTOMER_CREDITS: AccountNeed = need(
    "Customer credits",
    "Money customers paid beyond their invoices. It is theirs until it pays another invoice or goes back.",
    &[AccountType::Liability],
    "Customer credits",
    2200,
    &[&["customer", "credit"], &["customer", "deposit"]],
);

text_enum!(
    /// Where an invoice stands. Worked out from what happened to it, never stored.
    InvoiceState {
        Draft => "draft",
        Unpaid => "unpaid",
        PartPaid => "part_paid",
        Paid => "paid",
        /// Nothing is owed, because it was credited and not because it was paid.
        Credited => "credited",
        Void => "void",
    }
);

/// `paid` and `credited` are what came off the total so far.
pub fn state_of(issued: bool, void: bool, total: i64, paid: i64, credited: i64) -> InvoiceState {
    match total - paid - credited {
        _ if !issued => InvoiceState::Draft,
        _ if void => InvoiceState::Void,
        owed if owed <= 0 && paid > 0 => InvoiceState::Paid,
        owed if owed <= 0 => InvoiceState::Credited,
        _ if paid > 0 => InvoiceState::PartPaid,
        _ => InvoiceState::Unpaid,
    }
}

/// How late what is owed is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Aging {
    pub not_due_cents: i64,
    pub days_1_30_cents: i64,
    pub days_31_60_cents: i64,
    pub days_61_90_cents: i64,
    pub over_90_cents: i64,
}

impl Aging {
    pub fn add(&mut self, due: NaiveDate, today: NaiveDate, owed_cents: i64) {
        let slot = match (today - due).num_days() {
            ..=0 => &mut self.not_due_cents,
            1..=30 => &mut self.days_1_30_cents,
            31..=60 => &mut self.days_31_60_cents,
            61..=90 => &mut self.days_61_90_cents,
            _ => &mut self.over_90_cents,
        };
        *slot += owed_cents;
    }

    pub fn overdue_cents(&self) -> i64 {
        self.days_1_30_cents + self.days_31_60_cents + self.days_61_90_cents + self.over_90_cents
    }
}

/// `amount × by ÷ per`, rounded to the nearest cent, away from zero at a half.
fn scaled(amount: i64, by: i64, per: i64) -> i64 {
    let product = amount as i128 * by as i128;
    let half = per as i128 / 2;
    ((product + product.signum() * half) / per as i128) as i64
}

/// A tax as it applies to a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tax {
    pub name: String,
    /// Parts per million: 88750 is 8.875%.
    pub rate_ppm: i64,
}

impl Tax {
    pub fn validate(&self) -> CoreResult<()> {
        if self.name.trim().is_empty() || self.name.chars().count() > 60 {
            return invalid("a tax rate needs a name of at most 60 characters, such as the state it is for");
        }
        if !(1..=WHOLE).contains(&self.rate_ppm) {
            return invalid("a tax rate is more than 0% and at most 100%");
        }
        Ok(())
    }
}

/// A line with everything that decides its amount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PricedLine {
    /// Thousandths: 1500 is one and a half.
    pub quantity: i64,
    pub unit_price_cents: i64,
    pub account_id: i64,
    pub tax: Option<Tax>,
}

impl PricedLine {
    pub fn amount(&self) -> i64 {
        scaled(self.unit_price_cents, self.quantity, ONE)
    }
}

/// One rate's tax on all the lines it applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxTotal {
    pub name: String,
    pub rate_ppm: i64,
    pub base_cents: i64,
    pub tax_cents: i64,
}

/// An amount booked to an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub account_id: i64,
    pub cents: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totals {
    pub net_cents: i64,
    pub tax_cents: i64,
    pub total_cents: i64,
    pub taxes: Vec<TaxTotal>,
    pub parts: Vec<Part>,
}

fn add_part(parts: &mut Vec<Part>, account_id: i64, cents: i64) {
    match parts.iter_mut().find(|p| p.account_id == account_id) {
        Some(part) => part.cents += cents,
        None => parts.push(Part { account_id, cents }),
    }
}

/// `parts` with the parts of `other` taken `times` over, in the order they first appear.
pub fn combine(parts: &[Part], other: &[Part], times: i64) -> Vec<Part> {
    let mut all = parts.to_vec();
    for part in other {
        add_part(&mut all, part.account_id, part.cents * times);
    }
    all
}

pub fn sum(parts: &[Part]) -> i64 {
    parts.iter().map(|p| p.cents).sum()
}

fn base_of(amounts: &[(i64, Option<&Tax>)]) -> Vec<TaxTotal> {
    let mut taxes: Vec<TaxTotal> = Vec::new();
    for (amount, tax) in amounts {
        let Some(tax) = tax else { continue };
        match taxes.iter_mut().find(|t| t.name == tax.name && t.rate_ppm == tax.rate_ppm) {
            Some(total) => total.base_cents += amount,
            None => taxes.push(TaxTotal { name: tax.name.clone(), rate_ppm: tax.rate_ppm, base_cents: *amount, tax_cents: 0 }),
        }
    }
    taxes
}

/// What the lines come to. Tax is worked out once for each rate, on the sum of its lines, and is added to the prices.
/// A line may be negative, as a discount is, but no account and no rate may end up below zero.
pub fn totals(lines: &[PricedLine], tax_account: i64) -> CoreResult<Totals> {
    if lines.is_empty() || lines.len() > MAX_LINES {
        return invalid(format!("an invoice has between 1 and {MAX_LINES} lines"));
    }
    let mut parts = Vec::new();
    let mut amounts = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.quantity <= 0 || line.quantity > MAX_CENTS {
            return invalid(format!("line {} needs a quantity above zero", i + 1));
        }
        if line.unit_price_cents.abs() > MAX_CENTS || line.amount().abs() > MAX_CENTS {
            return invalid(format!("line {} is too large for an invoice", i + 1));
        }
        add_part(&mut parts, line.account_id, line.amount());
        amounts.push((line.amount(), line.tax.as_ref()));
    }
    let mut taxes = base_of(&amounts);
    for tax in &mut taxes {
        if tax.base_cents < 0 {
            return invalid(format!("the lines taxed with {} come to less than zero; a discount cannot be more than what it is taken off", tax.name));
        }
        tax.tax_cents = scaled(tax.base_cents, tax.rate_ppm, WHOLE);
    }
    if parts.iter().any(|p| p.cents < 0) {
        return invalid("the lines booked to one account come to less than zero; book a discount to the same account as what it is taken off");
    }
    let net_cents: i64 = amounts.iter().map(|a| a.0).sum();
    let tax_cents: i64 = taxes.iter().map(|t| t.tax_cents).sum();
    if tax_cents > 0 {
        add_part(&mut parts, tax_account, tax_cents);
    }
    parts.retain(|p| p.cents != 0);
    let total_cents = net_cents + tax_cents;
    if total_cents <= 0 || total_cents > MAX_CENTS {
        return invalid(format!("the invoice comes to ${}; it has to be more than zero and at most ${}", format_cents(total_cents), format_cents(MAX_CENTS)));
    }
    Ok(Totals { net_cents, tax_cents, total_cents, taxes, parts })
}

/// An invoice line as a credit note sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoicedLine {
    pub amount_cents: i64,
    pub account_id: i64,
    pub tax: Option<Tax>,
    /// Taken off by earlier credit notes, before tax.
    pub credited_cents: i64,
    /// Taken off by this one, before tax.
    pub credit_cents: i64,
}

/// What a credit note comes to. Its tax is what the invoice's tax falls by, so that crediting everything in steps
/// takes off exactly the tax that was charged. `charged` are the invoice's taxes, `returned` what earlier credit
/// notes took off each, and `left` the invoice's parts less earlier credit notes.
pub fn credit_totals(lines: &[InvoicedLine], charged: &[TaxTotal], returned: &[TaxTotal], left: &[Part], tax_account: i64) -> CoreResult<Totals> {
    let mut parts = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let remaining = line.amount_cents - line.credited_cents;
        if line.credit_cents != 0 && (line.credit_cents.signum() != line.amount_cents.signum() || line.credit_cents.abs() > remaining.abs()) {
            return invalid(format!("line {} can be credited for at most ${}, which is what is left of it", i + 1, format_cents(remaining)));
        }
        add_part(&mut parts, line.account_id, line.credit_cents);
    }
    let mut taxes = base_of(&lines.iter().map(|l| (l.credit_cents, l.tax.as_ref())).collect::<Vec<_>>());
    for tax in &mut taxes {
        let of = |all: &[TaxTotal]| all.iter().filter(|t| t.name == tax.name && t.rate_ppm == tax.rate_ppm).fold((0, 0), |(base, cents), t| (base + t.base_cents, cents + t.tax_cents));
        let ((base, charged), (credited, before)) = (of(charged), of(returned));
        let remaining = base - credited - tax.base_cents;
        if remaining < 0 {
            return invalid(format!("this would leave less than zero to tax with {}; credit the discount on these lines too", tax.name));
        }
        tax.tax_cents = charged - before - scaled(remaining, tax.rate_ppm, WHOLE);
    }
    taxes.retain(|t| t.base_cents != 0 || t.tax_cents != 0);
    let net_cents: i64 = lines.iter().map(|l| l.credit_cents).sum();
    let tax_cents: i64 = taxes.iter().map(|t| t.tax_cents).sum();
    add_part(&mut parts, tax_account, tax_cents);
    parts.retain(|p| p.cents != 0);
    if net_cents + tax_cents <= 0 {
        return invalid("a credit note has to take something off the invoice");
    }
    if combine(left, &parts, -1).iter().any(|p| p.cents < 0) {
        return invalid("this takes more off one account than the invoice booked to it; credit the discount on these lines too");
    }
    Ok(Totals { net_cents, tax_cents, total_cents: net_cents + tax_cents, taxes, parts })
}

/// Divides `cents` over `room` in proportion, each part to a whole cent and never more than its room. The cents that
/// rounding leaves over go to the parts that lost most by it.
pub fn divide(cents: i64, room: &[Part]) -> CoreResult<Vec<Part>> {
    let total = sum(room);
    if cents < 0 || cents > total || room.iter().any(|p| p.cents < 0) {
        return invalid(format!("${} cannot be divided over ${}", format_cents(cents), format_cents(total)));
    }
    if cents == 0 {
        return Ok(Vec::new());
    }
    let exact: Vec<i128> = room.iter().map(|p| p.cents as i128 * cents as i128).collect();
    let mut shares: Vec<Part> = room.iter().zip(&exact).map(|(p, e)| Part { account_id: p.account_id, cents: (e / total as i128) as i64 }).collect();
    let mut order: Vec<usize> = (0..room.len()).collect();
    order.sort_by_key(|i| (std::cmp::Reverse(exact[*i] % total as i128), *i));
    let over = cents - sum(&shares);
    for i in order.into_iter().take(over as usize) {
        shares[i].cents += 1;
    }
    shares.retain(|p| p.cents != 0);
    Ok(shares)
}

/// What a credit note changes in books that count income as it is paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reallocation {
    /// By how much what was booked for each account changes. Together with `excess_cents` this comes to zero.
    pub change: Vec<Part>,
    /// Paid for what is now credited, so it is the customer's again.
    pub excess_cents: i64,
}

/// `booked` is what payments booked for each account so far, and `left` the invoice's parts after the credit note.
pub fn reallocate(booked: &[Part], left: &[Part]) -> CoreResult<Reallocation> {
    let held = |account: i64| left.iter().find(|p| p.account_id == account).map_or(0, |p| p.cents);
    let kept: Vec<Part> = booked.iter().map(|p| Part { account_id: p.account_id, cents: p.cents.min(held(p.account_id)) }).collect();
    let loose = sum(booked) - sum(&kept);
    let room = combine(left, &kept, -1);
    let moved = loose.min(sum(&room));
    let mut change = combine(&combine(&kept, &divide(moved, &room)?, 1), booked, -1);
    change.retain(|p| p.cents != 0);
    Ok(Reallocation { change, excess_cents: loose - moved })
}

/// An open invoice that a deposit could pay, and how the bank's words point to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenInvoice {
    pub id: i64,
    pub owed_cents: i64,
    /// The bank's words hold its number.
    pub by_number: bool,
    /// The bank's words hold its customer's name.
    pub by_name: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deposit {
    /// It pays this invoice in full, and no other fits.
    Pays(i64),
    /// It names a customer who owes something, but not plainly for what. Someone has to say.
    Unclear,
    /// Nothing but perhaps an amount points to an invoice.
    Unrelated,
}

pub fn deposit(amount_cents: i64, open: &[OpenInvoice]) -> Deposit {
    let exact = |named: fn(&OpenInvoice) -> bool| open.iter().filter(|o| named(o) && o.owed_cents == amount_cents).map(|o| o.id).collect::<Vec<_>>();
    if !open.iter().any(|o| o.by_number || o.by_name) {
        return Deposit::Unrelated;
    }
    // A number says more than a name, so an invoice that is named by it and does not fit leaves the deposit unclear.
    let fitting = if open.iter().any(|o| o.by_number) { exact(|o| o.by_number) } else { exact(|o| o.by_name) };
    match fitting.as_slice() {
        [one] => Deposit::Pays(*one),
        _ => Deposit::Unclear,
    }
}

/// An email to a customer. The owner reads it, and may change it, before it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Letter {
    pub subject: String,
    pub body: String,
}

/// How an email offers to pay online. `pay` is the payment service and the link.
pub fn pay_line((service, url): (&str, &str)) -> String {
    format!("You can pay online with {service}, by card:\n{url}")
}

/// The email an invoice goes out with, or a reminder when it was sent before and is late. `owed` is the amount as it is
/// shown, or none when everything is paid.
pub fn letter(number: &str, company: &str, owed: Option<&str>, due: NaiveDate, today: NaiveDate, sent_before: bool, pay: Option<(&str, &str)>) -> Letter {
    let day = due.format("%B %-d, %Y");
    let (subject, about) = match owed {
        None => (format!("Invoice {number} from {company}"), format!("Attached is invoice {number}. It is paid, thank you.")),
        Some(owed) if sent_before && due < today => (format!("Reminder: invoice {number} from {company}"), format!("Invoice {number} was due on {day}, and {owed} is still open. It is attached again. If you have paid already, please ignore this message.")),
        Some(owed) => (format!("Invoice {number} from {company}"), format!("Attached is invoice {number}. {owed} is due by {day}.")),
    };
    let online = pay.map(|pay| format!("{}\n\n", pay_line(pay))).unwrap_or_default();
    Letter { subject, body: format!("Hello,\n\n{about}\n\n{online}Thank you,\n{company}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const TAX: i64 = 99;

    fn state_tax(rate_ppm: i64) -> Option<Tax> {
        Some(Tax { name: "State".into(), rate_ppm })
    }
    fn line(quantity: i64, unit_price_cents: i64, account_id: i64, tax: Option<Tax>) -> PricedLine {
        PricedLine { quantity, unit_price_cents, account_id, tax }
    }
    fn part(account_id: i64, cents: i64) -> Part {
        Part { account_id, cents }
    }

    #[test]
    fn a_letter_becomes_a_reminder_only_when_the_invoice_was_sent_and_is_late() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        let write = |today, sent, owed| letter("INV-1001", "Acme Inc", owed, day(15), today, sent, Some(("Stripe", "https://pay.example.com/1")));
        let first = write(day(20), false, Some("$500.00"));
        assert_eq!(first.subject, "Invoice INV-1001 from Acme Inc");
        assert!(first.body.contains("$500.00 is due by March 15, 2026") && first.body.contains("pay online with Stripe, by card:\nhttps://pay.example.com/1\n"), "{}", first.body);
        assert!(!write(day(15), true, Some("$500.00")).subject.contains("Reminder"));
        assert!(write(day(16), true, Some("$500.00")).subject.starts_with("Reminder"));
        assert!(write(day(16), true, None).body.contains("It is paid"));
    }

    #[test]
    fn a_line_is_its_quantity_times_its_price_to_the_nearest_cent() {
        assert_eq!(line(1500, 10_000, 1, None).amount(), 15_000);
        assert_eq!(line(333, 1_000, 1, None).amount(), 333);
        assert_eq!(line(500, 1, 1, None).amount(), 1);
        assert_eq!(line(500, -1, 1, None).amount(), -1);
    }

    #[test]
    fn tax_is_worked_out_once_for_each_rate() {
        // Each line's own tax would round to 1 cent, 3 in all. On their sum it is 2.
        let lines = [line(ONE, 10, 1, state_tax(88_750)), line(ONE, 10, 1, state_tax(88_750)), line(ONE, 7, 2, state_tax(88_750)), line(ONE, 100, 2, None)];
        let t = totals(&lines, TAX).unwrap();
        assert_eq!((t.net_cents, t.tax_cents, t.total_cents), (127, 2, 129));
        assert_eq!(t.parts, [part(1, 20), part(2, 107), part(TAX, 2)]);
        assert_eq!(t.taxes[0].base_cents, 27);
    }

    #[test]
    fn a_discount_comes_off_its_own_account_and_never_below_zero() {
        let t = totals(&[line(ONE, 10_000, 1, state_tax(100_000)), line(ONE, -1_000, 1, state_tax(100_000))], TAX).unwrap();
        assert_eq!((t.net_cents, t.tax_cents), (9_000, 900));
        assert!(totals(&[line(ONE, 10_000, 1, None), line(ONE, -1_000, 2, None)], TAX).is_err());
        assert!(totals(&[line(ONE, 10_000, 1, None), line(ONE, -1_000, 1, state_tax(100_000))], TAX).is_err());
        assert!(totals(&[line(ONE, 1_000, 1, None), line(ONE, -1_000, 1, None)], TAX).is_err());
    }

    #[test]
    fn an_invoice_without_lines_quantity_or_sense_is_refused() {
        assert!(totals(&[], TAX).is_err());
        assert!(totals(&[line(0, 100, 1, None)], TAX).is_err());
        assert!(totals(&[line(-ONE, 100, 1, None)], TAX).is_err());
        assert!(totals(&[line(i64::MAX, i64::MAX, 1, None)], TAX).is_err());
        assert!(totals(&[line(ONE, 0, 1, None)], TAX).is_err());
        assert!(Tax { name: " ".into(), rate_ppm: 1 }.validate().is_err());
        assert!(Tax { name: "State".into(), rate_ppm: 0 }.validate().is_err() && Tax { name: "State".into(), rate_ppm: WHOLE + 1 }.validate().is_err());
    }

    fn invoiced(amount_cents: i64, account_id: i64, tax: Option<Tax>, credited_cents: i64, credit_cents: i64) -> InvoicedLine {
        InvoicedLine { amount_cents, account_id, tax, credited_cents, credit_cents }
    }

    #[test]
    fn crediting_in_steps_returns_exactly_the_tax_that_was_charged() {
        let charged = totals(&[line(ONE, 105, 1, state_tax(88_750))], TAX).unwrap();
        let (mut returned, mut left, mut credited, mut tax) = (Vec::new(), charged.parts.clone(), 0, 0);
        for credit in [35, 35, 35] {
            let note = credit_totals(&[invoiced(105, 1, state_tax(88_750), credited, credit)], &charged.taxes, &returned, &left, TAX).unwrap();
            credited += credit;
            tax += note.tax_cents;
            returned.extend(note.taxes);
            left = combine(&left, &note.parts, -1);
        }
        assert_eq!((tax, sum(&left)), (charged.tax_cents, 0));
    }

    #[test]
    fn a_credit_note_takes_off_no_more_than_is_left() {
        let of = |credited, credit| credit_totals(&[invoiced(1_000, 1, None, credited, credit)], &[], &[], &[part(1, 1_000 - credited)], TAX);
        assert_eq!(of(400, 600).unwrap().total_cents, 600);
        for (credited, credit) in [(400, 601), (0, -1), (0, 0), (1_000, 1)] {
            assert!(of(credited, credit).is_err(), "{credited} {credit}");
        }
        // The line in full, but not the discount that was taken off it.
        let lines = [invoiced(1_000, 1, None, 0, 1_000), invoiced(-100, 1, None, 0, 0)];
        assert!(credit_totals(&lines, &[], &[], &[part(1, 900)], TAX).is_err());
    }

    #[test]
    fn a_partial_payment_is_divided_over_income_and_tax() {
        assert_eq!(divide(5_000, &[part(1, 10_000), part(TAX, 888)]).unwrap(), [part(1, 4_592), part(TAX, 408)]);
        assert!(divide(101, &[part(1, 100)]).is_err() && divide(-1, &[part(1, 100)]).is_err());
    }

    #[test]
    fn a_credit_note_moves_what_was_paid_for_the_credited_part() {
        // Half of each of two services was paid, and the first one is credited: its half now pays the second.
        let moved = reallocate(&[part(1, 500), part(2, 500)], &[part(2, 1_000)]).unwrap();
        assert_eq!(moved, Reallocation { change: vec![part(1, -500), part(2, 500)], excess_cents: 0 });
        // Everything was paid, so what was paid for the credited one is the customer's.
        let moved = reallocate(&[part(1, 1_000), part(2, 1_000)], &[part(2, 1_000)]).unwrap();
        assert_eq!(moved, Reallocation { change: vec![part(1, -1_000)], excess_cents: 1_000 });
        // Nothing paid, nothing to move.
        assert_eq!(reallocate(&[], &[part(2, 1_000)]).unwrap(), Reallocation { change: vec![], excess_cents: 0 });
    }

    fn open(id: i64, owed_cents: i64, by_number: bool, by_name: bool) -> OpenInvoice {
        OpenInvoice { id, owed_cents, by_number, by_name }
    }

    #[test]
    fn a_deposit_pays_an_invoice_only_when_name_and_amount_leave_one() {
        assert_eq!(deposit(500, &[open(1, 500, false, true), open(2, 700, false, true)]), Deposit::Pays(1));
        assert_eq!(deposit(500, &[open(1, 500, true, true), open(2, 500, false, true)]), Deposit::Pays(1));
        // An amount alone is never enough.
        assert_eq!(deposit(500, &[open(1, 500, false, false)]), Deposit::Unrelated);
        assert_eq!(deposit(500, &[]), Deposit::Unrelated);
        // Two that fit, none that fits, and a number that contradicts the amount.
        assert_eq!(deposit(500, &[open(1, 500, false, true), open(2, 500, false, true)]), Deposit::Unclear);
        assert_eq!(deposit(400, &[open(1, 500, false, true)]), Deposit::Unclear);
        assert_eq!(deposit(500, &[open(1, 700, true, true), open(2, 500, false, true)]), Deposit::Unclear);
    }

    #[test]
    fn an_invoice_stands_where_its_payments_and_credits_leave_it() {
        assert_eq!(state_of(false, false, 100, 0, 0), InvoiceState::Draft);
        assert_eq!(state_of(true, false, 100, 0, 0), InvoiceState::Unpaid);
        assert_eq!(state_of(true, false, 100, 40, 0), InvoiceState::PartPaid);
        assert_eq!(state_of(true, false, 100, 40, 60), InvoiceState::Paid);
        assert_eq!(state_of(true, false, 100, 0, 100), InvoiceState::Credited);
        assert_eq!(state_of(true, true, 100, 0, 0), InvoiceState::Void);
    }

    #[test]
    fn an_invoice_is_late_from_the_day_after_it_is_due() {
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        let mut aging = Aging::default();
        aging.add(day(10), day(10), 1);
        assert_eq!((aging.not_due_cents, aging.overdue_cents()), (1, 0));
        aging.add(day(10), day(11), 2);
        assert_eq!((aging.days_1_30_cents, aging.overdue_cents()), (2, 2));
    }

    fn parts() -> impl Strategy<Value = Vec<Part>> {
        proptest::collection::vec(1i64..1_000_000, 1..6).prop_map(|all| all.into_iter().enumerate().map(|(i, cents)| part(i as i64, cents)).collect())
    }

    proptest! {
        #[test]
        fn payments_in_any_steps_end_at_exactly_the_parts(room in parts(), steps in proptest::collection::vec(1i64..400_000, 0..8)) {
            let mut left = room.clone();
            for step in steps {
                let paid = step.min(sum(&left));
                let shares = divide(paid, &left).unwrap();
                prop_assert_eq!(sum(&shares), paid);
                left = combine(&left, &shares, -1);
                prop_assert!(left.iter().all(|p| p.cents >= 0));
            }
            let rest = divide(sum(&left), &left).unwrap();
            prop_assert!(combine(&left, &rest, -1).iter().all(|p| p.cents == 0));
        }

        #[test]
        fn a_reallocation_balances_and_fits_what_is_left(all in parts(), paid in 0i64..6_000_000, kept in 0i64..=100) {
            let booked = divide(paid.min(sum(&all)), &all).unwrap();
            let left: Vec<Part> = all.iter().map(|p| part(p.account_id, p.cents * ((kept + p.account_id * 37) % 101) / 100)).collect();
            let moved = reallocate(&booked, &left).unwrap();
            prop_assert_eq!(sum(&moved.change) + moved.excess_cents, 0);
            prop_assert!(combine(&left, &combine(&booked, &moved.change, 1), -1).iter().all(|p| p.cents >= 0));
        }
    }
}
