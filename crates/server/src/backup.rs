//! Copies the books to a folder the owner chose, which may be one a cloud
//! service uploads. Only finished copies are put there: a snapshot of the
//! database, and each document once its content has been checked. The backup is
//! itself a books folder and can be opened as one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use skutrix_books_store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The folder made inside the one the owner chose.
pub const FOLDER: &str = "Skutrix Books backup";
/// Daily copies of the database kept beside the current one.
const EARLIER: usize = 14;
const EVERY_HOURS: i64 = 24;
const RETRY_MINUTES: i64 = 60;

/// Kept in the books folder as `backup.json`; the place of a backup belongs to this computer, not to the books.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Tells one set of books from another, so that two never share a backup.
    books_id: String,
    folder: Option<PathBuf>,
    last_at: Option<String>,
    last_try_at: Option<String>,
    last_error: Option<String>,
}

/// Kept in the backup as `backup-contents.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Contents {
    books_id: String,
    /// Where the backup is, which tells it from a copy of it that was made to restore the books.
    #[serde(default)]
    at: PathBuf,
    /// The files this app put there, by document.
    files: BTreeMap<i64, Placed>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Placed {
    path: String,
    sha256: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupStatus {
    /// The folder the owner chose, and the one within it that holds the copy.
    pub folder: Option<String>,
    pub path: Option<String>,
    pub synced_by: Option<&'static str>,
    pub last_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone)]
pub struct Backup {
    dir: PathBuf,
    /// One backup at a time.
    running: Arc<tokio::sync::Mutex<()>>,
}

pub(crate) fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// How long ago a recorded time was.
fn since(at: &Option<String>) -> chrono::Duration {
    at.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map_or(chrono::Duration::MAX, |t| chrono::Utc::now().signed_duration_since(t))
}

/// Writes a file so that it is either there in full or not at all.
fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let shown = |e: std::io::Error| format!("could not write {}: {e}", path.display());
    std::fs::create_dir_all(path.parent().expect("a file has a folder")).map_err(shown)?;
    let mut partial = path.as_os_str().to_owned();
    partial.push(".part");
    let partial = PathBuf::from(partial);
    std::fs::write(&partial, bytes).map_err(shown)?;
    std::fs::rename(&partial, path).map_err(shown)
}

fn read_contents(dir: &Path) -> Option<Contents> {
    serde_json::from_slice(&std::fs::read(dir.join("backup-contents.json")).ok()?).ok()
}

/// Whether this folder is a backup in its place, as opposed to a copy of one.
pub fn is_backup(dir: &Path) -> bool {
    read_contents(dir).is_some_and(|c| matches!((c.at.canonicalize(), dir.canonicalize()), (Ok(a), Ok(b)) if a == b))
}

