use serde::Serialize;

/// Declares a string-backed enum stored as lowercase text in the database.
macro_rules! text_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ::serde::Serialize, ::serde::Deserialize)]
        pub enum $name { $($(#[$vm])* #[serde(rename = $text)] $variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $text),+ } }
            pub fn parse(s: &str) -> Option<Self> { match s { $($text => Some($name::$variant),)+ _ => None } }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }
    };
}

pub(crate) use text_enum;

text_enum!(
    /// Who is acting. Derived from the access token, never from what the caller claims.
    Role {
        Human => "human",
        Maker => "maker",
        Reviewer => "reviewer",
        Interactive => "interactive",
        System => "system",
    }
);

text_enum!(AccountType {
    Asset => "asset",
    Liability => "liability",
    Equity => "equity",
    Income => "income",
    Expense => "expense",
});

text_enum!(
    /// What an asset or liability account holds, for the ones whose lines come from a bank.
    AccountSubtype {
        Bank => "bank",
        CreditCard => "credit_card",
    }
);

impl AccountSubtype {
    /// The type of account it is reported as.
    pub fn kind(self) -> AccountType {
        match self {
            AccountSubtype::Bank => AccountType::Asset,
            AccountSubtype::CreditCard => AccountType::Liability,
        }
    }
}

text_enum!(
    /// The source an imported account's lines come from. Each has a file connector in `sources`.
    Feed {
        Bank => "bank",
        Stripe => "stripe",
        GooglePlay => "google_play",
        AppStore => "app_store",
    }
);

text_enum!(
    /// What a line of a payment platform is. Lines of a bank have none.
    LineKind {
        Sale => "sale",
        Refund => "refund",
        Fee => "fee",
        Tax => "tax",
        /// Sales tax the platform took out of a sale to pay itself, so it was never the company's income or cost.
        WithheldTax => "withheld_tax",
        Payout => "payout",
        /// Anything else, for someone to look at.
        Adjustment => "adjustment",
    }
);

text_enum!(
    /// What a kept document is.
    DocumentKind {
        /// A bank's statement of an account.
        Statement => "statement",
        /// A vendor's summary of charges and payments for a period: not a bill, but it shows what was paid.
        BillingStatement => "billing_statement",
        Invoice => "invoice",
        Receipt => "receipt",
        Contract => "contract",
        Tax => "tax",
        Other => "other",
    }
);

text_enum!(EntityType {
    CCorp => "c_corp",
    SCorp => "s_corp",
    Partnership => "partnership",
    SoleProp => "sole_prop",
    LlcSingle => "llc_single",
    LlcMulti => "llc_multi",
});

text_enum!(TaxBasis {
    Cash => "cash",
    Accrual => "accrual",
});

text_enum!(ProposalKind {
    JournalEntry => "journal_entry",
    Rule => "rule",
    /// A new account in the chart of accounts.
    Account => "account",
    /// Many journal entries posted together, e.g. history brought over from another system.
    JournalBatch => "journal_batch",
    /// What an assistant read from a bank statement. Once approved, its lines are imported.
    StatementReading => "statement_reading",
});

text_enum!(ProposalStatus {
    Proposed => "proposed",
    Posted => "posted",
    Rejected => "rejected",
    Escalated => "escalated",
    Withdrawn => "withdrawn",
});

/// The authenticated caller, as resolved from a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Actor {
    pub token_id: i64,
    pub role: Role,
    pub label: String,
    pub job_id: Option<String>,
}
