//! Business expenses the owner paid with their own money. The company never
//! paid for them, so no bank line exists; the books still owe the cost a place
//! and the owner something in return. There are three ways to settle that:
//!
//! - `reimburse`: the company owes the owner the money back (a liability, cleared when it pays them);
//! - `contribution`: the owner put the money into the company for good (equity);
//! - `loan`: the owner lent it to the company (a liability that stays until repaid).
//!
//! Each is one entry: the expense is debited and the treatment's account credited.

use skutrix_books_core::ledger::{EntryDraft, LineDraft};
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{AccountType, Actor, CoreError, ProposalKind};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::documents::EvidenceTarget;
use crate::journal::post_entry;
use crate::{not_found, Account, EntryPage, ProposalDetail, Store, StoreResult};

pub const TREATMENTS: [&str; 3] = ["reimburse", "contribution", "loan"];

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct OwnerPaidSettings {
    pub default_treatment: String,
    pub reimburse_account_id: Option<i64>,
    pub contribution_account_id: Option<i64>,
    pub loan_account_id: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OwnerPaidExpense {
    pub entry_date: NaiveDate,
    /// Who was paid.
    pub payee: String,
    pub expense_account_id: i64,
    /// What was paid, in cents, as a positive amount.
    pub amount_cents: i64,
    #[serde(default)]
    pub memo: String,
    /// `reimburse`, `contribution` or `loan`; the company's usual treatment when left out.
    pub treatment: Option<String>,
    /// The receipt or invoice, if it is kept: it is attached to the entry.
    pub document_id: Option<i64>,
}

fn invalid<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(CoreError::Invalid(message.into()).into())
}

/// The account type a treatment credits, the name of an account made for it, and words that identify an existing one.
fn shape(treatment: &str) -> (AccountType, &'static str, &'static [&'static str]) {
    match treatment {
        "contribution" => (AccountType::Equity, "Owner contribution", &["contribution", "paid-in capital", "paid in capital"]),
        "loan" => (AccountType::Liability, "Loan from owner", &["loan from owner", "shareholder loan", "owner loan", "loan from shareholder"]),
        _ => (AccountType::Liability, "Owner reimbursements payable", &["reimbursement", "due to owner", "due to shareholder"]),
    }
}

fn words(treatment: &str) -> &'static str {
    match treatment {
        "contribution" => "recorded as the owner's contribution to the company",
        "loan" => "recorded as a loan from the owner",
        _ => "to be paid back to the owner",
    }
}

impl Store {
    /// The settings, with accounts the books already have for each treatment filled in where none was chosen.
    pub async fn owner_paid_settings(&self, company_id: i64) -> StoreResult<OwnerPaidSettings> {
        self.company(company_id).await?;
        let saved: Option<OwnerPaidSettings> = sqlx::query_as(
            "SELECT default_treatment, reimburse_account_id, contribution_account_id, loan_account_id FROM owner_paid_settings WHERE company_id = ?1",
        )
        .bind(company_id)
        .fetch_optional(&self.pool)
        .await?;
        let mut settings =
            saved.unwrap_or(OwnerPaidSettings { default_treatment: "reimburse".into(), reimburse_account_id: None, contribution_account_id: None, loan_account_id: None });
        let accounts = self.accounts(company_id).await?;
        let find = |treatment: &str| {
            let (kind, _, names) = shape(treatment);
            accounts.iter().find(|a| a.is_active && a.kind == kind.as_str() && names.iter().any(|n| a.name.to_lowercase().contains(n)) && !a.name.to_lowercase().contains("clearing")).map(|a| a.id)
        };
        settings.reimburse_account_id = settings.reimburse_account_id.or_else(|| find("reimburse"));
        settings.contribution_account_id = settings.contribution_account_id.or_else(|| find("contribution"));
        settings.loan_account_id = settings.loan_account_id.or_else(|| find("loan"));
        Ok(settings)
    }

    pub async fn set_owner_paid_settings(&self, actor: &Actor, company_id: i64, settings: &OwnerPaidSettings) -> StoreResult<OwnerPaidSettings> {
        ensure(actor, Action::Administer)?;
        if !TREATMENTS.contains(&settings.default_treatment.as_str()) {
            return invalid("the treatment is reimburse, contribution or loan");
        }
        let accounts = self.accounts(company_id).await?;
        for (treatment, id) in [("reimburse", settings.reimburse_account_id), ("contribution", settings.contribution_account_id), ("loan", settings.loan_account_id)] {
            let Some(id) = id else { continue };
            let (kind, _, _) = shape(treatment);
            match accounts.iter().find(|a| a.id == id) {
                None => return not_found(format!("account {id}")),
                Some(a) if a.kind != kind.as_str() => {
                    return invalid(format!("{} {} is not {} account, which this treatment needs", a.code, a.name, if kind == AccountType::Equity { "an equity" } else { "a liability" }))
                }
                Some(_) => {}
            }
        }
        let _guard = self.write.lock().await;
        sqlx::query(
            "INSERT INTO owner_paid_settings (company_id, default_treatment, reimburse_account_id, contribution_account_id, loan_account_id) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (company_id) DO UPDATE SET default_treatment = ?2, reimburse_account_id = ?3, contribution_account_id = ?4, loan_account_id = ?5",
        )
        .bind(company_id)
        .bind(&settings.default_treatment)
        .bind(settings.reimburse_account_id)
        .bind(settings.contribution_account_id)
        .bind(settings.loan_account_id)
        .execute(&self.pool)
        .await?;
        drop(_guard);
        self.owner_paid_settings(company_id).await
    }

