//! Payment platforms: services that sell on the company's behalf, keep the money for a while, take their
//! fee, and pay out the rest. They are neither banks nor vendors.
//!
//! Each is kept as a clearing account. A sale raises what the platform owes, its fee and any refund lower
//! it, and the deposit at the bank brings it back towards zero, so sales are booked in full, fees are an
//! expense of their own, and what remains is money not paid out yet.
//!
//! To add a platform: add its `Feed` and file connector (see `sources`), give each of its lines a
//! `LineKind`, and describe it in `PLATFORMS`. An `ApiConnector` in the server crate makes it sync.
//! Nothing in the database, the API or the UI is particular to one platform.

use crate::rules::normalize;
use crate::{text_enum, AccountType, Feed, LineKind};

text_enum!(
    /// What an account chosen for a platform is used for.
    PlatformRole {
        Sales => "sales",
        Refunds => "refunds",
        Fees => "fees",
        Taxes => "taxes",
        Differences => "differences",
    }
);

/// An account a platform needs, and how to find or make it.
#[derive(Debug, Clone, Copy)]
pub struct AccountNeed {
    pub label: &'static str,
    pub help: &'static str,
    /// The types of account that fit; a new one gets the first.
    pub kinds: &'static [AccountType],
    pub new_name: &'static str,
    /// Where the search for a free code starts.
    pub code_from: i64,
    /// Words that name an account made for this, tried in order; all of a group must appear.
    pub like: &'static [&'static [&'static str]],
}

#[derive(Debug, Clone, Copy)]
pub struct RoleNeed {
    pub role: PlatformRole,
    pub account: AccountNeed,
    /// Said when the platform can do without it: what happens then.
    pub optional: Option<&'static str>,
}

/// A choice about how the platform's activity is read.
#[derive(Debug, Clone, Copy)]
pub struct PlatformOption {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    /// Value and label; the first is the default.
    pub choices: &'static [(&'static str, &'static str)],
}

#[derive(Debug, Clone, Copy)]
pub struct Platform {
    pub feed: Feed,
    pub name: &'static str,
    /// How the money moves, in a sentence for the owner.
    pub about: &'static str,
    pub clearing: AccountNeed,
    pub roles: &'static [RoleNeed],
    pub options: &'static [PlatformOption],
    /// Words in a bank's description of a payout, in capitals.
    pub deposits: &'static [&'static str],
}

use AccountType::{Asset, Expense, Income, Liability};

const CLEARING_HELP: &str = "Holds what the platform owes you until it pays out.";
const SALES_HELP: &str = "What customers paid, before fees.";
const FEES_HELP: &str = "What the platform keeps.";

const fn need(label: &'static str, help: &'static str, kinds: &'static [AccountType], new_name: &'static str, code_from: i64, like: &'static [&'static [&'static str]]) -> AccountNeed {
    AccountNeed { label, help, kinds, new_name, code_from, like }
}

const fn role(role: PlatformRole, account: AccountNeed) -> RoleNeed {
    RoleNeed { role, account, optional: None }
}

const REFUNDS: RoleNeed = RoleNeed {
    role: PlatformRole::Refunds,
    account: need("Refunds", "Kept apart from sales, if you want to see them on their own.", &[Income], "Refunds", 4800, &[&["refund"]]),
    optional: Some("Taken off sales"),
};

/// Sales tax that was collected and is still to be passed on. One account holds it, whether a platform or an invoice brought it.
pub const SALES_TAX: AccountNeed = need("Taxes collected", "Sales tax the platform pays to you and you pass on.", &[Liability], "Sales tax payable", 2300, &[&["sales tax"]]);

const TAXES: RoleNeed = RoleNeed {
    role: PlatformRole::Taxes,
    account: SALES_TAX,
    optional: Some("Left for you to decide"),
};

/// Stripe's charges have the tax in them, so what tax there is has to be asked for.
const STRIPE_TAXES: RoleNeed = RoleNeed {
    role: PlatformRole::Taxes,
    account: AccountNeed {
        label: "Sales tax you collect",
        help: "Keeps the sales tax in your charges out of income, because you owe it to a state. If Stripe is connected, its key also needs Read access to Charges, Invoices, Checkout Sessions and Credit notes.",
        ..SALES_TAX
    },
    optional: Some("Not split out; the tax counts as sales"),
};

const DIFFERENCES: RoleNeed = RoleNeed {
    role: PlatformRole::Differences,
    account: need("Differences", "Small amounts left over from currency conversion and rounding.", &[Expense, Income], "Currency and rounding differences", 6950, &[&["rounding"], &["currency"], &["exchange"]]),
    optional: Some("Chosen when needed"),
};

pub static PLATFORMS: &[Platform] = &[
    Platform {
        feed: Feed::Stripe,
        name: "Stripe",
        about: "Charges, Stripe’s fees, tax it withholds, refunds and payouts, each as its own line.",
        clearing: need("Clearing account", CLEARING_HELP, &[Asset], "Stripe Clearing", 1200, &[&["stripe", "clearing"]]),
        roles: &[
            role(PlatformRole::Sales, need("Sales", SALES_HELP, &[Income], "Sales - Stripe", 4000, &[&["stripe", "sales"]])),
            role(PlatformRole::Fees, need("Fees", FEES_HELP, &[Expense], "Payment Processing Fees", 5000, &[&["stripe", "fee"], &["processing", "fee"]])),
            REFUNDS,
            STRIPE_TAXES,
            DIFFERENCES,
        ],
        options: &[],
        deposits: &["STRIPE TRANSFER", "STRIPE PAYOUT", "FROM STRIPE"],
    },
    Platform {
        feed: Feed::GooglePlay,
        name: "Google Play",
        about: "Every order, with Google’s fee and any refund or tax, from the monthly earnings report. Google pays around the 15th of the next month.",
        clearing: need("Clearing account", CLEARING_HELP, &[Asset], "Google Play Clearing", 1200, &[&["google play", "clearing"]]),
        roles: &[
            role(PlatformRole::Sales, need("Sales", SALES_HELP, &[Income], "Sales - Google Play", 4000, &[&["google play", "sales"]])),
            role(PlatformRole::Fees, need("Fees", FEES_HELP, &[Expense], "Google Play Fees", 5000, &[&["google play", "fee"], &["google play", "commission"], &["store", "fee"], &["processing", "fee"]])),
            REFUNDS,
            TAXES,
            DIFFERENCES,
        ],
        options: &[],
        deposits: &["GOOGLE PLAY"],
    },
    Platform {
        feed: Feed::AppStore,
        name: "Apple App Store",
        about: "Sales by app and country from the monthly financial report. Apple pays within 45 days of its fiscal month’s end.",
        clearing: need("Clearing account", CLEARING_HELP, &[Asset], "App Store Clearing", 1200, &[&["app store", "clearing"], &["apple", "clearing"]]),
        roles: &[
            role(PlatformRole::Sales, need("Sales", SALES_HELP, &[Income], "Sales - App Store", 4000, &[&["app store", "sales"], &["apple", "sales"]])),
            role(PlatformRole::Fees, need("Fees", FEES_HELP, &[Expense], "App Store Commissions", 5000, &[&["app store", "commission"], &["app store", "fee"], &["store", "fee"], &["processing", "fee"]])),
            REFUNDS,
            DIFFERENCES,
        ],
        options: &[PlatformOption {
            key: COMMISSION,
            label: "Apple’s commission",
            help: "Apple’s report shows only what is left after its commission. With your rate, the sale and the fee are worked out from that.",
            choices: &[("15", "15% (Small Business Program)"), ("30", "30% (standard)"), ("0", "Do not split; book what Apple pays as sales")],
        }],
        deposits: &["APPLE DISTRIBUTION", "APPLE INC", "APPLE CANADA", "APPLE PTY", "ITUNES K"],
    },
];

/// The option that says what share of a sale Apple keeps, in percent.
pub const COMMISSION: &str = "commission";

pub fn platform(feed: Feed) -> Option<&'static Platform> {
    PLATFORMS.iter().find(|p| p.feed == feed)
}

