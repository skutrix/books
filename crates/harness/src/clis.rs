//! The agent CLIs Skutrix Books can work with. Each is described here and nowhere else: how a job runs it, how a chat
//! runs it, what can be set for it, and how to tell what it is signed in with.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use skutrix_books_store::{Billing, ProviderSetting};
use anyhow::{bail, Context};
use serde::Serialize;
use serde_json::Value;
use tokio::process::Command;

/// Whose way of answering questions about itself, and of being limited, a CLI has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Claude,
    Codex,
}

/// The variable a CLI may be told to take its token from.
pub(crate) const TOKEN_VAR: &str = "SKUTRIX_BOOKS_TOKEN";

/// One kind of agent CLI. A job's prompt is sent on standard input.
#[derive(Debug, Clone)]
pub struct CliSpec {
    pub dialect: Dialect,
    /// What the owner knows it as.
    pub name: String,
    pub program: String,
    /// Where its installer puts it, looked in when the PATH does not have it. `~` is the owner's folder.
    pub usual_dirs: Vec<String>,
    /// Where its makers say how to install it.
    pub install_url: String,
    /// `{mcp_config}` is replaced with the path of the run's MCP config file, and `{mcp_url}` with the server's address.
    /// Without the first no file is written; the CLI then takes the token from `SKUTRIX_BOOKS_TOKEN`.
    pub args: Vec<String>,
    /// Appended when the job names a model; `{model}` is replaced with it.
    pub model_args: Vec<String>,
    /// Appended when the job sets a thinking effort; `{effort}` is replaced with it.
    pub effort_args: Vec<String>,
    /// What replaces `{allowed}` in `args`: the tools a run may use without asking.
    pub allowed: String,
    /// The same for a job that drives the owner's browser.
    pub browser_allowed: String,
    /// Appended for a job that drives the owner's browser. Empty when the CLI cannot.
    pub browser_args: Vec<String>,
    /// How to start it for a chat in a terminal, in a folder holding `mcp.json` and the guide. Empty when it cannot.
    pub chat_args: Vec<String>,
    /// The name it reads the chat's guide under.
    pub guide_file: String,
    /// Added to `chat_args` to go on with the last chat.
    pub resume_args: Vec<String>,
    /// Models and thinking efforts to offer. Any other name can be typed.
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    /// Environment variables that make it charge an API account instead of the plan it is signed in with.
    pub key_vars: Vec<String>,
    /// Whether a chat, too, is charged to a key found in the environment. Otherwise only jobs are.
    pub key_for_chats: bool,
    /// Prints what it is signed in with.
    pub status_args: Vec<String>,
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

impl CliSpec {
    /// Claude Code. Jobs run it headless and limited to the Skutrix Books MCP tools: no shell, no file access, no other
    /// MCP servers, and nothing that prompts. A chat has the same limits in a terminal of its own.
    pub fn claude() -> Self {
        CliSpec {
            dialect: Dialect::Claude,
            name: "Claude Code".into(),
            program: "claude".into(),
            usual_dirs: strings(&["~/.local/bin"]),
            install_url: "https://code.claude.com/docs/en/setup".into(),
            args: strings(&[
                "-p",
                "--mcp-config",
                "{mcp_config}",
                "--strict-mcp-config",
                "--tools",
                "",
                "--allowedTools",
                "{allowed}",
                "--permission-mode",
                "dontAsk",
                "--output-format",
                "json",
                "--no-session-persistence",
            ]),
            model_args: strings(&["--model", "{model}"]),
            effort_args: strings(&["--effort", "{effort}"]),
            allowed: "mcp__skutrix-books".into(),
            browser_allowed: "mcp__skutrix-books,mcp__claude-in-chrome".into(),
            // In the browser the agent looks and clicks; it runs no script in a page and uploads nothing.
            browser_args: strings(&[
                "--chrome",
                "--disallowedTools",
                "mcp__claude-in-chrome__javascript_tool,mcp__claude-in-chrome__file_upload,mcp__claude-in-chrome__upload_image,mcp__claude-in-chrome__gif_creator",
            ]),
            chat_args: strings(&["--mcp-config", "mcp.json", "--strict-mcp-config", "--tools", "", "--allowedTools", "mcp__skutrix-books", "--append-system-prompt-file", "chat.md", "--restricted", "--settings", "settings.json"]),
            guide_file: "chat.md".into(),
            resume_args: strings(&["--continue"]),
            models: strings(&["opus", "sonnet", "haiku", "fable"]),
            efforts: strings(&["low", "medium", "high", "xhigh", "max"]),
            key_vars: strings(&["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY"]),
            key_for_chats: true,
            status_args: strings(&["auth", "status"]),
        }
    }

