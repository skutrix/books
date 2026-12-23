//! Runs agent jobs. For each queued run the harness mints a single-use token
//! for the job's role, launches an agent CLI that can reach only the Skutrix Books
//! MCP endpoint with that token, records what it did, and revokes the token.
//!
//! Runs execute one at a time, so two agents never write at once.

mod chat;
mod clis;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use skutrix_books_core::jobs::JobStatus;
use skutrix_books_store::{StartedRun, Store, StoreResult};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub use chat::{Chat, ChatConfig, ChatState, ChatStatus, Reader};
pub use clis::{status as cli_status, CliSpec, CliStatus, Dialect};

/// Agent CLIs by the name used in settings.
pub type Clis = BTreeMap<String, CliSpec>;

/// The CLIs the app comes with. Adding one means describing it in `clis`.
pub fn standard_clis() -> Clis {
    BTreeMap::from([("claude".to_string(), CliSpec::claude()), ("codex".to_string(), CliSpec::codex())])
}

/// No console flashes up from the desktop app.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How long `ask_owner` may keep one call open for programs started by the app, in seconds. They are told to allow it.
pub const PATIENT_WAIT_SECONDS: u64 = 240;
/// The request header that says the caller allows that.
pub const PATIENT_HEADER: &str = "X-Skutrix-Books-Patient";

/// The MCP config that points a CLI at Skutrix Books and at nothing else.
pub(crate) fn mcp_config(url: &str, token: &str) -> serde_json::Value {
    json!({
        "mcpServers": {
            "skutrix-books": {
                "type": "http",
                "url": url,
                "headers": { "Authorization": format!("Bearer {token}"), PATIENT_HEADER: "1" },
                "timeout": (PATIENT_WAIT_SECONDS + 60) * 1000
            }
        }
    })
}

pub(crate) fn resolve_clis(clis: &Clis) -> String {
    clis.keys().map(String::as_str).collect::<Vec<_>>().join(", ")
}

#[derive(Debug, Clone)]
pub struct HarnessConfig {
    /// The MCP endpoint agents are pointed at, e.g. `http://127.0.0.1:47615/mcp`.
    pub mcp_url: String,
    /// Scratch folder for per-run config files. Each run's folder is deleted when it ends.
    pub work_dir: PathBuf,
    pub clis: Clis,
    /// How often to look for work.
    pub tick: Duration,
    /// Replaces each job's configured timeout. For tests.
    pub timeout_override: Option<Duration>,
}

impl HarnessConfig {
    pub fn new(mcp_url: impl Into<String>, work_dir: impl Into<PathBuf>) -> Self {
        HarnessConfig {
            mcp_url: mcp_url.into(),
            work_dir: work_dir.into(),
            clis: standard_clis(),
            tick: Duration::from_secs(3),
            timeout_override: None,
        }
    }
}

/// The most transcript kept per run.
const TRANSCRIPT_LIMIT: usize = 200_000;

struct Outcome {
    status: JobStatus,
    exit_code: Option<i64>,
    summary: Option<String>,
    error: Option<String>,
    transcript: String,
}

impl Outcome {
    fn failed(error: String) -> Self {
        Outcome { status: JobStatus::Failed, exit_code: None, summary: None, error: Some(error), transcript: String::new() }
    }
}

pub struct Harness {
    store: Arc<Store>,
    config: HarnessConfig,
}

impl Harness {
    pub fn new(store: Arc<Store>, mut config: HarnessConfig) -> Self {
        // The agent runs with the run's folder as its working directory, so a
        // relative path to the config file inside it would not resolve.
        if let Ok(absolute) = std::path::absolute(&config.work_dir) {
            config.work_dir = absolute;
        }
        Harness { store, config }
    }

    /// Cleans up after a previous process: fails interrupted runs and removes leftover config files.
    pub async fn recover(&self) -> StoreResult<()> {
        let interrupted = self.store.fail_interrupted_runs().await?;
        if interrupted > 0 {
            tracing::warn!(interrupted, "marked runs left over from a previous session as failed");
        }
        let _ = tokio::fs::remove_dir_all(&self.config.work_dir).await;
        Ok(())
    }

    /// Queues automatic jobs that are due, then executes everything queued.
    /// Returns how many runs were executed.
    pub async fn tick(&self) -> StoreResult<usize> {
        self.store.queue_due_jobs(chrono::Utc::now()).await?;
        let mut executed = 0;
        while let Some(started) = self.store.start_next_run().await? {
            self.execute(started).await?;
            executed += 1;
        }
        Ok(executed)
    }