    /// The account a treatment credits. With `create`, one is made when the books have none; otherwise that is an error.
    async fn owner_paid_account(&self, actor: &Actor, company_id: i64, treatment: &str, create: bool) -> StoreResult<i64> {
        let settings = self.owner_paid_settings(company_id).await?;
        let chosen = match treatment {
            "contribution" => settings.contribution_account_id,
            "loan" => settings.loan_account_id,
            _ => settings.reimburse_account_id,
        };
        if let Some(id) = chosen {
            return Ok(id);
        }
        let (kind, name, _) = shape(treatment);
        if !create {
            return invalid(format!("the books have no account for this treatment yet; ask the owner to choose one in Settings, or propose a {} account named \"{name}\"", kind.as_str()));
        }
        // A free code after the last account of the same type, or the usual start of its range.
        let accounts = self.accounts(company_id).await?;
        let last = accounts.iter().filter(|a| a.kind == kind.as_str()).filter_map(|a| a.code.parse::<i64>().ok()).max();
        let mut code = last.map(|c| c + 10).unwrap_or(if kind == AccountType::Equity { 3100 } else { 2100 });
        while accounts.iter().any(|a| a.code == code.to_string()) {
            code += 10;
        }
        Ok(self.create_account(actor, company_id, &code.to_string(), name, kind).await?.id)
    }

    async fn owner_paid_draft(&self, actor: &Actor, company_id: i64, expense: &OwnerPaidExpense, create: bool) -> StoreResult<(EntryDraft, String)> {
        let treatment = match expense.treatment.as_deref() {
            Some(t) if TREATMENTS.contains(&t) => t.to_string(),
            Some(_) => return invalid("the treatment is reimburse, contribution or loan"),
            None => self.owner_paid_settings(company_id).await?.default_treatment,
        };
        if expense.amount_cents <= 0 {
            return invalid("the amount paid must be more than zero");
        }
        let payee = expense.payee.split_whitespace().collect::<Vec<_>>().join(" ");
        if payee.is_empty() {
            return invalid("say who was paid");
        }
        let account: Option<Account> =
            sqlx::query_as("SELECT * FROM accounts WHERE id = ?1 AND company_id = ?2").bind(expense.expense_account_id).bind(company_id).fetch_optional(&self.pool).await?;
        match account {
            None => return not_found(format!("account {}", expense.expense_account_id)),
            Some(a) if a.kind != "expense" && a.kind != "asset" => return invalid(format!("{} {} is not an expense or asset account", a.code, a.name)),
            Some(_) => {}
        }
        if let Some(document_id) = expense.document_id {
            if self.document(company_id, document_id).await?.document.attached_to > 0 {
                return invalid("this document already supports a record, so the expense is in the books already");
            }
        }
        let credit = self.owner_paid_account(actor, company_id, &treatment, create).await?;
        let memo = expense.memo.trim();
        let draft = EntryDraft {
            entry_date: expense.entry_date,
            memo: format!("{payee}{}{memo} (paid personally by the owner, {})", if memo.is_empty() { "" } else { ": " }, words(&treatment)),
            lines: vec![
                LineDraft { account_id: expense.expense_account_id, amount_cents: expense.amount_cents, memo: String::new() },
                LineDraft { account_id: credit, amount_cents: -expense.amount_cents, memo: String::new() },
            ],
        };
        Ok((draft, payee))
    }

    /// Posts an expense the owner paid personally. The owner does this directly; an assistant uses `propose_owner_paid_expense`.
    pub async fn record_owner_paid_expense(&self, actor: &Actor, company_id: i64, expense: &OwnerPaidExpense) -> StoreResult<EntryPage> {
        ensure(actor, Action::Administer)?;
        let (draft, payee) = self.owner_paid_draft(actor, company_id, expense, true).await?;
        let entry = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let entry = post_entry(&mut tx, company_id, &draft, None, None, actor.token_id).await?;
            tx.commit().await?;
            entry
        };
        self.set_entry_payee(actor, company_id, entry, &payee).await?;
        if let Some(document_id) = expense.document_id {
            self.attach_document(actor, company_id, document_id, EvidenceTarget::Entry(entry), "the receipt for this expense, which the owner paid personally").await?;
        }
        self.entry_page(company_id, entry).await
    }

    /// The same entry as a proposal, for review. The treatment's account must exist already.
    pub async fn propose_owner_paid_expense(&self, actor: &Actor, company_id: i64, expense: &OwnerPaidExpense, rationale: &str) -> StoreResult<ProposalDetail> {
        ensure(actor, Action::Propose)?;
        let (draft, _) = self.owner_paid_draft(actor, company_id, expense, false).await?;
        let mut payload = serde_json::to_value(&draft).expect("draft serializes");
        if let Some(document_id) = expense.document_id {
            payload["document_id"] = document_id.into();
        }
        self.propose(actor, company_id, ProposalKind::JournalEntry, payload, rationale, None).await
    }
}
