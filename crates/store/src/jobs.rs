//! Job settings and run records. The harness executes runs; this module is
//! the queue and the history.

use skutrix_books_core::jobs::{AutoRunState, JobKey, JobStatus, JobTrigger, MAX_CONSECUTIVE_FAILURES};
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::setup::TokenRequest;
use crate::{not_found, now, Store, StoreError, StoreResult};

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct JobSetting {
    pub job_key: String,
    pub auto: bool,
    pub cli: String,
    pub model: Option<String>,
    /// Thinking effort passed to the CLI, e.g. "low" or "high". None means the CLI's default.
    pub effort: Option<String>,
    pub cooldown_minutes: i64,
    pub timeout_minutes: i64,
}

/// A change to a job's settings; unset fields keep their value.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct JobSettingPatch {
    pub auto: Option<bool>,
    pub cli: Option<String>,
    /// An empty string clears the model, meaning the CLI's default.
    pub model: Option<String>,
    /// An empty string clears the effort, meaning the CLI's default.
    pub effort: Option<String>,
    pub cooldown_minutes: Option<i64>,
    pub timeout_minutes: Option<i64>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct JobRun {
    pub id: i64,
    pub company_id: i64,
    pub job_key: String,
    pub role: String,
    pub trigger: String,
    pub status: String,
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i64>,
    pub work_before: Option<i64>,
    pub work_after: Option<i64>,
    pub summary: Option<String>,
    pub error: Option<String>,
    /// Only filled when a single run is fetched.
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

/// A job as shown to the owner: what it is, how it is set up, and what is waiting.
#[derive(Debug, Clone, Serialize)]
pub struct JobOverview {
    pub key: &'static str,
    pub role: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub setting: JobSetting,
    pub pending_work: i64,
    pub active_run: Option<JobRun>,
    pub last_run: Option<JobRun>,
    /// True when automatic runs have stopped after repeated failures.
    pub paused_after_failures: bool,
    /// True for a job that drives the owner's browser: started by hand only.
    pub needs_browser: bool,
}

/// What the harness needs to launch a run.
#[derive(Debug, Clone)]
pub struct StartedRun {
    pub run: JobRun,
    pub token: String,
    pub prompt: String,
    pub timeout: std::time::Duration,
}

const RUN_COLUMNS: &str = "id, company_id, job_key, role, trigger, status, cli, model, effort, queued_at, started_at, finished_at,
     exit_code, work_before, work_after, summary, error";

fn parse_key(key: &str) -> StoreResult<JobKey> {
    JobKey::parse(key).ok_or_else(|| StoreError::Core(CoreError::Invalid(format!("unknown job {key:?}; jobs are 'categorize', 'review', 'reconcile', 'documents' and 'fetch'"))))
}

/// A model name safe to hand to a CLI; nothing typed means the CLI's own default.
pub(crate) fn checked_model(model: &str) -> StoreResult<Option<String>> {
    let model = model.trim();
    if model.len() > 80 || model.starts_with('-') || !model.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/@[]".contains(c)) {
        return Err(CoreError::Invalid("model must be a single model name".into()).into());
    }
    Ok(Some(model.to_string()).filter(|m| !m.is_empty()))
}

/// The same for a thinking effort.
pub(crate) fn checked_effort(effort: &str) -> StoreResult<Option<String>> {
    let effort = effort.trim().to_lowercase();
    if effort.len() > 20 || !effort.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(CoreError::Invalid("effort must be a single word such as low, medium, high, xhigh or max".into()).into());
    }
    Ok(Some(effort).filter(|e| !e.is_empty()))
}

impl Store {
    pub async fn job_setting(&self, company_id: i64, key: JobKey) -> StoreResult<JobSetting> {
        let saved: Option<JobSetting> = sqlx::query_as(
            "SELECT job_key, auto, cli, model, effort, cooldown_minutes, timeout_minutes FROM job_settings WHERE company_id = ?1 AND job_key = ?2",
        )
        .bind(company_id)
        .bind(key.as_str())
        .fetch_optional(&self.pool)
        .await?;
        Ok(saved.unwrap_or(JobSetting {
            job_key: key.as_str().into(),
            auto: false,
            cli: "claude".into(),
            model: None,
            effort: None,
            cooldown_minutes: 15,
            timeout_minutes: key.default_timeout_minutes(),
        }))
    }