    /// OpenAI's Codex, under the same limits: only the Skutrix Books tools, no shell, nothing written, no other servers.
    /// What of this depends on the version and on the owner's own set-up is added by `limits`.
    pub fn codex() -> Self {
        let shared = [
            "-c", "web_search=disabled",
            "-c", "skills.bundled.enabled=false",
            "-c", "skills.include_instructions=false",
            "-c", "notify=[]",
            "-c", "check_for_update_on_startup=false",
            "-c", "mcp_servers.skutrix-books.url={mcp_url}",
            "-c", "mcp_servers.skutrix-books.bearer_token_env_var=SKUTRIX_BOOKS_TOKEN",
            "-c", "mcp_servers.skutrix-books.http_headers.X-Skutrix-Books-Patient=yes",
            "-c", "mcp_servers.skutrix-books.tool_timeout_sec=300",
            "-c", "mcp_servers.skutrix-books.required=true",
            // Its own question before each tool. What the assistant may do in the books is decided by its token.
            "-c", "mcp_servers.skutrix-books.default_tools_approval_mode=approve",
        ];
        let with = |own: &[&str]| strings(&[own, &shared].concat());
        CliSpec {
            dialect: Dialect::Codex,
            name: "Codex".into(),
            program: "codex".into(),
            usual_dirs: strings(&["%LOCALAPPDATA%/Programs/OpenAI/Codex/bin", "~/.local/bin"]),
            install_url: "https://developers.openai.com/codex/cli".into(),
            args: with(&["exec", "--ignore-user-config", "--ignore-rules", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only", "--color", "never", "-c", "approval_policy=never", "-c", "project_doc_max_bytes=0"]),
            model_args: strings(&["--model", "{model}"]),
            effort_args: strings(&["-c", "model_reasoning_effort={effort}"]),
            allowed: String::new(),
            browser_allowed: String::new(),
            browser_args: Vec::new(),
            // On its own rather than through its background server, which would not have the token.
            chat_args: with(&["--no-daemon", "--sandbox", "read-only", "--ask-for-approval", "never"]),
            guide_file: "AGENTS.md".into(),
            resume_args: strings(&["resume", "--last"]),
            // It lists them itself.
            models: Vec::new(),
            efforts: strings(&["low", "medium", "high", "xhigh", "max"]),
            key_vars: strings(&["CODEX_API_KEY", "OPENAI_API_KEY"]),
            key_for_chats: false,
            status_args: strings(&["login", "status"]),
        }
    }

    /// Where the CLI is on this computer.
    pub fn locate(&self, setting: &ProviderSetting) -> Option<PathBuf> {
        match setting.program.as_deref() {
            Some(chosen) => resolve_program(chosen),
            None => resolve_program(&self.program).or_else(|| find_in(&self.program, self.usual_dirs.iter().filter_map(|d| expand(d)))),
        }
    }

    /// Environment variables to withhold from the CLI.
    pub fn withheld(&self, billing: Billing) -> Vec<String> {
        let mut names = inherited_session_vars(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()));
        if billing == Billing::Subscription {
            names.extend(self.key_vars.iter().cloned());
        }
        names
    }

    pub fn options(&self, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
        let model = model.iter().flat_map(|m| self.model_args.iter().map(move |a| a.replace("{model}", m)));
        let effort = effort.iter().flat_map(|e| self.effort_args.iter().map(move |a| a.replace("{effort}", e)));
        model.chain(effort).collect()
    }

    /// Further arguments that take away what the CLI could do besides using Skutrix Books, which only it can tell.
    /// Fails when it cannot be limited, rather than starting it with more than it should have.
    pub async fn limits(&self, program: &Path, setting: &ProviderSetting, chat: bool) -> anyhow::Result<Vec<String>> {
        if self.dialect != Dialect::Codex {
            return Ok(Vec::new());
        }
        let features = strings(&["features", "list"]);
        let servers = strings(&["-c", "features.plugins=false", "mcp", "list", "--json"]);
        let (features, servers) = tokio::join!(ask(program, &features, self, setting), async {
            // A job leaves the owner's settings out altogether. A chat cannot, so their servers are turned off by name.
            if chat { ask(program, &servers, self, setting).await } else { Some("[]".into()) }
        });
        codex_limits(&features.context("Codex did not say what it can do")?, &servers.context("Codex did not list its MCP servers")?, chat)
    }
}

/// What Codex could do besides using MCP tools, by its own names. A version that lacks one refuses the name.
const CODEX_FEATURES: &[&str] = &[
    "shell_tool", "unified_exec", "apps", "plugins", "remote_plugin", "hooks", "browser_use", "browser_use_external", "in_app_browser", "computer_use", "image_generation", "view_image", "multi_agent", "multi_agent_v2", "goals",
    "memories", "tool_suggest", "skill_mcp_dependency_install", "sleep_tool", "shell_snapshot", "workspace_dependencies",
];

fn codex_limits(features: &str, servers: &str, chat: bool) -> anyhow::Result<Vec<String>> {
    let known: Vec<&str> = features.lines().filter_map(|l| l.split_whitespace().next()).collect();
    if !known.contains(&"shell_tool") {
        bail!("this version of Codex has no known way to turn its shell off, so Skutrix Books does not start it");
    }
    let mut args: Vec<String> = Vec::new();
    if chat {
        // In a terminal it also has tools to list and read the owner's other conversations with it. They can only be
        // hidden from its script tool, so every model is made to go through that one.
        if !known.contains(&"code_mode_only") {
            bail!("this version of Codex could read your other conversations with it from this chat. Update Codex, then try again");
        }
        args.extend(strings(&["-c", "features.code_mode_only=true", "-c", "features.code_mode.excluded_tool_namespaces=['mcp__codex_tui','codex_tui']", "-c", "suppress_unstable_features_warning=true"]));
    }
    for name in CODEX_FEATURES.iter().filter(|n| known.contains(n)) {
        args.extend(["-c".into(), format!("features.{name}=false")]);
    }
    let servers: Vec<Value> = serde_json::from_str(servers).context("Codex listed its MCP servers in a way Skutrix Books does not know")?;
    for server in &servers {
        let name = server["name"].as_str().unwrap_or_default();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!("the MCP server {name:?} in your Codex settings cannot be left out of the chat because of its name");
        }
        if name != "skutrix-books" {
            args.extend(["-c".into(), format!("mcp_servers.{name}.enabled=false")]);
        }
    }
    Ok(args)
}

/// What is known of a CLI on this computer.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CliStatus {
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    /// `None` when it does not say.
    pub signed_in: Option<bool>,
    /// The plan it is signed in with, such as "team".
    pub plan: Option<String>,
    /// True when its work is charged to an API account.
    pub uses_api_key: bool,
    /// The variable an API key was found in, used or not.
    pub key_in_environment: Option<String>,
    /// The models it offers, when it lists them itself.
    #[serde(skip)]
    pub models: Vec<String>,
}

