use skutrix_books_core::question::Choice;
use serde::Serialize;
use sqlx::types::Json;
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Company {
    pub id: i64,
    pub name: String,
    pub entity_type: String,
    pub tax_basis: String,
    pub base_currency: String,
    pub locked_through: Option<String>,
    pub created_at: String,
    /// The registered name, where it differs from the name shown in the app.
    pub legal_name: String,
    /// Employer identification number, or empty.
    pub tax_id: String,
    pub state: String,
    pub address: String,
    /// The month the fiscal year ends in; 12 is a calendar year.
    pub fiscal_year_end_month: i64,
}

/// What the owner can change about a company in Settings.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CompanySettings {
    pub name: String,
    #[serde(default)]
    pub legal_name: String,
    pub entity_type: skutrix_books_core::EntityType,
    pub tax_basis: skutrix_books_core::TaxBasis,
    #[serde(default)]
    pub tax_id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub address: String,
    pub fiscal_year_end_month: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Account {
    pub id: i64,
    pub company_id: i64,
    pub code: String,
    pub name: String,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub kind: String,
    pub is_active: bool,
    /// `bank` or `credit_card`, for accounts that hold one.
    pub subtype: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct BankAccount {
    pub id: i64,
    pub company_id: i64,
    pub name: String,
    pub institution: String,
    pub ledger_account_id: i64,
    /// The source of its lines: `bank` for a bank or card, `stripe` for a Stripe balance.
    pub feed: String,
    /// Whether the owner has connected it to its service, so that it can be synced.
    pub connected: bool,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct BankTransaction {
    pub id: i64,
    pub bank_account_id: i64,
    pub posted_date: String,
    /// Positive is money in.
    pub amount_cents: i64,
    pub description: String,
    /// How much of a platform's sale or refund is sales tax the company collected and owes, signed like the line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collected_tax_cents: Option<i64>,
    /// Who it was with, as the bank's statement prints it, once a statement covering the line has been read.
    pub details: Option<String>,
    pub external_id: Option<String>,
    /// `uncategorized`, `pending` (has a proposal awaiting a decision), `posted`,
    /// `matched` (linked to an entry that was already in the ledger), or `excluded` (kept out of the books by the owner).
    pub status: String,
    /// Why the line is kept out of the books, when it is.
    pub excluded_reason: Option<String>,
    /// What to call the line: the merchant from the statement where the description names nobody, else the description.
    #[sqlx(default)]
    pub name: String,
    /// Who the money went to or came from: the entry's payee, else who the bank's words name. Empty when unknown.
    #[sqlx(default)]
    pub payee: String,
    /// The accounts the line is booked against, or proposed against while in review, as "code name; code name".
    pub category: Option<String>,
    /// The entry the line was linked to until the owner removed the link, while the line is still unbooked.
    pub unlinked_entry_id: Option<i64>,
    /// The ledger account the line's own bank account is kept in.
    pub ledger_account_id: i64,
    #[serde(skip)]
    pub entry_memo: Option<String>,
    #[serde(skip)]
    pub set_payee: Option<String>,
    #[serde(skip)]
    pub document_payee: Option<String>,
    pub proposal_id: Option<i64>,
    /// The journal entry this line is in the ledger as, once posted or matched.
    pub entry_id: Option<i64>,
    /// How many documents support it, attached to it or to its entry.
    pub documents: i64,
}

impl BankTransaction {
    /// Fills in the name and the payee, which are worked out from the other fields.
    pub(crate) fn named(mut self) -> Self {
        self.name = skutrix_books_core::bankname::display_name(&self.description, self.details.as_deref());
        let (payee, _) = crate::entrypage::payee_of(self.set_payee.as_deref(), self.entry_memo.as_deref().unwrap_or(""), self.document_payee.as_deref());
        // With no statement yet, a card purchase the books already know is named after who was paid.
        if self.details.as_deref().unwrap_or("").is_empty() && !payee.is_empty() && skutrix_books_core::bankname::generic(&self.description) {
            self.name = format!("{} ({payee})", self.description.trim());
        }
        self.payee = if payee.is_empty() { skutrix_books_core::bankname::counterparty(&self.description, self.details.as_deref()).unwrap_or_default() } else { payee };
        self
    }
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Rule {
    pub id: i64,
    pub company_id: i64,
    pub pattern: String,
    pub account_id: i64,
    pub memo: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Proposal {
    pub id: i64,
    pub company_id: i64,
    pub kind: String,
    pub status: String,
    pub payload: Json<serde_json::Value>,
    pub rationale: String,
    pub bank_transaction_id: Option<i64>,
    pub origin_rule_id: Option<i64>,
    pub revision: i64,
    pub proposed_by: i64,
    pub proposed_by_label: String,
    pub proposed_by_role: String,
    pub proposed_at: String,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<String>,
    pub review_note: Option<String>,
    pub result_entry_id: Option<i64>,
    pub result_rule_id: Option<i64>,
    /// It would book an expense that calls for an invoice or receipt, and none is attached yet. Only the owner may post it so.
    pub waits_for_document: bool,
    /// What the owner is asked, once escalated, and the answers to pick from.
    pub question: Option<String>,
    pub choices: Option<Json<Vec<Choice>>>,
    /// The statement a reading is of.
    pub document_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ProposalEvent {
    pub id: i64,
    pub at: String,
    pub actor_id: i64,
    pub actor_label: String,
    pub actor_role: String,
    pub action: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalDetail {
    #[serde(flatten)]
    pub proposal: Proposal,
    pub events: Vec<ProposalEvent>,
    pub bank_transaction: Option<BankTransaction>,
    /// The account a bank line is proposed to be booked to, when the owner can answer with another one.
    pub category_account_id: Option<i64>,
    /// For a statement's reading, what fixed rules can say about it.
    pub reading: Option<crate::ReadingFacts>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct JournalLine {
    #[serde(skip)]
    pub entry_id: i64,
    pub line_no: i64,
    pub account_id: i64,
    pub account_code: String,
    pub account_name: String,
    /// Debit positive, credit negative.
    pub amount_cents: i64,
    pub memo: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct JournalEntry {
    pub id: i64,
    pub company_id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    pub proposal_id: Option<i64>,
    pub bank_transaction_id: Option<i64>,
    /// The entry this one cancels, if it is a reversal.
    pub reverses_entry_id: Option<i64>,
    /// The entry that cancels this one, if it has been reversed.
    pub reversed_by_entry_id: Option<i64>,
    /// The entry this one replaces, and the entry that replaces this one, when it was corrected.
    pub corrects_entry_id: Option<i64>,
    pub corrected_by_entry_id: Option<i64>,
    /// How many documents support it, attached to it or to its bank lines.
    pub documents: i64,
    pub posted_at: String,
    pub posted_by: i64,
    pub prev_hash: String,
    pub hash: String,
    #[sqlx(skip)]
    pub lines: Vec<JournalLine>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct TrialBalanceRow {
    pub account_id: i64,
    pub code: String,
    pub name: String,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub kind: String,
    /// Debit positive, credit negative.
    pub balance_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct IssuedToken {
    pub id: i64,
    /// Shown once; only its hash is stored.
    pub token: String,
    pub role: String,
    pub label: String,
}