    pub async fn update_job_setting(&self, actor: &Actor, company_id: i64, key: &str, patch: JobSettingPatch) -> StoreResult<JobSetting> {
        ensure(actor, Action::Administer)?;
        let key = parse_key(key)?;
        self.company(company_id).await?;
        let mut setting = self.job_setting(company_id, key).await?;
        if let Some(auto) = patch.auto {
            setting.auto = auto;
        }
        if let Some(cli) = patch.cli {
            if cli.trim().is_empty() {
                return Err(CoreError::Invalid("cli cannot be empty".into()).into());
            }
            setting.cli = cli.trim().to_string();
        }
        if setting.auto && key.needs_browser() {
            return Err(CoreError::Invalid("this job uses your browser, so it runs only when you start it".into()).into());
        }
        if let Some(model) = patch.model {
            setting.model = checked_model(&model)?;
        }
        if let Some(effort) = patch.effort {
            setting.effort = checked_effort(&effort)?;
        }
        if let Some(minutes) = patch.cooldown_minutes {
            setting.cooldown_minutes = minutes;
        }
        if let Some(minutes) = patch.timeout_minutes {
            setting.timeout_minutes = minutes;
        }
        if setting.cooldown_minutes < 1 || !(1..=120).contains(&setting.timeout_minutes) {
            return Err(CoreError::Invalid("cooldown must be at least 1 minute and timeout between 1 and 120 minutes".into()).into());
        }
        let _guard = self.write.lock().await;
        sqlx::query(
            "INSERT INTO job_settings (company_id, job_key, auto, cli, model, cooldown_minutes, timeout_minutes, effort)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (company_id, job_key) DO UPDATE SET
                 auto = excluded.auto, cli = excluded.cli, model = excluded.model, effort = excluded.effort,
                 cooldown_minutes = excluded.cooldown_minutes, timeout_minutes = excluded.timeout_minutes",
        )
        .bind(company_id)
        .bind(key.as_str())
        .bind(setting.auto)
        .bind(&setting.cli)
        .bind(&setting.model)
        .bind(setting.cooldown_minutes)
        .bind(setting.timeout_minutes)
        .bind(&setting.effort)
        .execute(&self.pool)
        .await?;
        Ok(setting)
    }

