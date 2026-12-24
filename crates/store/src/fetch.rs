//! Collecting documents with a browser: what to look for, grouped by vendor, and taking in what was downloaded.
//!
//! The agent drives the owner's browser; it has no access to files. What it downloads lands in the owner's
//! downloads folder, and `collect_downloads` hands the files that appeared there during the run to the one
//! intake route every document takes.

use std::path::PathBuf;
use std::time::SystemTime;

use skutrix_books_core::fetchguide;
use skutrix_books_core::jobs::JobKey;
use skutrix_books_core::{Actor, CoreError};
use serde::Serialize;

use crate::documents::{Description, NewDocument};
use crate::intake::{IntakeOptions, IntakeOutcome};
use crate::missing::{MissingDocument, MissingFilter};
use crate::{Store, StoreError, StoreResult};

/// The most files taken from the downloads folder in one call.
const MAX_COLLECTED: usize = 60;

/// One vendor's payments that lack a document, with where its documents are kept.
#[derive(Debug, Clone, Serialize)]
pub struct FetchTarget {
    pub vendor: String,
    /// Set when it is one of the owner's vendors, whose page and guidance the owner keeps on the vendor itself.
    pub vendor_id: Option<i64>,
    /// The page to open first. Empty when no guide exists for the vendor.
    pub site: String,
    pub how: String,
    /// What the owner has said about fetching from this vendor, such as which account to continue with.
    pub owner_note: String,
    pub entries: Vec<MissingDocument>,
}

/// What collecting the downloads did.
#[derive(Debug, Clone, Serialize)]
pub struct Collected {
    pub folder: String,
    pub files: Vec<IntakeOutcome>,
    /// Files still being written by the browser; call again when the download has finished.
    pub unfinished: Vec<String>,
}

