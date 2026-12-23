//! Starter charts of accounts. Only the equity section differs by entity type.

use crate::{AccountSubtype, AccountType, EntityType};

pub struct TemplateAccount {
    pub code: &'static str,
    pub name: &'static str,
    pub kind: AccountType,
    pub subtype: Option<AccountSubtype>,
}

const fn acct(code: &'static str, name: &'static str, kind: AccountType) -> TemplateAccount {
    TemplateAccount { code, name, kind, subtype: None }
}

const fn of(subtype: AccountSubtype, account: TemplateAccount) -> TemplateAccount {
    TemplateAccount { subtype: Some(subtype), ..account }
}

use AccountType::*;

const COMMON: &[TemplateAccount] = &[
    of(AccountSubtype::Bank, acct("1000", "Checking", Asset)),
    acct("1100", "Accounts Receivable", Asset),
    acct("1200", "Stripe Clearing", Asset),
    acct("1210", "App Store Clearing", Asset),
    acct("1220", "Google Play Clearing", Asset),
    acct("1500", "Equipment", Asset),
    acct("2000", "Accounts Payable", Liability),
    of(AccountSubtype::CreditCard, acct("2100", "Credit Card", Liability)),
    acct("2300", "Payroll Liabilities", Liability),
    acct("2400", "Income Taxes Payable", Liability),
    acct("4000", "Sales - Stripe", Income),
    acct("4010", "Sales - App Store", Income),
    acct("4020", "Sales - Google Play", Income),
    acct("4900", "Other Income", Income),
    acct("5000", "Payment Processing Fees", Expense),
    acct("5010", "App Store Commissions", Expense),
    acct("6000", "Cloud Hosting and Infrastructure", Expense),
    acct("6010", "Software Subscriptions", Expense),
    acct("6100", "Contractors", Expense),
    acct("6200", "Professional Fees", Expense),
    acct("6300", "Advertising and Marketing", Expense),
    acct("6400", "Bank Fees", Expense),
    acct("6500", "Office and Supplies", Expense),
    acct("6600", "Wages", Expense),
    acct("6610", "Payroll Taxes", Expense),
    acct("6700", "Taxes and Licenses", Expense),
    acct("6900", "Uncategorized Expense", Expense),
];

const CORP_EQUITY: &[TemplateAccount] = &[
    acct("3000", "Common Stock", Equity),
    acct("3100", "Additional Paid-in Capital", Equity),
    acct("3200", "Retained Earnings", Equity),
    acct("3300", "Dividends Paid", Equity),
    acct("1900", "Shareholder Loan Receivable", Asset),
    acct("2500", "Shareholder Loan Payable", Liability),
];

const C_CORP_ONLY: &[TemplateAccount] = &[acct("7000", "Income Tax Expense", Expense)];

const S_CORP_ONLY: &[TemplateAccount] = &[acct("3310", "Shareholder Distributions", Equity)];

const OWNER_EQUITY: &[TemplateAccount] = &[
    acct("3000", "Owner's Capital", Equity),
    acct("3100", "Owner's Contributions", Equity),
    acct("3300", "Owner's Draws", Equity),
];

const PARTNER_EQUITY: &[TemplateAccount] = &[
    acct("3000", "Partner Capital", Equity),
    acct("3100", "Partner Contributions", Equity),
    acct("3300", "Partner Distributions", Equity),
    acct("6620", "Guaranteed Payments", Expense),
];

pub fn starter_accounts(entity: EntityType) -> Vec<&'static TemplateAccount> {
    let extra: &[&[TemplateAccount]] = match entity {
        EntityType::CCorp => &[CORP_EQUITY, C_CORP_ONLY],
        EntityType::SCorp => &[CORP_EQUITY, S_CORP_ONLY],
        EntityType::SoleProp | EntityType::LlcSingle => &[OWNER_EQUITY],
        EntityType::Partnership | EntityType::LlcMulti => &[PARTNER_EQUITY],
    };
    let mut all: Vec<&TemplateAccount> = COMMON.iter().chain(extra.iter().flat_map(|s| s.iter())).collect();
    all.sort_by_key(|a| a.code);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_template_has_unique_codes_and_equity() {
        for entity in EntityType::ALL {
            let accounts = starter_accounts(*entity);
            let codes: HashSet<_> = accounts.iter().map(|a| a.code).collect();
            assert_eq!(codes.len(), accounts.len(), "{entity} has duplicate codes");
            assert!(accounts.iter().any(|a| a.kind == Equity));
            assert!(accounts.iter().all(|a| a.subtype.is_none_or(|s| s.kind() == a.kind)));
        }
    }

    #[test]
    fn c_corp_has_no_owner_draws() {
        let names: Vec<_> = starter_accounts(EntityType::CCorp).iter().map(|a| a.name).collect();
        assert!(names.contains(&"Dividends Paid"));
        assert!(names.contains(&"Income Tax Expense"));
        assert!(!names.iter().any(|n| n.contains("Draw")));
    }
}