    /// How many items are waiting for a job.
    pub async fn pending_work(&self, company_id: i64, key: JobKey) -> StoreResult<i64> {
        let sql = match key {
            JobKey::Reconcile => return self.statements_to_fix(company_id).await,
            JobKey::Documents => return self.documents_to_look_at(company_id).await,
            JobKey::Fetch => return Ok(self.missing_documents(company_id, &crate::MissingFilter::default()).await?.count),
            JobKey::Categorize => {
                "SELECT COUNT(*) FROM bank_transactions t WHERE t.company_id = ?1 AND NOT EXISTS (
                     SELECT 1 FROM proposals p WHERE p.bank_transaction_id = t.id AND p.status IN ('proposed','escalated','posted'))
               AND NOT EXISTS (SELECT 1 FROM bank_matches m WHERE m.bank_transaction_id = t.id)
               AND NOT EXISTS (SELECT 1 FROM bank_exclusions x WHERE x.bank_transaction_id = t.id)"
            }
            // What only waits for its document is for the reviewer once that has arrived.
            JobKey::Review => {
                let sql = format!("SELECT COUNT(*) FROM proposals p WHERE p.company_id = ?1 AND p.status = 'proposed' AND NOT {}", crate::missing::waits_for_document());
                return Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(company_id).fetch_one(&self.pool).await?);
            }
        };
        Ok(sqlx::query_scalar(sql).bind(company_id).fetch_one(&self.pool).await?)
    }

    async fn runs_where(&self, company_id: i64, key: JobKey, active: bool) -> StoreResult<Option<JobRun>> {
        let filter = if active { "status IN ('queued','running')" } else { "status NOT IN ('queued','running')" };
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {RUN_COLUMNS} FROM job_runs WHERE company_id = ?1 AND job_key = ?2 AND {filter} ORDER BY id DESC LIMIT 1"
        )))
        .bind(company_id)
        .bind(key.as_str())
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn consecutive_failures(&self, company_id: i64, key: JobKey) -> StoreResult<i64> {
        let recent: Vec<String> = sqlx::query_scalar(
            "SELECT status FROM job_runs WHERE company_id = ?1 AND job_key = ?2 AND status NOT IN ('queued','running') ORDER BY id DESC LIMIT ?3",
        )
        .bind(company_id)
        .bind(key.as_str())
        .bind(MAX_CONSECUTIVE_FAILURES)
        .fetch_all(&self.pool)
        .await?;
        Ok(recent.iter().take_while(|s| s.as_str() != "succeeded").count() as i64)
    }

    async fn overview(&self, company_id: i64, key: JobKey) -> StoreResult<JobOverview> {
        Ok(JobOverview {
            key: key.as_str(),
            role: key.role().as_str(),
            title: key.title(),
            description: key.description(),
            setting: self.job_setting(company_id, key).await?,
            pending_work: self.pending_work(company_id, key).await?,
            active_run: self.runs_where(company_id, key, true).await?,
            last_run: self.runs_where(company_id, key, false).await?,
            paused_after_failures: self.consecutive_failures(company_id, key).await? >= MAX_CONSECUTIVE_FAILURES,
            needs_browser: key.needs_browser(),
        })
    }

    pub async fn jobs(&self, actor: &Actor, company_id: i64) -> StoreResult<Vec<JobOverview>> {
        ensure(actor, Action::RunJobs)?;
        self.company(company_id).await?;
        let mut jobs = Vec::new();
        for key in JobKey::ALL {
            jobs.push(self.overview(company_id, *key).await?);
        }
        Ok(jobs)
    }

    async fn insert_run(&self, company_id: i64, key: JobKey, trigger: JobTrigger, requested_by: Option<i64>) -> StoreResult<JobRun> {
        let setting = self.job_setting(company_id, key).await?;
        let _guard = self.write.lock().await;
        let id = sqlx::query(
            "INSERT INTO job_runs (company_id, job_key, role, trigger, requested_by, status, cli, model, queued_at, effort)
             VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8, ?9)",
        )
        .bind(company_id)
        .bind(key.as_str())
        .bind(key.role().as_str())
        .bind(trigger.as_str())
        .bind(requested_by)
        .bind(&setting.cli)
        .bind(&setting.model)
        .bind(now())
        .bind(&setting.effort)
        .execute(&self.pool)
        .await
        .map_err(|e| match StoreError::from(e) {
            StoreError::Conflict(_) => StoreError::Conflict(format!("the '{}' job is already queued or running", key.as_str())),
            other => other,
        })?
        .last_insert_rowid();
        drop(_guard);
        self.run_without_transcript(id).await
    }

    /// Queues a job at a person's or a chat session's request. When it is already queued or running, returns that run.
    pub async fn request_job(&self, actor: &Actor, company_id: i64, key: &str) -> StoreResult<JobRun> {
        ensure(actor, Action::RunJobs)?;
        let key = parse_key(key)?;
        self.company(company_id).await?;
        if key.needs_browser() && actor.role != skutrix_books_core::Role::Human {
            return Err(CoreError::Invalid("this job uses the owner's browser, so only the owner can start it, on the Missing documents page".into()).into());
        }
        let trigger = if actor.role == skutrix_books_core::Role::Human { JobTrigger::Manual } else { JobTrigger::Requested };
        loop {
            match self.insert_run(company_id, key, trigger, Some(actor.token_id)).await {
                // Started in the meantime, by its automatic setting for instance. What was asked for is happening.
                Err(StoreError::Conflict(_)) => {
                    if let Some(under_way) = self.runs_where(company_id, key, true).await? {
                        return Ok(under_way);
                    }
                }
                done => return done,
            }
        }
    }

    /// Queues the review of what an assistant has read from a statement. Whoever had it read waits for the check as well.
    pub(crate) async fn queue_review(&self, company_id: i64) -> StoreResult<()> {
        match self.insert_run(company_id, JobKey::Review, JobTrigger::Auto, None).await {
            Ok(_) | Err(StoreError::Conflict(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Queues the documents job when kept documents wait for someone to look at them.
    /// Used by the app itself after it collects documents. False when nothing waits or the job is already under way.
    pub async fn queue_document_look(&self, company_id: i64) -> StoreResult<bool> {
        if self.documents_to_look_at(company_id).await? == 0 {
            return Ok(false);
        }
        match self.insert_run(company_id, JobKey::Documents, JobTrigger::Auto, None).await {
            Ok(_) => Ok(true),
            Err(StoreError::Conflict(_)) => Ok(false),
            Err(other) => Err(other),
        }
    }

    async fn run_without_transcript(&self, id: i64) -> StoreResult<JobRun> {
        match sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {RUN_COLUMNS} FROM job_runs WHERE id = ?1"))).bind(id).fetch_optional(&self.pool).await? {
            Some(run) => Ok(run),
            None => not_found(format!("job run {id}")),
        }
    }

    pub async fn job_runs(&self, actor: &Actor, company_id: i64, limit: i64) -> StoreResult<Vec<JobRun>> {
        ensure(actor, Action::RunJobs)?;
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {RUN_COLUMNS} FROM job_runs WHERE company_id = ?1 ORDER BY id DESC LIMIT ?2")))
            .bind(company_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?)
    }

    /// One run with its transcript.
    pub async fn job_run(&self, actor: &Actor, id: i64) -> StoreResult<JobRun> {
        ensure(actor, Action::RunJobs)?;
        match sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {RUN_COLUMNS}, transcript FROM job_runs WHERE id = ?1")))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
        {
            Some(run) => Ok(run),
            None => not_found(format!("job run {id}")),
        }
    }

    // ---- Used by the harness. These take no actor: the harness is the app itself. ----

    /// Queues every automatic job that is due. Returns how many were queued.
    pub async fn queue_due_jobs(&self, at: DateTime<Utc>) -> StoreResult<i64> {
        let due: Vec<(i64, String)> = sqlx::query_as("SELECT company_id, job_key FROM job_settings WHERE auto = 1").fetch_all(&self.pool).await?;
        let mut queued = 0;
        for (company_id, key) in due {
            let key = parse_key(&key)?;
            let overview = self.overview(company_id, key).await?;
            let last = overview.last_run.as_ref();
            let state = AutoRunState {
                auto: true,
                pending_work: overview.pending_work,
                has_active_run: overview.active_run.is_some(),
                last_finished_at: last
                    .and_then(|r| r.finished_at.as_deref())
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .map(|t| t.with_timezone(&Utc)),
                work_after_last_run: last.and_then(|r| r.work_after),
                consecutive_failures: self.consecutive_failures(company_id, key).await?,
                cooldown: Duration::minutes(overview.setting.cooldown_minutes),
            };
            if skutrix_books_core::jobs::should_auto_run(at, &state) {
                match self.insert_run(company_id, key, JobTrigger::Auto, None).await {
                    Ok(_) => queued += 1,
                    Err(StoreError::Conflict(_)) => {}
                    Err(other) => return Err(other),
                }
            }
        }
        Ok(queued)
    }

    /// Takes the oldest queued run, mints its single-use token, and marks it running.
    pub async fn start_next_run(&self) -> StoreResult<Option<StartedRun>> {
        let next: Option<i64> = sqlx::query_scalar("SELECT id FROM job_runs WHERE status = 'queued' ORDER BY id LIMIT 1").fetch_optional(&self.pool).await?;
        let Some(id) = next else { return Ok(None) };
        let run = self.run_without_transcript(id).await?;
        let key = parse_key(&run.job_key)?;
        let setting = self.job_setting(run.company_id, key).await?;
        let company = self.company(run.company_id).await?;
        let work_before = self.pending_work(run.company_id, key).await?;
        let timeout = std::time::Duration::from_secs(setting.timeout_minutes as u64 * 60);
        // The token outlives the run only briefly, and is revoked as soon as the run ends.
        let issued = self
            .issue_token(
                key.role(),
                TokenRequest {
                    label: format!("{} job, run #{id}", key.as_str()),
                    agent_cli: Some(run.cli.clone()),
                    agent_model: run.model.clone(),
                    job_id: Some(format!("run-{id}")),
                    ttl_seconds: Some(timeout.as_secs() as i64 + 120),
                },
            )
            .await?;
        {
            let _guard = self.write.lock().await;
            sqlx::query("UPDATE job_runs SET status = 'running', started_at = ?1, token_id = ?2, work_before = ?3 WHERE id = ?4 AND status = 'queued'")
                .bind(now())
                .bind(issued.id)
                .bind(work_before)
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        Ok(Some(StartedRun {
            run: self.run_without_transcript(id).await?,
            token: issued.token,
            prompt: key.prompt(company.id, &company.name),
            timeout,
        }))
    }

    /// Stops a run at the owner's request. One still queued ends at once; a running one is ended by the harness,
    /// which sees the request within a few seconds.
    pub async fn stop_job_run(&self, actor: &Actor, company_id: i64, id: i64) -> StoreResult<JobRun> {
        ensure(actor, Action::Administer)?;
        let run = self.run_without_transcript(id).await?;
        if run.company_id != company_id {
            return crate::not_found(format!("job run {id}"));
        }
        {
            let _guard = self.write.lock().await;
            sqlx::query("UPDATE job_runs SET status = 'failed', finished_at = ?1, error = 'Stopped by the owner before it started.' WHERE id = ?2 AND status = 'queued'")
                .bind(now())
                .bind(id)
                .execute(&self.pool)
                .await?;
            sqlx::query("UPDATE job_runs SET stop_requested = 1 WHERE id = ?1 AND status = 'running'").bind(id).execute(&self.pool).await?;
        }
        self.run_without_transcript(id).await
    }

    /// Whether the owner has asked for this run to stop.
    pub async fn stop_requested(&self, id: i64) -> StoreResult<bool> {
        Ok(sqlx::query_scalar("SELECT stop_requested FROM job_runs WHERE id = ?1").bind(id).fetch_optional(&self.pool).await?.unwrap_or(false))
    }

    /// Records how a run ended and revokes its token.
    pub async fn finish_run(
        &self,
        id: i64,
        status: JobStatus,
        exit_code: Option<i64>,
        summary: Option<&str>,
        error: Option<&str>,
        transcript: &str,
    ) -> StoreResult<JobRun> {
        let run = self.run_without_transcript(id).await?;
        let work_after = self.pending_work(run.company_id, parse_key(&run.job_key)?).await?;
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        sqlx::query("UPDATE api_tokens SET revoked_at = ?1 WHERE id = (SELECT token_id FROM job_runs WHERE id = ?2) AND revoked_at IS NULL")
            .bind(now())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE job_runs SET status = ?1, finished_at = ?2, exit_code = ?3, summary = ?4, error = ?5, transcript = ?6, work_after = ?7
             WHERE id = ?8 AND status = 'running'",
        )
        .bind(status.as_str())
        .bind(now())
        .bind(exit_code)
        .bind(summary)
        .bind(error)
        .bind(transcript)
        .bind(work_after)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        drop(_guard);
        self.run_without_transcript(id).await
    }

    /// Whether an agent is at work now, in any company.
    pub async fn run_in_progress(&self) -> StoreResult<bool> {
        Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM job_runs WHERE status = 'running')").fetch_one(&self.pool).await?)
    }

    /// Fails runs left 'running' by a previous process and revokes their tokens.
    pub async fn fail_interrupted_runs(&self) -> StoreResult<u64> {
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        sqlx::query("UPDATE api_tokens SET revoked_at = ?1 WHERE revoked_at IS NULL AND id IN (SELECT token_id FROM job_runs WHERE status = 'running')")
            .bind(now())
            .execute(&mut *tx)
            .await?;
        let failed = sqlx::query("UPDATE job_runs SET status = 'failed', finished_at = ?1, error = 'The app stopped while this run was in progress.' WHERE status = 'running'")
            .bind(now())
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(failed)
    }
}