impl Store {
    /// The folder the browser downloads into. `SKUTRIX_BOOKS_DOWNLOADS` overrides the usual one.
    pub fn downloads_dir(&self) -> PathBuf {
        if let Some(dir) = std::env::var_os("SKUTRIX_BOOKS_DOWNLOADS").filter(|d| !d.is_empty()) {
            return PathBuf::from(dir);
        }
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).unwrap_or_default();
        PathBuf::from(home).join("Downloads")
    }

    /// Payments that are not posted and lack a document, grouped by the vendor whose site would have it. Those no guide covers come last.
    pub async fn fetch_targets(&self, company_id: i64) -> StoreResult<Vec<FetchTarget>> {
        let missing = self.missing_documents(company_id, &MissingFilter { limit: Some(2000), ..Default::default() }).await?;
        let mut targets: Vec<FetchTarget> = Vec::new();
        let mut other = Vec::new();
        let vendor_of = self.vendors_of_missing(company_id, &missing.items).await?;
        let vendors: Vec<(i64, String, String, String, bool)> = sqlx::query_as(
            "SELECT v.id, v.name, v.website, v.instructions, EXISTS (SELECT 1 FROM vendor_connections c WHERE c.vendor_id = v.id AND c.last_error IS NULL) FROM vendors v WHERE v.company_id = ?1",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        for (entry, vendor) in missing.items.into_iter().zip(vendor_of) {
            if let Some((id, name, website, instructions, connected)) = vendor.and_then(|id| vendors.iter().find(|v| v.0 == id)) {
                match targets.iter_mut().find(|t| t.vendor_id == Some(*id)) {
                    Some(target) => target.entries.push(entry),
                    None => {
                        // What the owner did not say about the vendor, the built-in guide may know.
                        let guide = fetchguide::guide_for(name);
                        let own_site = !website.is_empty();
                        let mut how = guide.filter(|g| !own_site || g.site == website).map(|g| g.how.to_string()).unwrap_or_default();
                        if *connected {
                            how = format!("This vendor is connected, so most of its documents arrive on their own; fetch only what is still missing after a recent check. {how}");
                        }
                        targets.push(FetchTarget {
                            vendor: name.clone(),
                            vendor_id: Some(*id),
                            site: if own_site { website.clone() } else { guide.map(|g| g.site.to_string()).unwrap_or_default() },
                            owner_note: if how.contains(instructions.as_str()) { String::new() } else { instructions.clone() },
                            how,
                            entries: vec![entry],
                        });
                    }
                }
                continue;
            }
            let words = format!("{} {}", entry.memo, entry.bank_description.as_deref().unwrap_or(""));
            match fetchguide::guide_for(&words) {
                Some(guide) => match targets.iter_mut().find(|t| t.vendor_id.is_none() && t.vendor == guide.vendor) {
                    Some(target) => target.entries.push(entry),
                    None => targets.push(FetchTarget { vendor: guide.vendor.into(), vendor_id: None, site: guide.site.into(), how: guide.how.into(), owner_note: String::new(), entries: vec![entry] }),
                },
                None => other.push(entry),
            }
        }
        if !other.is_empty() {
            targets.push(FetchTarget {
                vendor: "Other".into(),
                vendor_id: None,
                site: String::new(),
                how: "No guide exists for these. Fetch one only when the entry itself tells you which vendor's site has the document.".into(),
                owner_note: String::new(),
                entries: other,
            });
        }
        let notes: Vec<(String, String)> = sqlx::query_as("SELECT vendor, note FROM fetch_notes WHERE company_id = ?1").bind(company_id).fetch_all(&self.pool).await?;
        for target in targets.iter_mut().filter(|t| t.vendor_id.is_none()) {
            if let Some((_, note)) = notes.iter().find(|(vendor, _)| *vendor == target.vendor) {
                target.owner_note = note.clone();
            }
        }
        Ok(targets)
    }

    /// Sets, or with an empty note clears, what the owner tells the fetch job about one vendor.
    pub async fn set_fetch_note(&self, actor: &Actor, company_id: i64, vendor: &str, note: &str) -> StoreResult<Vec<FetchTarget>> {
        skutrix_books_core::policy::ensure(actor, skutrix_books_core::policy::Action::Administer)?;
        let (vendor, note) = (vendor.trim(), note.trim());
        if vendor.is_empty() || note.chars().count() > 500 {
            return Err(CoreError::Invalid("a vendor is required, and a note of at most 500 characters".into()).into());
        }
        {
            let _guard = self.write.lock().await;
            if note.is_empty() {
                sqlx::query("DELETE FROM fetch_notes WHERE company_id = ?1 AND vendor = ?2").bind(company_id).bind(vendor).execute(&self.pool).await?;
            } else {
                sqlx::query("INSERT INTO fetch_notes (company_id, vendor, note, set_by, set_at) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (company_id, vendor) DO UPDATE SET note = excluded.note, set_by = excluded.set_by, set_at = excluded.set_at")
                    .bind(company_id)
                    .bind(vendor)
                    .bind(note)
                    .bind(actor.token_id)
                    .bind(crate::now())
                    .execute(&self.pool)
                    .await?;
            }
        }
        self.fetch_targets(company_id).await
    }

    /// Takes in the files that appeared in the downloads folder since the caller's fetch run began. Only a running
    /// fetch job may call it; each file goes through intake like any other document, and stays where it was downloaded.
    pub async fn collect_downloads(&self, actor: &Actor, company_id: i64, site: &str) -> StoreResult<Collected> {
        let run: Option<(i64, Option<String>)> = sqlx::query_as("SELECT id, started_at FROM job_runs WHERE token_id = ?1 AND company_id = ?2 AND job_key = ?3 AND status = 'running'")
            .bind(actor.token_id)
            .bind(company_id)
            .bind(JobKey::Fetch.as_str())
            .fetch_optional(&self.pool)
            .await?;
        let Some((run_id, Some(started_at))) = run else {
            return Err(CoreError::Invalid("downloads are collected only during a 'fetch' job run started by the owner".into()).into());
        };
        let since: SystemTime = chrono::DateTime::parse_from_rfc3339(&started_at)
            .map_err(|e| StoreError::Conflict(format!("the run's start time cannot be read: {e}")))?
            .into();
        self.collect_from(actor, company_id, run_id, self.downloads_dir(), since, site).await
    }

    /// The same, from a given folder and moment. A file is taken once per run.
    pub(crate) async fn collect_from(&self, actor: &Actor, company_id: i64, run_id: i64, folder: PathBuf, since: SystemTime, site: &str) -> StoreResult<Collected> {
        let listing = folder.clone();
        let found = tokio::task::spawn_blocking(move || -> Result<Vec<(String, PathBuf, u64, SystemTime)>, String> {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(&listing).map_err(|e| format!("the downloads folder {} cannot be read: {e}", listing.display()))? {
                let Ok(entry) = entry else { continue };
                let Ok(meta) = entry.metadata() else { continue };
                let Ok(changed) = meta.modified() else { continue };
                if meta.is_file() && changed >= since {
                    found.push((entry.file_name().to_string_lossy().to_string(), entry.path(), meta.len(), changed));
                }
            }
            found.sort_by_key(|f| f.3);
            Ok(found)
        })
        .await
        .map_err(|e| StoreError::Conflict(e.to_string()))?
        .map_err(StoreError::Conflict)?;

        let mut out = Collected { folder: folder.display().to_string(), files: Vec::new(), unfinished: Vec::new() };
        for (name, path, size, _) in found {
            let lower = name.to_lowercase();
            if [".crdownload", ".part", ".tmp", ".download"].iter().any(|end| lower.ends_with(end)) {
                out.unfinished.push(name);
                continue;
            }
            if size > skutrix_books_core::doctext::MAX_DOCUMENT_BYTES as u64 || out.files.len() >= MAX_COLLECTED {
                continue;
            }
            if !self.collected.lock().expect("no panics while held").insert((run_id, name.clone(), size)) {
                continue;
            }
            let Ok(bytes) = tokio::fs::read(&path).await else { continue };
            let new = NewDocument { filename: name, bytes, source: "fetch".into(), source_detail: site.trim().chars().take(300).collect(), description: Description::default() };
            out.files.push(self.intake_document(actor, company_id, new, IntakeOptions::default()).await?);
        }
        Ok(out)
    }
}
