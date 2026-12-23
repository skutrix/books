//! Financial statements, built from account balances. Amounts in the
//! statements are shown the way a reader expects: income, liabilities and
//! equity as positive when they carry their normal credit balance.

use chrono::{Datelike, NaiveDate};
use serde::Serialize;

use crate::AccountType;

/// One account's signed total (debit positive) over some span of dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTotal {
    pub account_id: i64,
    pub code: String,
    pub name: String,
    pub kind: AccountType,
    pub cents: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportLine {
    /// None for a line the report computes, such as net income.
    pub account_id: Option<i64>,
    pub code: String,
    pub name: String,
    pub amount_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportSection {
    pub lines: Vec<ReportLine>,
    pub total_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfitAndLoss {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub income: ReportSection,
    pub expenses: ReportSection,
    pub net_income_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BalanceSheet {
    pub as_of: NaiveDate,
    pub assets: ReportSection,
    pub liabilities: ReportSection,
    /// Equity accounts, then earnings of earlier years and of the year so far.
    pub equity: ReportSection,
    pub liabilities_and_equity_cents: i64,
    /// True when assets equal liabilities plus equity, which they always should.
    pub balanced: bool,
}

/// The first day of the year `date` falls in. The books use calendar years.
pub fn year_start(date: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(date.year(), 1, 1).expect("January 1 exists")
}

fn section(totals: &[AccountTotal], kind: AccountType, credit_normal: bool) -> ReportSection {
    let lines: Vec<ReportLine> = totals
        .iter()
        .filter(|t| t.kind == kind && t.cents != 0)
        .map(|t| ReportLine {
            account_id: Some(t.account_id),
            code: t.code.clone(),
            name: t.name.clone(),
            amount_cents: if credit_normal { -t.cents } else { t.cents },
        })
        .collect();
    ReportSection { total_cents: lines.iter().map(|l| l.amount_cents).sum(), lines }
}

/// `activity` holds each account's total over the period.
pub fn profit_and_loss(from: Option<NaiveDate>, to: Option<NaiveDate>, activity: &[AccountTotal]) -> ProfitAndLoss {
    let income = section(activity, AccountType::Income, true);
    let expenses = section(activity, AccountType::Expense, false);
    ProfitAndLoss { from, to, net_income_cents: income.total_cents - expenses.total_cents, income, expenses }
}

/// `balances` holds each account's balance at `as_of`; `year_to_date` holds
/// each account's activity from the start of that year through `as_of`.
/// Income and expense accounts are never closed out, so their balance from
/// earlier years is shown as retained earnings.
pub fn balance_sheet(as_of: NaiveDate, balances: &[AccountTotal], year_to_date: &[AccountTotal]) -> BalanceSheet {
    let earnings = |totals: &[AccountTotal]| -> i64 {
        -totals.iter().filter(|t| matches!(t.kind, AccountType::Income | AccountType::Expense)).map(|t| t.cents).sum::<i64>()
    };
    let this_year = earnings(year_to_date);
    let earlier_years = earnings(balances) - this_year;

    let assets = section(balances, AccountType::Asset, false);
    let liabilities = section(balances, AccountType::Liability, true);
    let mut equity = section(balances, AccountType::Equity, true);
    let computed = [(format!("Retained earnings (before {})", as_of.year()), earlier_years), (format!("Net income ({} to date)", as_of.year()), this_year)];
    for (name, amount_cents) in computed {
        if amount_cents != 0 {
            equity.lines.push(ReportLine { account_id: None, code: String::new(), name, amount_cents });
            equity.total_cents += amount_cents;
        }
    }
    let liabilities_and_equity_cents = liabilities.total_cents + equity.total_cents;
    BalanceSheet { as_of, balanced: assets.total_cents == liabilities_and_equity_cents, assets, liabilities, equity, liabilities_and_equity_cents }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(id: i64, name: &str, kind: AccountType, cents: i64) -> AccountTotal {
        AccountTotal { account_id: id, code: format!("{id}000"), name: name.into(), kind, cents }
    }

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn profit_and_loss_shows_income_and_expenses_as_positive() {
        let activity = [
            total(1, "Checking", AccountType::Asset, 7_000),
            total(4, "Sales", AccountType::Income, -10_000),
            total(5, "Refunds given", AccountType::Income, 500),
            total(6, "Hosting", AccountType::Expense, 2_500),
            total(7, "Unused", AccountType::Expense, 0),
        ];
        let report = profit_and_loss(Some(date(2026, 1, 1)), Some(date(2026, 12, 31)), &activity);
        assert_eq!(report.income.lines.iter().map(|l| l.amount_cents).collect::<Vec<_>>(), [10_000, -500]);
        assert_eq!((report.income.total_cents, report.expenses.total_cents, report.net_income_cents), (9_500, 2_500, 7_000));
        assert_eq!(report.expenses.lines.len(), 1, "accounts with no activity are left out");
    }

    #[test]
    fn balance_sheet_balances_and_splits_earnings_by_year() {
        // Earlier year: owner put in 100.00, spent 30.00. This year: earned 50.00, spent 5.00.
        let balances = [
            total(1, "Checking", AccountType::Asset, 11_500),
            total(2, "Card", AccountType::Liability, -0),
            total(3, "Owner Contribution", AccountType::Equity, -10_000),
            total(4, "Sales", AccountType::Income, -5_000),
            total(6, "Hosting", AccountType::Expense, 3_500),
        ];
        let year_to_date = [total(4, "Sales", AccountType::Income, -5_000), total(6, "Hosting", AccountType::Expense, 500)];
        let sheet = balance_sheet(date(2026, 6, 30), &balances, &year_to_date);
        assert!(sheet.balanced);
        assert_eq!((sheet.assets.total_cents, sheet.liabilities.total_cents, sheet.equity.total_cents), (11_500, 0, 11_500));
        let names: Vec<(&str, i64)> = sheet.equity.lines.iter().map(|l| (l.name.as_str(), l.amount_cents)).collect();
        assert_eq!(names, [("Owner Contribution", 10_000), ("Retained earnings (before 2026)", -3_000), ("Net income (2026 to date)", 4_500)]);
    }

    #[test]
    fn year_starts_on_january_first() {
        assert_eq!(year_start(date(2026, 12, 19)), date(2026, 1, 1));
    }
}