/// Keeps the newest daily copies. Only files named as this app names them are considered.
fn drop_old_copies(folder: &Path) {
    let mut copies: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            name.strip_prefix("books ").and_then(|n| n.strip_suffix(".db")).is_some_and(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
        })
        .collect();
    copies.sort();
    let extra = copies.len().saturating_sub(EARLIER);
    for old in &copies[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

impl Backup {
    pub fn new(dir: PathBuf) -> Self {
        Backup { dir, running: Default::default() }
    }

    fn settings(&self) -> Settings {
        std::fs::read(self.dir.join("backup.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(&self, settings: &Settings) -> Result<(), String> {
        put(&self.dir.join("backup.json"), &serde_json::to_vec_pretty(settings).expect("settings serialize"))
    }

    pub fn status(&self) -> BackupStatus {
        let s = self.settings();
        BackupStatus {
            synced_by: s.folder.as_deref().and_then(crate::folder::synced_by),
            path: s.folder.as_ref().map(|f| f.join(FOLDER).display().to_string()),
            folder: s.folder.map(|f| f.display().to_string()),
            last_at: s.last_at,
            last_error: s.last_error,
        }
    }

    /// Where the copy is, if a folder is set.
    pub fn path(&self) -> Option<PathBuf> {
        self.settings().folder.map(|f| f.join(FOLDER))
    }

    /// Sets the folder to back up to, or with `None` stops backing up. What is already there stays.
    pub async fn set_folder(&self, folder: Option<PathBuf>) -> Result<(), String> {
        let _running = self.running.lock().await;
        let mut settings = self.settings();
        if let Some(folder) = &folder {
            if !folder.is_absolute() || !folder.is_dir() {
                return Err(format!("{} is not a folder on this computer", folder.display()));
            }
            let (books, target) = (self.dir.canonicalize().map_err(|e| e.to_string())?, folder.canonicalize().map_err(|e| e.to_string())?);
            if target.starts_with(&books) {
                return Err("choose a folder outside the books folder, so that losing one does not lose both".into());
            }
            if books.starts_with(target.join(FOLDER)) {
                return Err("these books are themselves in that backup; choose another folder".into());
            }
        }
        if settings.books_id.is_empty() {
            // Books restored from a backup go on with it.
            settings.books_id = read_contents(&self.dir).map(|c| c.books_id).unwrap_or_default();
        }
        if settings.books_id.is_empty() {
            let seed = format!("{}{:?}{}", self.dir.display(), std::time::SystemTime::now(), std::process::id());
            settings.books_id = hex::encode(&Sha256::digest(seed.as_bytes())[..16]);
        }
        if let Some(folder) = &folder {
            self.contents(&folder.join(FOLDER), &settings.books_id)?;
        }
        if settings.folder != folder {
            settings.last_at = None;
        }
        settings.folder = folder;
        settings.last_error = None;
        self.save(&settings)
    }

    /// What the backup folder holds. Refuses one that holds other books, or that this app did not make.
    fn contents(&self, root: &Path, books_id: &str) -> Result<Contents, String> {
        match std::fs::read(root.join("backup-contents.json")) {
            Ok(bytes) => {
                let contents: Contents = serde_json::from_slice(&bytes).map_err(|e| format!("the list of files in {} cannot be read: {e}", root.display()))?;
                if contents.books_id != books_id {
                    return Err(format!("{} already holds a backup of other books; choose another folder", root.display()));
                }
                Ok(contents)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if root.join("books.db").exists() {
                    return Err(format!("{} already holds books that this app did not put there; choose another folder", root.display()));
                }
                Ok(Contents { books_id: books_id.to_string(), at: root.to_path_buf(), files: BTreeMap::new() })
            }
            Err(e) => Err(format!("{} cannot be read: {e}", root.display())),
        }
    }

    /// Backs up now, and records how it went.
    pub async fn run(&self, store: &Store) -> Result<(), String> {
        let _running = self.running.lock().await;
        let settings = self.settings();
        let Some(folder) = settings.folder.clone() else { return Err("no backup folder is set".into()) };
        let outcome = self.copy(store, &folder, &settings.books_id).await;
        let at = now();
        let recorded = match &outcome {
            Ok(()) => Settings { last_at: Some(at.clone()), last_try_at: Some(at), last_error: None, ..settings },
            Err(e) => Settings { last_try_at: Some(at), last_error: Some(e.clone()), ..settings },
        };
        self.save(&recorded)?;
        outcome
    }

    /// Backs up if a day has passed since the last one, or an hour since one that failed.
    pub async fn run_due(&self, store: &Store) {
        let s = self.settings();
        if s.folder.is_none() || since(&s.last_at) < chrono::Duration::hours(EVERY_HOURS) || (s.last_error.is_some() && since(&s.last_try_at) < chrono::Duration::minutes(RETRY_MINUTES)) {
            return;
        }
        match self.run(store).await {
            Ok(()) => tracing::info!("the books were backed up"),
            Err(e) => tracing::warn!(error = %e, "the backup failed"),
        }
    }

    async fn copy(&self, store: &Store, folder: &Path, books_id: &str) -> Result<(), String> {
        // A drive that is not connected must not be mistaken for an empty one.
        if !folder.is_dir() {
            return Err(format!("the backup folder is not available: {}", folder.display()));
        }
        let root = folder.join(FOLDER);
        let mut contents = self.contents(&root, books_id)?;
        contents.at = root.clone();

        // The database is copied to this computer's disk first, so that only a finished file reaches the backup.
        let snapshot = self.dir.join("backup-in-progress.db");
        let _ = std::fs::remove_file(&snapshot);
        let database = async {
            store.snapshot(&snapshot).await.map_err(|e| format!("the database could not be copied: {e}"))?;
            tokio::fs::read(&snapshot).await.map_err(|e| format!("the copy of the database could not be read: {e}"))
        }
        .await;
        let _ = std::fs::remove_file(&snapshot);
        let database = database?;

        let files = store.kept_files().await.map_err(|e| e.to_string())?;
        let list = root.join("backup-contents.json");
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            // Written first, so that whatever happens next the folder is known as this app's.
            let save = |contents: &Contents| put(&list, &serde_json::to_vec_pretty(contents).expect("contents serialize"));
            save(&contents)?;
            let documents = root.join("documents");
            let mut lost = Vec::new();
            let mut left_behind = Vec::new();
            for file in &files {
                let placed = Placed { path: file.stored_path.clone(), sha256: file.sha256.clone() };
                if contents.files.get(&file.document_id) == Some(&placed) && documents.join(&placed.path).is_file() {
                    continue;
                }
                // A damaged or missing file never replaces the good copy already in the backup.
                let bytes = file.path.as_ref().and_then(|p| std::fs::read(p).ok()).filter(|b| hex::encode(Sha256::digest(b)) == file.sha256);
                let Some(bytes) = bytes else {
                    lost.push(file.document_id);
                    continue;
                };
                put(&documents.join(&placed.path), &bytes)?;
                if let Some(before) = contents.files.insert(file.document_id, placed) {
                    left_behind.push(before.path);
                }
            }
            put(&root.join("books.db"), &database)?;
            let earlier = root.join("earlier");
            put(&earlier.join(format!("books {}.db", chrono::Local::now().format("%Y-%m-%d"))), &database)?;
            drop_old_copies(&earlier);
            save(&contents)?;
            // The old place of a file that has since moved, unless another file is there now.
            let used: std::collections::HashSet<&str> = contents.files.values().map(|p| p.path.as_str()).collect();
            for path in left_behind.iter().filter(|p| !used.contains(p.as_str())) {
                let old = documents.join(path);
                let _ = std::fs::remove_file(&old);
                let mut empty = old.parent();
                while let Some(folder) = empty.filter(|f| f.starts_with(&documents) && *f != documents) {
                    if std::fs::remove_dir(folder).is_err() {
                        break;
                    }
                    empty = folder.parent();
                }
            }
            if lost.is_empty() {
                Ok(())
            } else {
                let ids = lost.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
                Err(format!("everything else was backed up, but the files of these documents are missing or damaged: {ids}"))
            }
        })
        .await
        .map_err(|e| format!("the backup stopped: {e}"))?
    }
}
