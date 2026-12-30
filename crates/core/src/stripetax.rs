//! How much of a Stripe payment or refund is sales tax the company collected and owes to a state.
//!
//! A balance transaction does not say. The tax is on the invoice or the Checkout Session behind the payment, whether
//! Stripe Tax or a rate the owner entered worked it out. A refund gives back tax in proportion to what is refunded,
//! as Stripe itself counts it, unless a credit note says how much. A payment with neither an invoice nor a Checkout
//! Session has no tax that Stripe can name.

use std::collections::HashMap;

use serde::Deserialize;

use crate::stripeapi::BalanceTransaction;
use crate::stripecsv::kind_of;
use crate::LineKind;

#[derive(Debug, Clone, Deserialize)]
pub struct Tax {
    pub amount: i64,
}

/// `GET /v1/charges/{id}`, with its balance transaction expanded.
#[derive(Debug, Clone, Deserialize)]
pub struct Charge {
    pub amount: i64,
    #[serde(default)]
    pub payment_intent: Option<String>,
    #[serde(default)]
    pub balance_transaction: Option<BalanceTransaction>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Invoice {
    pub id: String,
    pub total: i64,
    #[serde(default)]
    pub total_taxes: Option<Vec<Tax>>,
}

/// `GET /v1/invoice_payments`, with the invoice expanded: what one payment paid of one invoice.
#[derive(Debug, Clone, Deserialize)]
pub struct InvoicePayment {
    pub id: String,
    #[serde(default)]
    pub amount_paid: Option<i64>,
    pub amount_requested: i64,
    pub invoice: Invoice,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TotalDetails {
    #[serde(default)]
    pub amount_tax: i64,
}

/// `GET /v1/checkout/sessions`.
#[derive(Debug, Clone, Deserialize)]
pub struct CheckoutSession {
    pub id: String,
    #[serde(default)]
    pub amount_total: Option<i64>,
    #[serde(default)]
    pub total_details: Option<TotalDetails>,
}

/// `GET /v1/refunds`.
#[derive(Debug, Clone, Deserialize)]
pub struct Refund {
    pub id: String,
    pub amount: i64,
    pub created: i64,
    #[serde(default)]
    pub charge: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreditedRefund {
    #[serde(default)]
    pub refund: Option<String>,
    pub amount_refunded: i64,
}

/// `GET /v1/credit_notes`.
#[derive(Debug, Clone, Deserialize)]
pub struct CreditNote {
    pub id: String,
    pub total: i64,
    #[serde(default)]
    pub total_taxes: Option<Vec<Tax>>,
    #[serde(default)]
    pub refunds: Vec<CreditedRefund>,
    #[serde(default)]
    pub status: Option<String>,
}

fn sum(taxes: &Option<Vec<Tax>>) -> i64 {
    taxes.iter().flatten().map(|t| t.amount).sum()
}

/// The share of `amount` that is tax where `tax` of `whole` is, to the nearest cent and signed like `amount`.
pub fn share(amount: i64, tax: i64, whole: i64) -> i64 {
    if whole <= 0 || tax <= 0 {
        return 0;
    }
    let (product, whole) = (i128::from(amount.abs()) * i128::from(tax.min(whole)), i128::from(whole));
    // Never more than `amount`, so it fits.
    let cents = ((product + whole / 2) / whole) as i64;
    if amount < 0 { -cents } else { cents }
}

/// Whether tax the company collected may be inside a balance transaction: a sale or a refund, unless Stripe withheld
/// the tax to pay it itself. That tax has a line of its own already.
pub fn may_hold_tax(t: &BalanceTransaction) -> bool {
    matches!(kind_of(&t.kind), LineKind::Sale | LineKind::Refund) && t.withheld() == 0
}

/// The tax in a charge, in the charge's own currency.
pub fn in_charge(charge: &Charge, invoices: &[InvoicePayment], session: Option<&CheckoutSession>) -> i64 {
    if charge.balance_transaction.as_ref().is_some_and(|t| t.withheld() != 0) {
        return 0;
    }
    if invoices.is_empty() {
        let Some(session) = session else { return 0 };
        return share(charge.amount, session.total_details.as_ref().map_or(0, |d| d.amount_tax), session.amount_total.unwrap_or(0));
    }
    let tax: i64 = invoices
        .iter()
        .map(|p| {
            // What a payment pays above the invoice's total is an earlier debt or a credit, and not taxed here.
            let paid = p.amount_paid.filter(|paid| *paid > 0).unwrap_or(p.amount_requested);
            share(paid.min(p.invoice.total), sum(&p.invoice.total_taxes), p.invoice.total)
        })
        .sum();
    tax.min(charge.amount)
}

/// The tax each refund of a charge gave back, by the refund's id. Each takes its share of what the refunds before it
/// left, so that refunding everything gives back all of the tax, to the cent.
pub fn in_refunds(charge_amount: i64, charge_tax: i64, refunds: &[Refund], notes: &[CreditNote]) -> HashMap<String, i64> {
    let mut in_order: Vec<&Refund> = refunds.iter().collect();
    in_order.sort_by_key(|r| (r.created, &r.id));
    let (mut left, mut tax_left) = (charge_amount, charge_tax);
    let mut found = HashMap::new();
    for refund in in_order {
        let (mut credited, mut stated) = (0, 0);
        for note in notes.iter().filter(|n| n.status.as_deref() != Some("void")) {
            for part in note.refunds.iter().filter(|p| p.refund.as_deref() == Some(&refund.id)) {
                credited += part.amount_refunded;
                stated += share(part.amount_refunded, sum(&note.total_taxes), note.total);
            }
        }
        let stated = stated.min(tax_left);
        let rest = share((refund.amount - credited).max(0), tax_left - stated, left - credited);
        let tax = (stated + rest).min(tax_left);
        found.insert(refund.id.clone(), tax);
        // Money that did not reach the customer is still there to refund.
        if !matches!(refund.status.as_deref(), Some("failed" | "canceled")) {
            left -= refund.amount;
            tax_left -= tax;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    fn charge(amount: i64) -> Charge {
        from_value(json!({ "amount": amount, "payment_intent": "pi_1" })).unwrap()
    }

    fn payment(paid: i64, total: i64, taxes: &[i64]) -> InvoicePayment {
        let taxes: Vec<_> = taxes.iter().map(|t| json!({ "amount": t, "tax_behavior": "exclusive" })).collect();
        from_value(json!({ "id": "inpay_1", "amount_paid": paid, "amount_requested": paid, "invoice": { "id": "in_1", "total": total, "total_taxes": taxes } })).unwrap()
    }

    fn session(total: i64, tax: i64) -> CheckoutSession {
        from_value(json!({ "id": "cs_1", "amount_total": total, "total_details": { "amount_tax": tax } })).unwrap()
    }

    fn refund(id: &str, amount: i64, created: i64, status: &str) -> Refund {
        from_value(json!({ "id": id, "amount": amount, "created": created, "status": status, "charge": "ch_1" })).unwrap()
    }

    #[test]
    fn the_tax_in_a_charge_comes_from_its_invoice_or_checkout_session() {
        assert_eq!(in_charge(&charge(10800), &[payment(10800, 10800, &[600, 200])], None), 800, "state and city");
        assert_eq!(in_charge(&charge(10800), &[], Some(&session(10800, 800))), 800);
        assert_eq!(in_charge(&charge(5400), &[payment(5400, 10800, &[800])], None), 400, "half of the invoice, half of the tax");
        assert_eq!(in_charge(&charge(12000), &[payment(12000, 10800, &[800])], None), 800, "never more than the invoice's tax");
        // Nothing is made up where Stripe names no tax.
        assert_eq!(in_charge(&charge(10800), &[], None), 0);
        assert_eq!(in_charge(&charge(10000), &[payment(10000, 10000, &[])], Some(&session(10800, 800))), 0);
    }

    #[test]
    fn tax_stripe_withheld_is_not_tax_the_company_owes() {
        let sale = |details: serde_json::Value| -> BalanceTransaction {
            from_value(json!({ "id": "txn_1", "amount": 1080, "fee": 130, "net": 950, "currency": "usd", "created": 0, "type": "charge", "source": "ch_1", "fee_details": details })).unwrap()
        };
        let withheld = sale(json!([{ "amount": 50, "type": "stripe_fee" }, { "amount": 80, "type": "withheld_tax" }]));
        assert!(!may_hold_tax(&withheld));
        assert!(may_hold_tax(&sale(json!([{ "amount": 130, "type": "stripe_fee" }]))));
        let managed = Charge { balance_transaction: Some(withheld), ..charge(1080) };
        assert_eq!(in_charge(&managed, &[], Some(&session(1080, 80))), 0, "nor in its refund");
    }

    #[test]
    fn payouts_fees_and_disputes_hold_no_tax() {
        for kind in ["payout", "stripe_fee", "adjustment"] {
            let t: BalanceTransaction = from_value(json!({ "id": "txn_1", "amount": -100, "net": -100, "currency": "usd", "created": 0, "type": kind })).unwrap();
            assert!(!may_hold_tax(&t), "{kind}");
        }
    }

    #[test]
    fn refunds_give_back_tax_in_proportion_and_all_of_it_in_the_end() {
        let third = |id: &str, at: i64| refund(id, 361, at, "succeeded");
        // 10.83 with 0.80 of tax, refunded in three equal parts, listed newest first as Stripe does.
        let found = in_refunds(1083, 80, &[third("re_3", 3), third("re_2", 2), third("re_1", 1)], &[]);
        assert_eq!(["re_1", "re_2", "re_3"].map(|id| found[id]), [27, 27, 26]);
        // One that failed gives nothing back for good, so the next one has all of it to refund.
        let found = in_refunds(1080, 80, &[refund("re_1", 1080, 1, "failed"), refund("re_2", 1080, 2, "succeeded")], &[]);
        assert_eq!((found["re_1"], found["re_2"]), (80, 80));
    }

    #[test]
    fn a_credit_note_says_how_much_tax_a_refund_gave_back() {
        let note = |status: &str, total: i64, tax: i64| -> CreditNote {
            from_value(json!({ "id": "cn_1", "status": status, "total": total, "total_taxes": [{ "amount": tax }], "refunds": [{ "refund": "re_1", "amount_refunded": total }] })).unwrap()
        };
        let only_tax = [refund("re_1", 80, 1, "succeeded"), refund("re_2", 500, 2, "succeeded")];
        let found = in_refunds(1080, 80, &only_tax, &[note("issued", 80, 80)]);
        assert_eq!((found["re_1"], found["re_2"]), (80, 0), "the customer turned out to be exempt");
        let untaxed = in_refunds(1080, 80, &only_tax[..1], &[note("issued", 80, 0)]);
        assert_eq!(untaxed["re_1"], 0);
        assert_eq!(in_refunds(1080, 80, &only_tax[..1], &[note("void", 80, 80)])["re_1"], 6, "a voided note says nothing");
    }

    #[test]
    fn a_share_is_rounded_to_the_cent_and_keeps_its_sign() {
        assert_eq!((share(-540, 80, 1080), share(1, 1, 2), share(-1, 1, 2)), (-40, 1, -1));
        assert_eq!((share(100, 5, 0), share(100, -5, 100), share(i64::MAX, 1, 1)), (0, 0, i64::MAX));
    }
}
