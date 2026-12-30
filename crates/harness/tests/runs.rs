//! Runs the harness against a live server, with a fake agent in place of a real CLI.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use skutrix_books_core::bankcsv::CsvOptions;
use skutrix_books_core::{Actor, EntityType, TaxBasis};
use skutrix_books_harness::{CliSpec, Harness, HarnessConfig};
use skutrix_books_server::{start, Config, Running};
use skutrix_books_store::JobSettingPatch;

const CSV: &str = "Date,Description,Amount,Reference\n01/05/2026,CLOUDFLARE INC,-25.00,R1\n01/06/2026,GITHUB INC,-21.00,R2\n";

struct World {
    dir: tempfile::TempDir,
    running: Running,
    owner: Actor,
    company: i64,
    harness: Harness,
}

fn fake(mode: &str, copy_config_to: &std::path::Path) -> CliSpec {
    let copy = copy_config_to.to_string_lossy().to_string();
    CliSpec {
        program: env!("CARGO_BIN_EXE_skutrix-books-fake-agent").to_string(),
        args: ["--mcp-config", "{mcp_config}", "--mode", mode, "--copy-config", &copy].map(String::from).to_vec(),
        model_args: vec!["--model".into(), "{model}".into()],
        effort_args: vec!["--effort".into(), "{effort}".into()],
        allowed: String::new(),
        browser_allowed: String::new(),
        browser_args: Vec::new(),
        ..CliSpec::claude()
    }
}

impl World {
    async fn new(timeout: Option<Duration>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = Config { data_dir: dir.path().join("data"), addr: SocketAddr::from(([127, 0, 0, 1], 0)), web_dir: None, run_harness: false, secrets: None, connectors: None, vendor_feeds: None, tax_providers: None, mail: None, smtp: None, clis: None, shell: None, releases: None };
        let running = start(config).await.unwrap();
        let store = running.store.clone();
        let owner = store.authenticate(&running.ui_token).await.unwrap().unwrap();
        let company = store.create_company(&owner, "Acme Inc", EntityType::CCorp, TaxBasis::Cash).await.unwrap().id;
        let checking = store.accounts(company).await.unwrap().into_iter().find(|a| a.code == "1000").unwrap().id;
        let bank = store.create_bank_account(&owner, company, "Checking", "", checking).await.unwrap().id;
        store.import_bank_csv(&owner, company, bank, "jan.csv", CSV, &CsvOptions::default()).await.unwrap();

        let mut harness_config = HarnessConfig::new(format!("http://{}/mcp", running.addr), dir.path().join("runs"));
        for mode in ["maker", "reviewer", "hang", "fail"] {
            harness_config.clis.insert(format!("fake-{mode}"), fake(mode, &dir.path().join("kept-config.json")));
        }
        harness_config.timeout_override = timeout;
        let harness = Harness::new(store, harness_config);
        World { dir, running, owner, company, harness }
    }

    async fn use_cli(&self, job: &str, cli: &str, auto: bool) {
        let patch = JobSettingPatch { cli: Some(cli.into()), auto: Some(auto), ..Default::default() };
        self.running.store.update_job_setting(&self.owner, self.company, job, patch).await.unwrap();
    }

    fn runs_dir(&self) -> PathBuf {
        self.dir.path().join("runs")
    }
}