    /// Runs the harness until the task is aborted.
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            if let Err(err) = self.recover().await {
                tracing::error!(error = %err, "harness recovery failed");
            }
            loop {
                if let Err(err) = self.tick().await {
                    tracing::error!(error = %err, "harness tick failed");
                }
                tokio::time::sleep(self.config.tick).await;
            }
        })
    }

    async fn execute(&self, started: StartedRun) -> StoreResult<()> {
        let run_id = started.run.id;
        let run_dir = self.config.work_dir.join(format!("run-{run_id}"));
        tracing::info!(run_id, job = %started.run.job_key, cli = %started.run.cli, "starting agent run");
        let outcome = self.launch(&started, &run_dir).await;
        // The config file holds the run's token; remove it whatever happened.
        let _ = tokio::fs::remove_dir_all(&run_dir).await;
        let finished = self
            .store
            .finish_run(run_id, outcome.status, outcome.exit_code, outcome.summary.as_deref(), outcome.error.as_deref(), &outcome.transcript)
            .await?;
        tracing::info!(run_id, status = %finished.status, "agent run finished");
        Ok(())
    }

    async fn launch(&self, started: &StartedRun, run_dir: &Path) -> Outcome {
        let run = &started.run;
        let Some(spec) = self.config.clis.get(&run.cli) else {
            return Outcome::failed(format!("No agent CLI named '{}' is configured. Available: {}.", run.cli, resolve_clis(&self.config.clis)));
        };
        let setting = match self.store.provider_setting(&run.cli).await {
            Ok(setting) => setting,
            Err(err) => return Outcome::failed(format!("Could not read the settings for '{}': {err}", run.cli)),
        };
        let Some(program) = spec.locate(&setting) else {
            return Outcome::failed(format!("Could not find '{}' on this computer. Install it and sign in, then run the job again.", setting.program.as_deref().unwrap_or(&spec.program)));
        };

        let config_path = run_dir.join("mcp.json");
        let mcp_config = spec.args.iter().any(|a| a.contains("{mcp_config}")).then(|| mcp_config(&self.config.mcp_url, &started.token).to_string());
        if let Err(err) = write_config(run_dir, &config_path, mcp_config.as_deref()).await {
            return Outcome::failed(format!("Could not write the run's config file: {err}"));
        }

        let config_arg = config_path.to_string_lossy().to_string();
        let browser = skutrix_books_core::jobs::JobKey::parse(&run.job_key).is_some_and(|key| key.needs_browser());
        if browser && spec.browser_args.is_empty() {
            return Outcome::failed(format!("The agent CLI '{}' cannot use the browser, which this job needs. Set the job to a CLI that can.", run.cli));
        }
        let allowed = if browser { &spec.browser_allowed } else { &spec.allowed };
        let mut args: Vec<String> = spec.args.iter().map(|a| a.replace("{mcp_config}", &config_arg).replace("{mcp_url}", &self.config.mcp_url).replace("{allowed}", allowed)).collect();
        if browser {
            args.extend(spec.browser_args.iter().cloned());
        }
        match spec.limits(&program, &setting, false).await {
            Ok(limits) => args.extend(limits),
            Err(err) => return Outcome::failed(format!("{} was not started: {err:#}.", spec.name)),
        }
        args.extend(spec.options(run.model.as_deref(), run.effort.as_deref()));

        let mut command = Command::new(&program);
        // An empty folder, so the agent picks up no project files or instructions.
        command.args(&args).current_dir(run_dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        for name in spec.withheld(setting.billing) {
            command.env_remove(name);
        }
        if mcp_config.is_none() {
            command.env(clis::TOKEN_VAR, &started.token);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => return Outcome::failed(format!("Could not start '{}': {err}", spec.program)),
        };
        let pid = child.id();
        if let Some(mut stdin) = child.stdin.take() {
            // A CLI that exits early closes the pipe; its exit status tells the story.
            let _ = stdin.write_all(started.prompt.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }

        let timeout = self.config.timeout_override.unwrap_or(started.timeout);
        // Wait for the agent, the time limit, or the owner's request to stop, whichever comes first.
        let run_id = run.id;
        let waited = {
            let wait = child.wait_with_output();
            tokio::pin!(wait);
            let limit = tokio::time::sleep(timeout);
            tokio::pin!(limit);
            let mut check = tokio::time::interval(std::time::Duration::from_secs(2));
            loop {
                tokio::select! {
                    output = &mut wait => break Some(Ok(output)),
                    _ = &mut limit => break Some(Err(())),
                    _ = check.tick() => {
                        if self.store.stop_requested(run_id).await.unwrap_or(false) {
                            break None;
                        }
                    }
                }
            }
        };
        let Some(waited) = waited else {
            kill_process_tree(pid).await;
            return Outcome::failed("Stopped by the owner.".to_string());
        };
        match waited {
            Err(_) => {
                kill_process_tree(pid).await;
                Outcome {
                    status: JobStatus::TimedOut,
                    exit_code: None,
                    summary: None,
                    error: Some(format!("The run was stopped after reaching its time limit of {} seconds.", timeout.as_secs())),
                    transcript: String::new(),
                }
            }
            Ok(Err(err)) => Outcome::failed(format!("Lost contact with the agent process: {err}")),
            Ok(Ok(output)) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let (summary, reported_error) = read_result(&stdout);
                let ok = output.status.success() && !reported_error;
                let mut transcript = stdout.to_string();
                if !stderr.trim().is_empty() {
                    transcript.push_str("\n--- stderr ---\n");
                    transcript.push_str(&stderr);
                }
                Outcome {
                    status: if ok { JobStatus::Succeeded } else { JobStatus::Failed },
                    exit_code: output.status.code().map(i64::from),
                    error: (!ok).then(|| explain_failure(output.status.code(), reported_error.then_some(summary.as_deref()).flatten(), stderr.trim())),
                    summary,
                    transcript: tail(&transcript, TRANSCRIPT_LIMIT),
                }
            }
        }
    }
}

