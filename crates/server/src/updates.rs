//! Looks for newer versions of the desktop app among its published releases, and keeps a copy of the books before
//! one is installed. The app around the server does the installing (`folder::Shell`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use skutrix_books_core::updates::{is_beta, offer, Offer, Release};
use skutrix_books_store::Store;

/// Nothing about the owner or the books is in this request. GitHub sees the address it comes from.
const RELEASES: &str = "https://api.github.com/repos/skutrix/books/releases?per_page=30";
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60 * 60);
/// The database as it was before the last update. A newer version may change it so that the older one cannot open it.
pub const COPY: &str = "books-before-update.db";

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    automatic: bool,
    betas: bool,
}

impl Default for Settings {
    /// Someone who installed a beta wants the next one too.
    fn default() -> Self {
        Settings { automatic: true, betas: is_beta(version()) }
    }
}

#[derive(Default)]
struct Seen {
    releases: Vec<Release>,
    tried: Option<Instant>,
    checked_at: Option<String>,
    error: Option<String>,
}

#[derive(Serialize)]
pub struct UpdateStatus {
    version: &'static str,
    automatic: bool,
    betas: bool,
    checked_at: Option<String>,
    error: Option<String>,
    offer: Option<Offer>,
}

#[derive(Clone)]
pub struct Updates {
    releases: String,
    settings: PathBuf,
    seen: Arc<Mutex<Seen>>,
    /// Held while one is downloaded and installed.
    pub installing: Arc<tokio::sync::Mutex<()>>,
}

impl Updates {
    pub fn new(dir: &Path, releases: Option<String>) -> Self {
        Updates { releases: releases.unwrap_or_else(|| RELEASES.into()), settings: dir.join("updates.json"), seen: Default::default(), installing: Default::default() }
    }

    fn settings(&self) -> Settings {
        std::fs::read(&self.settings).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn set(&self, automatic: bool, betas: bool) -> std::io::Result<()> {
        std::fs::write(&self.settings, serde_json::to_vec_pretty(&Settings { automatic, betas }).expect("settings serialize"))
    }

    pub fn offer(&self) -> Option<Offer> {
        offer(version(), &self.seen.lock().unwrap().releases, self.settings().betas)
    }

    pub fn status(&self) -> UpdateStatus {
        let offer = self.offer();
        let Settings { automatic, betas } = self.settings();
        let seen = self.seen.lock().unwrap();
        UpdateStatus { version: version(), automatic, betas, checked_at: seen.checked_at.clone(), error: seen.error.clone(), offer }
    }

    async fn fetch(&self) -> Result<Vec<Release>, String> {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).user_agent("skutrix-books").build().map_err(|e| e.to_string())?;
        let answer = client.get(&self.releases).header("accept", "application/vnd.github+json").send().await.map_err(|_| "GitHub could not be reached. Check the internet connection.".to_string())?;
        match answer.status().as_u16() {
            200 => answer.json().await.map_err(|_| "GitHub's list of versions could not be read. Try again later.".into()),
            404 => Err("No published versions were found on GitHub.".into()),
            403 | 429 => Err("GitHub is not answering more questions from this network for now. Try again in an hour.".into()),
            other => Err(format!("GitHub did not answer as expected ({other}). Try again later.")),
        }
    }

    /// Looks now. A failure is kept for the status, and what was found before still stands.
    pub async fn check(&self) {
        let found = self.fetch().await;
        let mut seen = self.seen.lock().unwrap();
        seen.tried = Some(Instant::now());
        match found {
            Ok(releases) => *seen = Seen { releases, checked_at: Some(crate::backup::now()), error: None, tried: seen.tried },
            Err(error) => {
                tracing::info!(error, "could not look for a newer version");
                seen.error = Some(error);
            }
        }
    }

    /// Looks when the app starts and once a day after that, unless the owner turned it off.
    pub async fn check_due(&self) {
        let due = {
            let seen = self.seen.lock().unwrap();
            seen.tried.is_none_or(|at| at.elapsed() >= if seen.error.is_some() { RETRY } else { EVERY })
        };
        if due && self.settings().automatic {
            self.check().await;
        }
    }
}

/// Copies the database beside itself, in place of the copy from the update before.
pub async fn keep_copy(store: &Store, dir: &Path) -> Result<(), String> {
    let (kept, unfinished) = (dir.join(COPY), dir.join("books-before-update.tmp"));
    let _ = std::fs::remove_file(&unfinished);
    store.snapshot(&unfinished).await.map_err(|e| e.to_string())?;
    std::fs::rename(&unfinished, &kept).map_err(|e| e.to_string())
}