/// What a line of this kind is booked against. `None` for a payout, which is booked from the bank's side,
/// and for an adjustment, which someone has to look at.
pub fn role_for(kind: LineKind) -> Option<PlatformRole> {
    match kind {
        LineKind::Sale => Some(PlatformRole::Sales),
        LineKind::Refund => Some(PlatformRole::Refunds),
        LineKind::Fee => Some(PlatformRole::Fees),
        LineKind::Tax => Some(PlatformRole::Taxes),
        // The sale is recorded with the tax in it, so taking the tax off leaves what was really earned.
        LineKind::WithheldTax => Some(PlatformRole::Sales),
        LineKind::Payout | LineKind::Adjustment => None,
    }
}

impl Platform {
    /// Whether a bank's words for money coming in name a payout of this platform.
    pub fn is_deposit(&self, bank_description: &str) -> bool {
        let words = format!(" {} ", normalize(bank_description));
        self.deposits.iter().any(|d| words.contains(&format!(" {d}")))
    }
}

impl AccountNeed {
    /// The place of `name` among the names this need looks for, lower is closer; `None` when it is not one.
    pub fn fits(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        self.like.iter().position(|words| words.iter().all(|w| name.contains(w)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_feed_but_a_bank_is_a_platform_that_can_book_sales_and_fees() {
        for feed in Feed::ALL {
            assert_eq!(platform(*feed).is_some(), *feed != Feed::Bank, "{feed}");
        }
        for p in PLATFORMS {
            for required in [PlatformRole::Sales, PlatformRole::Fees] {
                assert!(p.roles.iter().any(|r| r.role == required && r.optional.is_none()), "{}: {required}", p.name);
            }
            assert!(!p.deposits.is_empty() && p.deposits.iter().all(|d| normalize(d) == **d), "{}", p.name);
        }
    }

    #[test]
    fn a_payout_is_told_from_a_purchase_by_the_banks_words() {
        let named = |text: &str| PLATFORMS.iter().filter(|p| p.is_deposit(text)).map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(named("Online Transfer / Payment: Credit STRIPE TRANSFER *****0001 ACME"), ["Stripe"]);
        assert_eq!(named("Credit GOOGLE PLAY_APPS_ *****0002 American Express"), ["Google Play"]);
        assert_eq!(named("Credit APPLE DISTRIBUTION INTL LTD ACH/ CRED"), ["Apple App Store"]);
        assert_eq!(named("Credit Apple Inc ACH/CRED"), ["Apple App Store"]);
        assert!(named("APPLE.COM/BILL 866-712-7753").is_empty() && named("GOOGLE *PLAY YOUTUBE").is_empty() && named("PINEAPPLE INCOME").is_empty());
    }

    #[test]
    fn an_account_made_for_a_platform_is_found_by_its_name() {
        let apple = platform(Feed::AppStore).unwrap();
        assert_eq!(apple.clearing.fits("Apple Clearing"), Some(1));
        assert_eq!(apple.clearing.fits("Stripe Clearing"), None);
        assert_eq!(platform(Feed::Stripe).unwrap().roles[0].account.fits("Web Sales (Stripe)"), Some(0));
        assert!(platform(Feed::GooglePlay).unwrap().roles[1].account.fits("Store & Payment Processing Fees").is_some());
    }
}