/// Asks the CLI itself, with the environment it will run in.
pub async fn status(spec: &CliSpec, setting: &ProviderSetting) -> CliStatus {
    let key_in_environment = spec.key_vars.iter().find(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty())).cloned();
    let Some(path) = spec.locate(setting) else { return CliStatus { key_in_environment, ..Default::default() } };
    let version_args = strings(&["--version"]);
    let models_args = strings(&["debug", "models"]);
    let (version, account, models) = tokio::join!(ask(&path, &version_args, spec, setting), ask(&path, &spec.status_args, spec, setting), async {
        if spec.dialect == Dialect::Codex { ask(&path, &models_args, spec, setting).await } else { None }
    });
    if spec.dialect == Dialect::Codex {
        let (signed_in, plan, by_key) = codex_account(&account.unwrap_or_default());
        return CliStatus {
            path: Some(path),
            version: version.and_then(|v| v.split_whitespace().last().map(String::from)),
            signed_in,
            plan,
            uses_api_key: by_key || (setting.billing == Billing::ApiKey && key_in_environment.as_deref() == spec.key_vars.first().map(String::as_str)),
            key_in_environment,
            models: codex_models(&models.unwrap_or_default()),
        };
    }
    let account = account.and_then(|text| serde_json::from_str::<Value>(&text).ok()).unwrap_or_default();
    // The address and organization it also reports stay out of this.
    let text = |key: &str| account[key].as_str().filter(|v| !v.is_empty()).map(String::from);
    let method = text("authMethod");
    let uses_api_key = text("apiKeySource").is_some() || text("apiProvider").is_some_and(|p| p != "firstParty") || method.as_deref().is_some_and(|m| m != "claude.ai" && m != "none" && m != "oauth_token");
    CliStatus {
        path: Some(path),
        version: version.and_then(|v| v.split_whitespace().next().map(String::from)),
        signed_in: account["loggedIn"].as_bool(),
        plan: text("subscriptionType"),
        uses_api_key,
        key_in_environment,
        models: Vec::new(),
    }
}

