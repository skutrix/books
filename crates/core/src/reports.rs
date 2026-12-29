//! Financial statements, built from account balances. Amounts in the
//! statements are shown the way a reader expects: income, liabilities and
//! equity as positive when they carry their normal credit balance.

use chrono::{Datelike, Days, Months, NaiveDate};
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

/// A span of dates, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Span {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

/// The periods a report is most often wanted for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportPeriods {
    pub year_to_date: Span,
    pub quarter_to_date: Span,
    pub month_to_date: Span,
    pub last_year: Span,
}

/// The first day of the fiscal year `date` falls in, for a year that ends with the month `year_end_month` (1 to 12).
pub fn year_start(date: NaiveDate, year_end_month: u32) -> NaiveDate {
    let first_month = year_end_month % 12 + 1;
    let year = if date.month() < first_month { date.year() - 1 } else { date.year() };
    // Only a date in the very first year that can be written has no earlier year to begin in.
    NaiveDate::from_ymd_opt(year, first_month, 1).unwrap_or(NaiveDate::MIN)
}

/// Years and quarters are the company's fiscal ones: a year that starts in February has a quarter that starts in May.
pub fn periods(today: NaiveDate, year_end_month: u32) -> ReportPeriods {
    let year = year_start(today, year_end_month);
    let last_day = year - Days::new(1);
    let months_in = (today.month() + 12 - year.month()) % 12;
    let to_date = |from| Span { from, to: today };
    ReportPeriods {
        year_to_date: to_date(year),
        quarter_to_date: to_date(year + Months::new(months_in / 3 * 3)),
        month_to_date: to_date(year + Months::new(months_in)),
        last_year: Span { from: year_start(last_day, year_end_month), to: last_day },
    }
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
/// each account's activity from `year_start`, the first day of that fiscal
/// year, through `as_of`.
/// Income and expense accounts are never closed out, so their balance from
/// earlier years is shown as retained earnings.
pub fn balance_sheet(as_of: NaiveDate, year_start: NaiveDate, balances: &[AccountTotal], year_to_date: &[AccountTotal]) -> BalanceSheet {
    let earnings = |totals: &[AccountTotal]| -> i64 {
        -totals.iter().filter(|t| matches!(t.kind, AccountType::Income | AccountType::Expense)).map(|t| t.cents).sum::<i64>()
    };
    let this_year = earnings(year_to_date);
    let earlier_years = earnings(balances) - this_year;

    let assets = section(balances, AccountType::Asset, false);
    let liabilities = section(balances, AccountType::Liability, true);
    let mut equity = section(balances, AccountType::Equity, true);
    // The day, not the year's number: a year that ends in June 2027 is 2026 to some and 2027 to others.
    let first_day = year_start.format("%b %-d, %Y");
    let computed = [(format!("Retained earnings (before {first_day})"), earlier_years), (format!("Net income (since {first_day})"), this_year)];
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
        let sheet = balance_sheet(date(2026, 6, 30), date(2026, 1, 1), &balances, &year_to_date);
        assert!(sheet.balanced);
        assert_eq!((sheet.assets.total_cents, sheet.liabilities.total_cents, sheet.equity.total_cents), (11_500, 0, 11_500));
        let names: Vec<(&str, i64)> = sheet.equity.lines.iter().map(|l| (l.name.as_str(), l.amount_cents)).collect();
        assert_eq!(names, [("Owner Contribution", 10_000), ("Retained earnings (before Jan 1, 2026)", -3_000), ("Net income (since Jan 1, 2026)", 4_500)]);
    }

    #[test]
    fn a_fiscal_year_starts_the_day_after_its_year_end() {
        assert_eq!(year_start(date(2026, 12, 19), 12), date(2026, 1, 1));
        assert_eq!(year_start(date(2026, 6, 30), 6), date(2025, 7, 1), "the last day still belongs to the old year");
        assert_eq!(year_start(date(2026, 7, 1), 6), date(2026, 7, 1));
        assert_eq!(year_start(date(2026, 1, 31), 1), date(2025, 2, 1));
        assert_eq!(year_start(date(2024, 2, 29), 2), date(2023, 3, 1), "a leap day ends its year");
        assert_eq!(year_start(date(2026, 12, 31), 11), date(2026, 12, 1));
        assert_eq!(year_start(NaiveDate::MIN, 6), NaiveDate::MIN, "there is no year before the first");
    }

    #[test]
    fn report_periods_follow_the_fiscal_year() {
        let span = |from, to| Span { from, to };
        let today = date(2026, 12, 29);

        let calendar = periods(today, 12);
        assert_eq!(calendar.year_to_date, span(date(2026, 1, 1), today));
        assert_eq!(calendar.quarter_to_date, span(date(2026, 10, 1), today));
        assert_eq!(calendar.month_to_date, span(date(2026, 12, 1), today));
        assert_eq!(calendar.last_year, span(date(2025, 1, 1), date(2025, 12, 31)));

        let june = periods(today, 6);
        assert_eq!(june.year_to_date, span(date(2026, 7, 1), today));
        assert_eq!(june.last_year, span(date(2025, 7, 1), date(2026, 6, 30)));

        // Quarters of a year that ends in January start in February, May, August and November, across the new year too.
        let january = periods(date(2026, 1, 15), 1);
        assert_eq!(january.year_to_date.from, date(2025, 2, 1));
        assert_eq!(january.quarter_to_date.from, date(2025, 11, 1));
        assert_eq!(january.month_to_date.from, date(2026, 1, 1));
        assert_eq!(january.last_year, span(date(2024, 2, 1), date(2025, 1, 31)));

        assert_eq!(periods(date(2024, 5, 1), 2).last_year.to, date(2024, 2, 29), "February ends on its leap day");
    }
}
