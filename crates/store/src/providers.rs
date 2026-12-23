//! How the owner has set up each agent CLI, and the tokens of the chats held with them in the app.

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError, Role};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::jobs::{checked_effort, checked_model};
use crate::{now, IssuedToken, Store, StoreResult, TokenRequest};

/// What pays for an agent CLI's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum Billing {
    /// The plan the owner is signed in to the CLI with.
    Subscription,
    /// The API key in the environment, or the one the CLI is signed in with.
    ApiKey,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ProviderSetting {
    pub provider: String,
    pub billing: Billing,
    /// Where the CLI is, when it is not found by its name.
    pub program: Option<String>,
    pub chat_model: Option<String>,
    pub chat_effort: Option<String>,
}

/// A change to a provider's settings. Unset fields keep their value and an empty text clears one.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProviderPatch {
    pub billing: Option<Billing>,
    pub program: Option<String>,
    pub chat_model: Option<String>,
    pub chat_effort: Option<String>,
}

impl Store {
    pub async fn provider_setting(&self, provider: &str) -> StoreResult<ProviderSetting> {
        let saved = sqlx::query_as("SELECT provider, billing, program, chat_model, chat_effort FROM assistant_providers WHERE provider = ?1").bind(provider).fetch_optional(&self.pool).await?;
        Ok(saved.unwrap_or_else(|| ProviderSetting { provider: provider.into(), billing: Billing::Subscription, program: None, chat_model: None, chat_effort: None }))
    }

    pub async fn update_provider_setting(&self, actor: &Actor, provider: &str, patch: ProviderPatch) -> StoreResult<ProviderSetting> {
        ensure(actor, Action::Administer)?;
        let mut setting = self.provider_setting(provider).await?;
        if let Some(billing) = patch.billing {
            setting.billing = billing;
        }
        if let Some(program) = patch.program {
            // Explorer's "Copy as path" puts the path in quotes.
            let program = program.trim().trim_matches('"').trim().to_string();
            if !program.is_empty() && !std::path::Path::new(&program).is_file() {
                return Err(CoreError::Invalid(format!("there is no program at {program}")).into());
            }
            setting.program = Some(program).filter(|p| !p.is_empty());
        }
        if let Some(model) = patch.chat_model {
            setting.chat_model = checked_model(&model)?;
        }
        if let Some(effort) = patch.chat_effort {
            setting.chat_effort = checked_effort(&effort)?;
        }
        let _guard = self.write.lock().await;
        sqlx::query(
            "INSERT INTO assistant_providers (provider, billing, program, chat_model, chat_effort) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (provider) DO UPDATE SET billing = excluded.billing, program = excluded.program, chat_model = excluded.chat_model, chat_effort = excluded.chat_effort",
        )
        .bind(provider)
        .bind(setting.billing)
        .bind(&setting.program)
        .bind(&setting.chat_model)
        .bind(&setting.chat_effort)
        .execute(&self.pool)
        .await?;
        Ok(setting)
    }

    // ---- Used by the app for the chat in its window, which like the harness is the app itself. ----

    /// A token for one chat in the app. It works until `end_chats`.
    pub async fn issue_chat_token(&self, cli: &str, name: &str) -> StoreResult<IssuedToken> {
        let mut id = [0u8; 6];
        rand::fill(&mut id);
        self.issue_token(Role::Interactive, TokenRequest { label: format!("{name} in the app"), agent_cli: Some(cli.into()), job_id: Some(format!("chat-{}", hex::encode(id))), ..Default::default() }).await
    }

    /// Revokes the token of a chat that has ended.
    pub async fn end_chat(&self, token_id: i64) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE api_tokens SET revoked_at = ?1 WHERE id = ?2 AND job_id LIKE 'chat-%' AND revoked_at IS NULL").bind(now()).bind(token_id).execute(&self.pool).await?;
        Ok(())
    }

    /// Revokes the token of every chat, including one a previous process was stopped in.
    pub async fn end_chats(&self) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE api_tokens SET revoked_at = ?1 WHERE job_id LIKE 'chat-%' AND role = 'interactive' AND revoked_at IS NULL").bind(now()).execute(&self.pool).await?;
        Ok(())
    }

    /// Whether the owner is there while this caller works: in a chat, or in a job only they can start.
    /// A job that started by itself must not take over the window or wait for an answer.
    pub async fn is_attended(&self, actor: &Actor) -> StoreResult<bool> {
        match actor.role {
            Role::Interactive => Ok(true),
            Role::Maker => {
                let job: Option<String> = sqlx::query_scalar("SELECT job_key FROM job_runs WHERE token_id = ?1 AND status = 'running'").bind(actor.token_id).fetch_optional(&self.pool).await?;
                Ok(job.and_then(|key| skutrix_books_core::jobs::JobKey::parse(&key)).is_some_and(|key| key.needs_browser()))
            }
            _ => Ok(false),
        }
    }

    /// Whether a token still works. A question asked with one that does not has nobody waiting for its answer.
    pub async fn token_works(&self, id: i64) -> StoreResult<bool> {
        Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM api_tokens WHERE id = ?1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?2))").bind(id).bind(now()).fetch_one(&self.pool).await?)
    }
}