#[tokio::test]
async fn automatic_maker_then_reviewer_post_the_imported_lines() {
    let w = World::new(None).await;
    let store = &w.running.store;
    w.use_cli("categorize", "fake-maker", true).await;
    w.use_cli("review", "fake-reviewer", true).await;
    let patch = JobSettingPatch { model: Some("some-model".into()), effort: Some(" High ".into()), ..Default::default() };
    let saved = store.update_job_setting(&w.owner, w.company, "categorize", patch).await.unwrap();
    assert_eq!(saved.effort.as_deref(), Some("high"));
    let bad = JobSettingPatch { effort: Some("--dangerous flag".into()), ..Default::default() };
    assert!(store.update_job_setting(&w.owner, w.company, "categorize", bad).await.is_err());
    let kept_config = w.dir.path().join("kept-config.json");

    // First pass: only the maker has work.
    assert_eq!(w.harness.tick().await.unwrap(), 1);
    let runs = store.job_runs(&w.owner, w.company, 10).await.unwrap();
    let maker_run = &runs[0];
    assert_eq!((maker_run.job_key.as_str(), maker_run.role.as_str(), maker_run.trigger.as_str(), maker_run.status.as_str()), ("categorize", "maker", "auto", "succeeded"));
    assert_eq!((maker_run.work_before, maker_run.work_after), (Some(2), Some(0)));
    let summary = maker_run.summary.clone().unwrap();
    assert!(summary.contains("proposed 2") && summary.contains("approve as maker: denied") && summary.contains("prompt names maker: true"), "{summary}");
    assert!(summary.contains(r#"model Some("some-model") effort Some("high")"#), "{summary}");
    assert_eq!(maker_run.effort.as_deref(), Some("high"));
    assert!(store.journal(w.company, None, 10).await.unwrap().is_empty(), "the maker's proposals are not posted yet");

    // The token the maker was given is dead, and its config file is gone.
    let kept: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&kept_config).unwrap()).unwrap();
    let token = kept["mcpServers"]["skutrix-books"]["headers"]["Authorization"].as_str().unwrap().trim_start_matches("Bearer ");
    assert!(token.starts_with("abk_"));
    assert!(store.authenticate(token).await.unwrap().is_none(), "run tokens are revoked when the run ends");
    assert!(!w.runs_dir().join(format!("run-{}", maker_run.id)).exists());

    // Both are expenses without a document, which a reviewer cannot post, so no run is spent on them.
    assert_eq!(w.harness.tick().await.unwrap(), 0);
    let other = store.accounts(w.company).await.unwrap().into_iter().find(|a| a.code == "6900").unwrap().id;
    store.set_document_rule(&w.owner, w.company, other, Some(false)).await.unwrap();

    // Second pass, now that the account calls for none: the reviewer, a different run, approves them.
    assert_eq!(w.harness.tick().await.unwrap(), 1);
    let runs = store.job_runs(&w.owner, w.company, 10).await.unwrap();
    let review_run = &runs[0];
    assert_eq!((review_run.job_key.as_str(), review_run.role.as_str(), review_run.status.as_str()), ("review", "reviewer", "succeeded"));
    let summary = review_run.summary.clone().unwrap();
    assert!(summary.contains("approved 2") && summary.contains("propose as reviewer: denied") && summary.contains("prompt names reviewer: true"), "{summary}");
    assert_eq!(store.journal(w.company, None, 10).await.unwrap().len(), 2);
    assert!(store.verify_chain(w.company).await.unwrap().ok);

    // Nothing is left, so nothing more runs.
    assert_eq!(w.harness.tick().await.unwrap(), 0);
    let detail = store.job_run(&w.owner, review_run.id).await.unwrap();
    assert!(detail.transcript.unwrap().contains("approved 2"));
}

#[tokio::test]
async fn nothing_runs_unless_enabled_or_requested() {
    let w = World::new(None).await;
    let store = &w.running.store;
    w.use_cli("categorize", "fake-maker", false).await;
    assert_eq!(w.harness.tick().await.unwrap(), 0, "automatic runs are off by default");

    let queued = store.request_job(&w.owner, w.company, "categorize").await.unwrap();
    assert_eq!((queued.status.as_str(), queued.trigger.as_str()), ("queued", "manual"));
    assert_eq!(store.request_job(&w.owner, w.company, "categorize").await.unwrap().id, queued.id, "asked for twice, it is queued once");
    assert_eq!(w.harness.tick().await.unwrap(), 1);
    assert_eq!(store.job_runs(&w.owner, w.company, 10).await.unwrap()[0].status, "succeeded");

    // Agents working a job cannot start jobs or read transcripts.
    let maker = store.issue_token(skutrix_books_core::Role::Maker, Default::default()).await.unwrap();
    let maker = store.authenticate(&maker.token).await.unwrap().unwrap();
    assert!(store.request_job(&maker, w.company, "review").await.is_err());
    assert!(store.job_run(&maker, queued.id).await.is_err());
    assert!(store.request_job(&w.owner, w.company, "nonsense").await.is_err());
}

