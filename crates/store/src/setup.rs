//! Tokens, companies, accounts, bank accounts, period locks.

use skutrix_books_core::ledger::AccountDraft;
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{coa, AccountSubtype, AccountType, Actor, CoreError, EntityType, Feed, Role, TaxBasis};
use chrono::NaiveDate;
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

use crate::{not_found, now, Account, BankAccount, Company, IssuedToken, Rule, Store, StoreError, StoreResult};

fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

#[derive(Debug, Clone, Default)]
pub struct TokenRequest {
    pub label: String,
    pub agent_cli: Option<String>,
    pub agent_model: Option<String>,
    pub job_id: Option<String>,
    pub ttl_seconds: Option<i64>,
}

/// A token as shown to the owner. The secret itself is never stored, so it is not here.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct TokenInfo {
    pub id: i64,
    pub role: String,
    pub label: String,
    /// What the token is for: "connection" (an assistant the owner connected),
    /// "run" (minted for one job run), "app" (this app's own window), or "system".
    pub kind: String,
    /// "active", "revoked", or "expired".
    pub status: String,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
    pub last_used_at: Option<String>,
    /// Proposals made, and reviews decided, with this token.
    pub proposals: i64,
    pub reviews: i64,
}

/// The account in the books that an imported account's lines are posted to.
pub enum LedgerAccount {
    Existing(i64),
    /// Made together with the imported account, or not at all.
    New(AccountDraft),
}

/// Refuses an account that is incomplete, or whose code or name is taken.
pub(crate) async fn ensure_new_account(conn: &mut SqliteConnection, company_id: i64, draft: &AccountDraft) -> StoreResult<()> {
    draft.validate()?;
    let taken: Option<(String, String)> = sqlx::query_as("SELECT code, name FROM accounts WHERE company_id = ?1 AND (code = ?2 OR lower(name) = lower(?3))")
        .bind(company_id)
        .bind(draft.code.trim())
        .bind(draft.name.trim())
        .fetch_optional(&mut *conn)
        .await?;
    match taken {
        Some((code, name)) => Err(StoreError::Conflict(format!("an account with this code or name already exists: {code} {name}"))),
        None => Ok(()),
    }
}

pub(crate) async fn insert_account(conn: &mut SqliteConnection, company_id: i64, draft: &AccountDraft) -> StoreResult<i64> {
    let done = sqlx::query("INSERT INTO accounts (company_id, code, name, type, subtype) VALUES (?1, ?2, ?3, ?4, ?5)")
        .bind(company_id)
        .bind(draft.code.trim())
        .bind(draft.name.trim())
        .bind(draft.kind.as_str())
        .bind(draft.subtype.map(|s| s.as_str()))
        .execute(&mut *conn)
        .await?;
    Ok(done.last_insert_rowid())
}

impl Store {
    /// Every token, newest first.
    pub async fn tokens(&self, actor: &Actor) -> StoreResult<Vec<TokenInfo>> {
        ensure(actor, Action::Administer)?;
        Ok(sqlx::query_as(
            "SELECT t.id, t.role, t.label, t.created_at, t.expires_at, t.revoked_at, t.last_used_at,
                    CASE WHEN t.role = 'system' THEN 'system'
                         WHEN t.label = 'local-ui' AND t.role = 'human' THEN 'app'
                         WHEN EXISTS (SELECT 1 FROM job_runs r WHERE r.token_id = t.id) THEN 'run'
                         WHEN t.role = 'interactive' AND t.job_id LIKE 'chat-%' THEN 'run'
                         ELSE 'connection' END AS kind,
                    CASE WHEN t.revoked_at IS NOT NULL THEN 'revoked'
                         WHEN t.expires_at IS NOT NULL AND t.expires_at <= ?1 THEN 'expired'
                         ELSE 'active' END AS status,
                    (SELECT COUNT(*) FROM proposals p WHERE p.proposed_by = t.id) AS proposals,
                    (SELECT COUNT(*) FROM proposal_events e WHERE e.actor_id = t.id AND e.action IN ('approved','rejected','escalated')) AS reviews
             FROM api_tokens t ORDER BY t.id DESC",
        )
        .bind(now())
        .fetch_all(&self.pool)
        .await?)
    }