/// A sentence for the owner about why a run failed, with what to do when that is known.
fn explain_failure(exit_code: Option<i32>, reported: Option<&str>, stderr: &str) -> String {
    let detail = reported.filter(|r| !r.is_empty()).unwrap_or(stderr);
    // Codex tells its whole work on the error stream, where only the end is about the failure.
    let lower = tail(detail, 1500).to_lowercase();
    if ["authenticate", "not logged in", "/login", "codex login", "401 unauthorized", "sign in again"].iter().any(|sign| lower.contains(sign)) {
        return format!("The agent CLI is not signed in. Open a terminal, start the CLI, sign in to your subscription, then run the job again. It said: {}", tail(detail, 300));
    }
    match exit_code {
        Some(0) => format!("The agent reported an error. {}", tail(detail, 500)),
        Some(code) => format!("The agent exited with code {code}. {}", tail(detail, 500)),
        None => "The agent process was terminated.".to_string(),
    }
}

async fn write_config(run_dir: &Path, path: &Path, content: Option<&str>) -> std::io::Result<()> {
    tokio::fs::create_dir_all(run_dir).await?;
    match content {
        Some(content) => tokio::fs::write(path, content).await,
        None => Ok(()),
    }
}

/// The last `limit` characters of `text`.
fn tail(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        text.to_string()
    } else {
        text.chars().skip(count - limit).collect()
    }
}

/// Reads the agent's final message. Claude's JSON output carries it in
/// `result`; for other output the end of the text is used.
/// Returns the summary and whether the agent itself reported an error.
fn read_result(stdout: &str) -> (Option<String>, bool) {
    let trimmed = stdout.trim();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(result) = value.get("result").and_then(|r| r.as_str()) {
            return (Some(tail(result.trim(), 4000)), value.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false));
        }
    }
    ((!trimmed.is_empty()).then(|| tail(trimmed, 4000)), false)
}

/// Stops a process and everything it started. A CLI installed through npm
/// runs as a child of a shim, so killing only the shim would leave it running.
pub(crate) async fn kill_process_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(windows)]
    {
        let mut kill = Command::new("taskkill");
        kill.args(["/PID", &pid.to_string(), "/T", "/F"]).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
        let _ = kill.status().await;
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_claude_json_and_plain_text() {
        assert_eq!(read_result(r#"{"type":"result","is_error":false,"result":" Handled 3. "}"#), (Some("Handled 3.".into()), false));
        assert_eq!(read_result(r#"{"is_error":true,"result":"no credit"}"#), (Some("no credit".into()), true));
        assert_eq!(read_result("plain words\n"), (Some("plain words".into()), false));
        assert_eq!(read_result("  "), (None, false));
    }

    #[test]
    fn failures_say_what_to_do_when_the_cli_is_signed_out() {
        let signed_out = explain_failure(Some(1), Some("Failed to authenticate: OAuth session expired"), "");
        assert!(signed_out.contains("not signed in") && signed_out.contains("OAuth session expired"));
        assert_eq!(explain_failure(Some(3), None, "simulated crash"), "The agent exited with code 3. simulated crash");
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("ab", 3), "ab");
    }
}