/// Reads "Logged in using ChatGPT" and the like: signed in or not, the plan, and whether by an API key.
fn codex_account(text: &str) -> (Option<bool>, Option<String>, bool) {
    let text = text.to_lowercase();
    if text.contains("not logged in") {
        (Some(false), None, false)
    } else if text.contains("logged in using chatgpt") {
        (Some(true), Some("ChatGPT".into()), false)
    } else if text.contains("logged in using") {
        (Some(true), None, text.contains("api key"))
    } else {
        (None, None, false)
    }
}

fn codex_models(text: &str) -> Vec<String> {
    let catalog: Value = serde_json::from_str(text).unwrap_or_default();
    let shown = catalog["models"].as_array().into_iter().flatten().filter(|m| m["visibility"] == "list");
    shown.filter_map(|m| m["slug"].as_str().map(String::from)).collect()
}

async fn ask(program: &Path, args: &[String], spec: &CliSpec, setting: &ProviderSetting) -> Option<String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(crate::CREATE_NO_WINDOW);
    for name in spec.withheld(setting.billing) {
        command.env_remove(name);
    }
    let output = tokio::time::timeout(Duration::from_secs(20), command.output()).await.ok()?.ok()?;
    // Codex says who is signed in on the error stream.
    let said = if output.stdout.trim_ascii().is_empty() { &output.stderr } else { &output.stdout };
    Some(String::from_utf8_lossy(said).trim().to_string()).filter(|t| !t.is_empty())
}

/// When Skutrix Books is itself started from inside a Claude Code session, that session's variables point
/// a child CLI at the parent's connection and its sign-in fails; without them
/// the CLI uses its own stored login. Outside such a session nothing is removed.
fn inherited_session_vars(names: impl Iterator<Item = String>) -> Vec<String> {
    let names: Vec<String> = names.collect();
    if !names.iter().any(|n| n == "CLAUDECODE") {
        return Vec::new();
    }
    names.into_iter().filter(|n| n.starts_with("CLAUDE") || n == "ANTHROPIC_BASE_URL").collect()
}

/// Finds an executable by name, the way a shell would. On Windows this also
/// finds `.cmd` shims, which is how npm installs command-line tools.
fn resolve_program(name: &str) -> Option<PathBuf> {
    let given = Path::new(name);
    if given.components().count() > 1 {
        return given.is_file().then(|| given.to_path_buf());
    }
    find_in(name, std::env::split_paths(&std::env::var_os("PATH")?))
}