    /// Stops a token from working. The record stays, since proposals and reviews refer to it.
    pub async fn revoke_token(&self, actor: &Actor, id: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        if id == actor.token_id {
            return Err(CoreError::Invalid("this is the token you are using now; revoking it would lock you out".into()).into());
        }
        let role: Option<String> = sqlx::query_scalar("SELECT role FROM api_tokens WHERE id = ?1").bind(id).fetch_optional(&self.pool).await?;
        match role.as_deref() {
            None => return not_found(format!("token {id}")),
            Some("system") => return Err(CoreError::Invalid("the built-in rules engine has no token to revoke".into()).into()),
            Some(_) => {}
        }
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE api_tokens SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL").bind(now()).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Revokes a connection's token and issues a new one with the same role and label.
    pub async fn regenerate_token(&self, actor: &Actor, id: i64) -> StoreResult<IssuedToken> {
        ensure(actor, Action::Administer)?;
        let Some(old) = self.tokens(actor).await?.into_iter().find(|t| t.id == id) else {
            return not_found(format!("token {id}"));
        };
        if old.kind != "connection" {
            return Err(CoreError::Invalid("only an assistant connection's token can be regenerated".into()).into());
        }
        if old.status != "active" {
            return Err(CoreError::Invalid(format!("this token is already {}; create a new token instead", old.status)).into());
        }
        let (agent_cli, agent_model, job_id): (Option<String>, Option<String>, Option<String>) =
            sqlx::query_as("SELECT agent_cli, agent_model, job_id FROM api_tokens WHERE id = ?1").bind(id).fetch_one(&self.pool).await?;
        self.revoke_token(actor, id).await?;
        let role = Role::parse(&old.role).ok_or_else(|| CoreError::Invalid(format!("unknown role {}", old.role)))?;
        self.issue_token(role, TokenRequest { label: old.label, agent_cli, agent_model, job_id, ttl_seconds: None }).await
    }

    /// Creates a token without an authorization check. Callers that take
    /// requests from outside must use `create_token`.
    pub async fn issue_token(&self, role: Role, req: TokenRequest) -> StoreResult<IssuedToken> {
        if role == Role::System {
            return Err(CoreError::Invalid("system tokens cannot be issued".into()).into());
        }
        let mut bytes = [0u8; 32];
        rand::fill(&mut bytes);
        let token = format!("abk_{}", hex::encode(bytes));
        let expires_at = req
            .ttl_seconds
            .map(|s| (chrono::Utc::now() + chrono::Duration::seconds(s)).format("%Y-%m-%dT%H:%M:%SZ").to_string());
        let _guard = self.write.lock().await;
        let id = sqlx::query(
            "INSERT INTO api_tokens (token_hash, role, label, agent_cli, agent_model, job_id, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(hash_token(&token))
        .bind(role.as_str())
        .bind(&req.label)
        .bind(&req.agent_cli)
        .bind(&req.agent_model)
        .bind(&req.job_id)
        .bind(expires_at)
        .bind(now())
        .execute(&self.pool)
        .await?
        .last_insert_rowid();
        Ok(IssuedToken { id, token, role: role.as_str().into(), label: req.label })
    }

    pub async fn create_token(&self, actor: &Actor, role: Role, req: TokenRequest) -> StoreResult<IssuedToken> {
        ensure(actor, Action::Administer)?;
        if role == Role::Human || req.label == crate::UI_TOKEN_LABEL || req.job_id.as_deref().is_some_and(|id| id.starts_with("chat-")) {
            return Err(CoreError::Invalid("the app gives that kind of token only to itself".into()).into());
        }
        self.issue_token(role, req).await
    }

    /// Replaces the token used by the local UI. Earlier UI tokens stop working.
    pub async fn rotate_ui_token(&self) -> StoreResult<IssuedToken> {
        {
            let _guard = self.write.lock().await;
            sqlx::query("UPDATE api_tokens SET revoked_at = ?1 WHERE label = 'local-ui' AND revoked_at IS NULL")
                .bind(now())
                .execute(&self.pool)
                .await?;
        }
        self.issue_token(Role::Human, TokenRequest { label: crate::UI_TOKEN_LABEL.into(), ..Default::default() }).await
    }

    pub async fn authenticate(&self, token: &str) -> StoreResult<Option<Actor>> {
        type Row = (i64, String, String, Option<String>, Option<String>);
        let row: Option<Row> = sqlx::query_as(
            "SELECT id, role, label, job_id, last_used_at FROM api_tokens
             WHERE token_hash = ?1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?2)",
        )
        .bind(hash_token(token))
        .bind(now())
        .fetch_optional(&self.pool)
        .await?;
        // Note the use, at most once a minute so that reads stay reads.
        if let Some((id, .., last_used)) = &row {
            let minute = &now()[..16];
            if last_used.as_deref().is_none_or(|t| !t.starts_with(minute)) {
                let _guard = self.write.lock().await;
                sqlx::query("UPDATE api_tokens SET last_used_at = ?1 WHERE id = ?2").bind(now()).bind(id).execute(&self.pool).await?;
            }
        }
        Ok(row.and_then(|(token_id, role, label, job_id, _)| {
            let role = Role::parse(&role)?;
            (role != Role::System).then_some(Actor { token_id, role, label, job_id })
        }))
    }

    /// Creates a company with the starter chart of accounts for its entity type.
    pub async fn create_company(&self, actor: &Actor, name: &str, entity: EntityType, basis: TaxBasis) -> StoreResult<Company> {
        self.create_company_with(actor, name, entity, basis, true).await
    }

    /// `starter_accounts: false` leaves the chart empty, for books brought
    /// over from another system with their own accounts.
    pub async fn create_company_with(&self, actor: &Actor, name: &str, entity: EntityType, basis: TaxBasis, starter_accounts: bool) -> StoreResult<Company> {
        ensure(actor, Action::Administer)?;
        if name.trim().is_empty() {
            return Err(CoreError::Invalid("company name is required".into()).into());
        }
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        let id = sqlx::query("INSERT INTO companies (name, entity_type, tax_basis, created_at) VALUES (?1, ?2, ?3, ?4)")
            .bind(name.trim())
            .bind(entity.as_str())
            .bind(basis.as_str())
            .bind(now())
            .execute(&mut *tx)
            .await?
            .last_insert_rowid();
        for account in coa::starter_accounts(entity).into_iter().filter(|_| starter_accounts) {
            let draft = AccountDraft { code: account.code.into(), name: account.name.into(), kind: account.kind, subtype: account.subtype };
            insert_account(&mut tx, id, &draft).await?;
        }
        tx.commit().await?;
        self.company(id).await
    }

    pub async fn companies(&self) -> StoreResult<Vec<Company>> {
        Ok(sqlx::query_as("SELECT * FROM companies ORDER BY id").fetch_all(&self.pool).await?)
    }

    pub async fn company(&self, id: i64) -> StoreResult<Company> {
        match sqlx::query_as("SELECT * FROM companies WHERE id = ?1").bind(id).fetch_optional(&self.pool).await? {
            Some(c) => Ok(c),
            None => not_found(format!("company {id}")),
        }
    }

    pub async fn accounts(&self, company_id: i64) -> StoreResult<Vec<Account>> {
        Ok(sqlx::query_as("SELECT * FROM accounts WHERE company_id = ?1 ORDER BY code")
            .bind(company_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn create_account(&self, actor: &Actor, company_id: i64, code: &str, name: &str, kind: AccountType) -> StoreResult<Account> {
        self.add_account(actor, company_id, &AccountDraft { code: code.into(), name: name.into(), kind, subtype: None }).await
    }

    pub async fn add_account(&self, actor: &Actor, company_id: i64, draft: &AccountDraft) -> StoreResult<Account> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        ensure_new_account(&mut tx, company_id, draft).await?;
        let id = insert_account(&mut tx, company_id, draft).await?;
        tx.commit().await?;
        Ok(sqlx::query_as("SELECT * FROM accounts WHERE id = ?1").bind(id).fetch_one(&self.pool).await?)
    }

    /// Says whether an asset account is a bank account, or a liability a credit card. Its type, and so its place in
    /// the reports, stays.
    pub async fn set_account_subtype(&self, actor: &Actor, id: i64, subtype: Option<AccountSubtype>) -> StoreResult<Account> {
        ensure(actor, Action::Administer)?;
        let _guard = self.write.lock().await;
        let account: Option<Account> = sqlx::query_as("SELECT * FROM accounts WHERE id = ?1").bind(id).fetch_optional(&self.pool).await?;
        let Some(mut account) = account else { return not_found(format!("account {id}")) };
        if subtype.is_some_and(|s| s.kind().as_str() != account.kind) {
            return Err(CoreError::Invalid("a bank account is an asset account, and a credit card is a liability account".into()).into());
        }
        let feeds: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bank_accounts WHERE ledger_account_id = ?1 AND feed = 'bank'").bind(id).fetch_one(&self.pool).await?;
        if subtype.is_none() && feeds > 0 {
            return Err(StoreError::Conflict("bank transactions are imported into this account, so it stays a bank or card account".into()));
        }
        account.subtype = subtype.map(|s| s.as_str().to_string());
        sqlx::query("UPDATE accounts SET subtype = ?1 WHERE id = ?2").bind(&account.subtype).bind(id).execute(&self.pool).await?;
        Ok(account)
    }

    /// Renames an account, or turns it on or off. An account that is off
    /// takes no new postings; its history stays.
    pub async fn update_account(&self, actor: &Actor, id: i64, name: Option<&str>, is_active: Option<bool>) -> StoreResult<Account> {
        ensure(actor, Action::Administer)?;
        if name.is_some_and(|n| n.trim().is_empty() || n.len() > 120) {
            return Err(CoreError::Invalid("an account name is required, up to 120 characters".into()).into());
        }
        let _guard = self.write.lock().await;
        let done = sqlx::query("UPDATE accounts SET name = COALESCE(?1, name), is_active = COALESCE(?2, is_active) WHERE id = ?3")
            .bind(name.map(str::trim))
            .bind(is_active)
            .bind(id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return not_found(format!("account {id}"));
        }
        Ok(sqlx::query_as("SELECT * FROM accounts WHERE id = ?1").bind(id).fetch_one(&self.pool).await?)
    }

    pub async fn bank_accounts(&self, company_id: i64) -> StoreResult<Vec<BankAccount>> {
        Ok(sqlx::query_as("SELECT b.*, EXISTS (SELECT 1 FROM connections c WHERE c.bank_account_id = b.id) AS connected FROM bank_accounts b WHERE b.company_id = ?1 ORDER BY b.id")
            .bind(company_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn create_bank_account(
        &self,
        actor: &Actor,
        company_id: i64,
        name: &str,
        institution: &str,
        ledger_account_id: i64,
    ) -> StoreResult<BankAccount> {
        self.create_feed_account(actor, company_id, name, institution, LedgerAccount::Existing(ledger_account_id), Feed::Bank).await
    }

    /// An account whose lines are imported from files: a bank or card, or a Stripe balance.
    pub async fn create_feed_account(
        &self,
        actor: &Actor,
        company_id: i64,
        name: &str,
        institution: &str,
        ledger_account: LedgerAccount,
        feed: Feed,
    ) -> StoreResult<BankAccount> {
        ensure(actor, Action::Administer)?;
        if name.trim().is_empty() {
            return Err(CoreError::Invalid("bank account name is required".into()).into());
        }
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        let taken: Option<i64> = sqlx::query_scalar("SELECT id FROM bank_accounts WHERE company_id = ?1 AND name = ?2").bind(company_id).bind(name.trim()).fetch_optional(&mut *tx).await?;
        if taken.is_some() {
            return Err(StoreError::Conflict(format!("there is already a bank account named {}", name.trim())));
        }
        let ledger_account_id = match ledger_account {
            LedgerAccount::Existing(id) => id,
            LedgerAccount::New(draft) => {
                ensure_new_account(&mut tx, company_id, &draft).await?;
                insert_account(&mut tx, company_id, &draft).await?
            }
        };
        let ledger: Option<(i64, String)> = sqlx::query_as("SELECT company_id, type FROM accounts WHERE id = ?1")
            .bind(ledger_account_id)
            .fetch_optional(&mut *tx)
            .await?;
        match ledger {
            Some((owner, kind)) if owner == company_id && (kind == "asset" || kind == "liability") => {}
            Some(_) => {
                return Err(CoreError::Invalid("the ledger account must be an asset or liability account of this company".into()).into())
            }
            None => return not_found(format!("account {ledger_account_id}")),
        }
        if feed == Feed::Bank {
            sqlx::query("UPDATE accounts SET subtype = CASE type WHEN 'asset' THEN 'bank' ELSE 'credit_card' END WHERE id = ?1").bind(ledger_account_id).execute(&mut *tx).await?;
        }
        let id = sqlx::query("INSERT INTO bank_accounts (company_id, name, institution, ledger_account_id, feed) VALUES (?1, ?2, ?3, ?4, ?5)")
            .bind(company_id)
            .bind(name.trim())
            .bind(institution.trim())
            .bind(ledger_account_id)
            .bind(feed.as_str())
            .execute(&mut *tx)
            .await?
            .last_insert_rowid();
        tx.commit().await?;
        Ok(sqlx::query_as("SELECT b.*, EXISTS (SELECT 1 FROM connections c WHERE c.bank_account_id = b.id) AS connected FROM bank_accounts b WHERE b.id = ?1").bind(id).fetch_one(&self.pool).await?)
    }

    pub async fn rules(&self, company_id: i64) -> StoreResult<Vec<Rule>> {
        Ok(sqlx::query_as("SELECT id, company_id, pattern, account_id, memo, is_active FROM rules WHERE company_id = ?1 ORDER BY pattern")
            .bind(company_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Changes the company's details. Posted entries are not touched: the
    /// entity type and accounting method tell people and assistants how to
    /// keep the books from here on.
    pub async fn update_company(&self, actor: &Actor, company_id: i64, settings: crate::CompanySettings) -> StoreResult<Company> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        let invalid = |what: &str| Err(CoreError::Invalid(what.into()).into());
        let name = settings.name.trim();
        if name.is_empty() {
            return invalid("company name is required");
        }
        if !(1..=12).contains(&settings.fiscal_year_end_month) {
            return invalid("the fiscal year must end in a month from 1 to 12");
        }
        let digits: String = settings.tax_id.chars().filter(|c| c.is_ascii_digit()).collect();
        let stray = settings.tax_id.chars().any(|c| !c.is_ascii_digit() && c != '-' && !c.is_whitespace());
        let tax_id = match (digits.len(), stray) {
            (0, false) => String::new(),
            (9, false) => format!("{}-{}", &digits[..2], &digits[2..]),
            _ => return invalid("an employer identification number has nine digits, like 12-3456789; leave it empty if there is none"),
        };
        for (what, text, most) in [("name", name, 200), ("legal name", settings.legal_name.trim(), 200), ("state", settings.state.trim(), 60), ("address", settings.address.trim(), 500)] {
            if text.chars().count() > most {
                return invalid(&format!("the {what} is longer than {most} characters"));
            }
        }
        let _guard = self.write.lock().await;
        sqlx::query(
            "UPDATE companies SET name = ?1, legal_name = ?2, entity_type = ?3, tax_basis = ?4, tax_id = ?5, state = ?6, address = ?7, fiscal_year_end_month = ?8
             WHERE id = ?9",
        )
        .bind(name)
        .bind(settings.legal_name.trim())
        .bind(settings.entity_type.as_str())
        .bind(settings.tax_basis.as_str())
        .bind(tax_id)
        .bind(settings.state.trim())
        .bind(settings.address.trim())
        .bind(settings.fiscal_year_end_month)
        .bind(company_id)
        .execute(&self.pool)
        .await?;
        drop(_guard);
        self.company(company_id).await
    }

    /// Locks the books through `date`. The lock can only move forward.
    pub async fn lock_period(&self, actor: &Actor, company_id: i64, date: NaiveDate) -> StoreResult<Company> {
        ensure(actor, Action::Administer)?;
        let company = self.company(company_id).await?;
        let date = date.format("%Y-%m-%d").to_string();
        if company.locked_through.as_deref().is_some_and(|current| date.as_str() < current) {
            return Err(CoreError::Invalid("the period lock can only move forward".into()).into());
        }
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE companies SET locked_through = ?1 WHERE id = ?2")
            .bind(&date)
            .bind(company_id)
            .execute(&self.pool)
            .await?;
        drop(_guard);
        self.company(company_id).await
    }
}