#[tokio::test]
async fn a_hung_agent_is_stopped_and_its_token_revoked() {
    let w = World::new(Some(Duration::from_secs(2))).await;
    let store = &w.running.store;
    w.use_cli("categorize", "fake-hang", false).await;
    let kept_config = w.dir.path().join("kept-config.json");
    store.request_job(&w.owner, w.company, "categorize").await.unwrap();

    let started = std::time::Instant::now();
    assert_eq!(w.harness.tick().await.unwrap(), 1);
    assert!(started.elapsed() < Duration::from_secs(30));
    let run = &store.job_runs(&w.owner, w.company, 10).await.unwrap()[0];
    assert_eq!(run.status, "timed_out");
    assert!(run.error.as_deref().unwrap().contains("time limit"));
    let kept: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&kept_config).unwrap()).unwrap();
    let token = kept["mcpServers"]["skutrix-books"]["headers"]["Authorization"].as_str().unwrap().trim_start_matches("Bearer ");
    assert!(store.authenticate(token).await.unwrap().is_none());
}

#[tokio::test]
async fn the_owner_can_stop_a_run() {
    let w = World::new(Some(Duration::from_secs(120))).await;
    let store = w.running.store.clone();
    w.use_cli("categorize", "fake-hang", false).await;
    let run = store.request_job(&w.owner, w.company, "categorize").await.unwrap();
    let (owner, company) = (w.owner.clone(), w.company);
    let stopper = tokio::spawn(async move {
        // Ask once the run is under way.
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if store.job_runs(&owner, company, 1).await.unwrap()[0].status == "running" {
                store.stop_job_run(&owner, company, run.id).await.unwrap();
                break;
            }
        }
    });
    let started = std::time::Instant::now();
    assert_eq!(w.harness.tick().await.unwrap(), 1);
    stopper.await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(30), "stopped long before the time limit");
    let run = &w.running.store.job_runs(&w.owner, w.company, 10).await.unwrap()[0];
    assert_eq!((run.status.as_str(), run.error.as_deref()), ("failed", Some("Stopped by the owner.")));
    // A run still queued ends at once.
    let queued = w.running.store.request_job(&w.owner, w.company, "categorize").await.unwrap();
    assert_eq!(w.running.store.stop_job_run(&w.owner, w.company, queued.id).await.unwrap().status, "failed");
}

#[tokio::test]
async fn failures_are_recorded_and_pause_automatic_runs() {
    let w = World::new(None).await;
    let store = &w.running.store;
    w.use_cli("categorize", "fake-fail", true).await;

    assert_eq!(w.harness.tick().await.unwrap(), 1);
    let run = &store.job_runs(&w.owner, w.company, 10).await.unwrap()[0];
    assert_eq!((run.status.as_str(), run.exit_code), ("failed", Some(3)));
    assert!(run.error.as_deref().unwrap().contains("simulated crash"), "{:?}", run.error);
    assert_eq!(w.harness.tick().await.unwrap(), 0, "the same untouched work waits out the cooldown");

    for _ in 0..2 {
        store.request_job(&w.owner, w.company, "categorize").await.unwrap();
        w.harness.tick().await.unwrap();
    }
    let job = store.jobs(&w.owner, w.company).await.unwrap().into_iter().find(|j| j.key == "categorize").unwrap();
    assert!(job.paused_after_failures);
    let much_later = chrono::Utc::now() + chrono::Duration::hours(6);
    assert_eq!(store.queue_due_jobs(much_later).await.unwrap(), 0, "three failures in a row stop automatic runs");

    // An unknown CLI and an interrupted run both end as readable failures.
    w.use_cli("review", "no-such-cli", false).await;
    store.request_job(&w.owner, w.company, "review").await.unwrap();
    w.harness.tick().await.unwrap();
    let run = &store.job_runs(&w.owner, w.company, 10).await.unwrap()[0];
    assert!(run.status == "failed" && run.error.as_deref().unwrap().contains("No agent CLI named 'no-such-cli'"), "{:?}", run.error);

    store.request_job(&w.owner, w.company, "review").await.unwrap();
    store.start_next_run().await.unwrap().unwrap();
    w.harness.recover().await.unwrap();
    let run = &store.job_runs(&w.owner, w.company, 10).await.unwrap()[0];
    assert!(run.status == "failed" && run.error.as_deref().unwrap().contains("app stopped"));
}