fn find_in(name: &str, mut dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let extensions: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    dirs.find_map(|dir| extensions.iter().map(|ext| dir.join(format!("{name}{ext}"))).find(|candidate| candidate.is_file()))
}

/// A folder written with `~` or a leading `%VARIABLE%`.
fn expand(dir: &str) -> Option<PathBuf> {
    if let Some(rest) = dir.strip_prefix("~/") {
        return Some(PathBuf::from(std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?).join(rest));
    }
    match dir.strip_prefix('%').and_then(|d| d.split_once("%/")) {
        Some((variable, rest)) => Some(PathBuf::from(std::env::var_os(variable)?).join(rest)),
        None => Some(dir.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_variables_are_withheld_only_inside_a_claude_session() {
        let vars = |names: &[&str]| inherited_session_vars(names.iter().map(|n| n.to_string()));
        assert!(vars(&["PATH", "ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY"]).is_empty());
        assert_eq!(
            vars(&["PATH", "CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY"]),
            ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "ANTHROPIC_BASE_URL"]
        );
    }

    #[test]
    fn an_api_key_reaches_the_cli_only_when_the_owner_chose_it() {
        let withheld = |billing| CliSpec::claude().withheld(billing).contains(&"ANTHROPIC_API_KEY".to_string());
        assert!(withheld(Billing::Subscription) && !withheld(Billing::ApiKey));
    }

    #[test]
    fn codex_is_left_with_only_the_skutrix_books_tools() {
        let spec = CliSpec::codex();
        for args in [&spec.args, &spec.chat_args] {
            assert_eq!(args[args.iter().position(|a| a == "--sandbox").unwrap() + 1], "read-only");
            assert!(args.iter().any(|a| a == "never" || a == "approval_policy=never"));
            assert!(!args.iter().any(|a| a.contains("dangerously") || a.contains("--trust") || a.contains("forced_login")));
        }
        let features = "shell_tool   stable  true\nplugins   stable  true\nsomething_else  stable  true\ncode_mode_only  under development  false\n";
        let limits = codex_limits(features, r#"[{"name":"mine","enabled":true},{"name":"skutrix-books"}]"#, false).unwrap();
        assert_eq!(limits.join(" "), "-c features.shell_tool=false -c features.plugins=false -c mcp_servers.mine.enabled=false");
        assert!(codex_limits("plugins stable true", "[]", false).is_err(), "not started when the shell cannot be turned off");
        assert!(codex_limits(features, r#"[{"name":"a.b"}]"#, false).is_err());
        assert!(codex_limits(features, "no servers", false).is_err());
        assert!(codex_limits(features, "[]", true).unwrap().iter().any(|a| a.contains("excluded_tool_namespaces=['mcp__codex_tui'")), "other conversations stay out of reach");
        assert!(codex_limits("shell_tool stable true", "[]", true).is_err());
    }

    #[test]
    fn codex_says_who_is_signed_in() {
        assert_eq!(codex_account("Logged in using ChatGPT"), (Some(true), Some("ChatGPT".into()), false));
        assert_eq!(codex_account("Logged in using an API key - sk-***"), (Some(true), None, true));
        assert_eq!(codex_account("Not logged in"), (Some(false), None, false));
        assert_eq!(codex_account(""), (None, None, false));
        assert_eq!(codex_models(r#"{"models":[{"slug":"a","visibility":"list"},{"slug":"b","visibility":"hide"}]}"#), ["a"]);
    }

    #[test]
    fn claude_works_with_only_the_skutrix_books_tools() {
        let spec = CliSpec::claude();
        for args in [&spec.args, &spec.chat_args] {
            let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
            assert_eq!(after("--tools"), "", "built-in tools are off");
            assert!(["{allowed}", "mcp__skutrix-books"].contains(&after("--allowedTools").as_str()));
            assert!(!args.iter().any(|a| a.contains("chrome")), "the browser is off unless the job needs it");
            assert!(args.contains(&"--strict-mcp-config".to_string()));
            assert!(!args.iter().any(|a| a.contains("bypass") || a.contains("dangerously")));
        }
        assert_eq!(spec.allowed, "mcp__skutrix-books");
    }
}
