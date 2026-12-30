//! The folder the books are in: one app at a time may have it open, and a
//! folder that a cloud service copies is recognized, because a live database
//! there can be damaged by copying it half-written.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::backup::Backup;

/// Ends the app, puts the new version in its place and starts it. It comes back at once, before any of that.
pub type Install = Box<dyn FnOnce() + Send>;

/// What the desktop app can do that a server on its own cannot. Absent, the UI leaves these out.
pub trait Shell: Send + Sync {
    /// Asks the person at the computer for a folder. `None` when they change their mind.
    fn choose_folder(&self, title: &str, start: Option<&Path>) -> Option<PathBuf>;
    /// Asks where to save a file and under what name, starting from `name`. The system asks before one is replaced.
    fn choose_file(&self, title: &str, name: &str) -> Option<PathBuf>;
    /// Asks which books to open instead of these and, if some are chosen, restarts with them.
    fn open_other_books(&self) -> bool;
    /// Starts the app again with the same books, once the answer has reached the page.
    fn restart(&self);
    /// Shows a file or folder in the system's file manager.
    fn reveal(&self, path: &Path) -> Result<(), String>;
    /// The folder with the licences of the software from others in the app, `LICENSES.zip`.
    fn licences(&self) -> Option<PathBuf> {
        None
    }
    /// Draws the owner's attention to the app: an assistant is waiting for them, who may be in another program.
    /// A window that is closed is opened, on `page` if it has to be made again.
    fn call_owner(&self, _page: Option<&str>) {}
    /// Whether this copy can replace itself with a newer version. Otherwise the owner downloads it.
    fn can_update(&self) -> bool {
        false
    }
    /// Downloads the version that `manifest` describes and checks who signed it. Nothing changes until it is installed.
    fn fetch_update(&self, _manifest: &str, _version: &str) -> Result<Install, String> {
        Err("this copy of Skutrix Books cannot update itself".into())
    }
}

/// The books folder as the API sees it.
#[derive(Clone)]
pub struct Folder {
    pub dir: PathBuf,
    /// The port these books are served on now.
    pub port: u16,
    pub shell: Option<Arc<dyn Shell>>,
    pub backup: Backup,
    /// Where the last export or saved invoice went, to show it.
    pub last_export: Arc<std::sync::Mutex<Option<PathBuf>>>,
}

#[derive(Debug, thiserror::Error)]
#[error("These books are already open in another Skutrix Books app or server. Quit that one first: {0}")]
pub struct InUse(pub String);

/// Held for as long as the books are open. Closing the file, or the program ending in any way, releases it.
pub struct Lock(Mutex<Option<File>>);

impl Lock {
    pub fn take(dir: &Path) -> anyhow::Result<Self> {
        let file = File::options().create(true).truncate(false).write(true).open(dir.join("books.lock"))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(InUse(dir.display().to_string()).into()),
            // Some network and virtual drives have no locks. The books still open there.
            Err(TryLockError::Error(e)) => tracing::warn!(error = %e, "this drive does not support locking the books"),
        }
        Ok(Lock(Mutex::new(Some(file))))
    }

    pub fn release(&self) {
        self.0.lock().unwrap().take();
    }
}

/// The cloud service that copies this folder, if it can be told from the path.
pub fn synced_by(path: &Path) -> Option<&'static str> {
    for part in path.components() {
        let name = part.as_os_str().to_string_lossy().to_lowercase();
        let service = match name.as_str() {
            "my drive" | "google drive" | "shared drives" => "Google Drive",
            "icloud drive" | "iclouddrive" | "com~apple~clouddocs" | "mobile documents" => "iCloud",
            n if n == "onedrive" || n.starts_with("onedrive -") || n.starts_with("onedrive-") => "OneDrive",
            n if n == "dropbox" || n.starts_with("dropbox (") => "Dropbox",
            n if n.starts_with("googledrive-") => "Google Drive",
            _ => continue,
        };
        return Some(service);
    }
    // Google Drive for desktop is a drive of its own, with these folders at its top.
    let top = path.ancestors().last()?;
    (cfg!(windows) && top.join("My Drive").is_dir()).then_some("Google Drive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_of_cloud_services_are_recognized() {
        for (path, service) in [
            ("/Users/a/Library/CloudStorage/GoogleDrive-a@example.com/My Drive/books", Some("Google Drive")),
            ("/home/a/Dropbox (Work)/books", Some("Dropbox")),
            ("/home/a/OneDrive - Acme/books", Some("OneDrive")),
            ("/Users/a/Library/Mobile Documents/com~apple~CloudDocs/books", Some("iCloud")),
            ("/home/a/my drive notes/books", None),
            ("/home/a/books", None),
        ] {
            assert_eq!(synced_by(Path::new(path)), service, "{path}");
        }
    }

    #[test]
    fn only_one_app_opens_the_books() {
        let dir = tempfile::tempdir().unwrap();
        let first = Lock::take(dir.path()).unwrap();
        assert!(Lock::take(dir.path()).err().unwrap().is::<InUse>());
        first.release();
        Lock::take(dir.path()).unwrap();
    }
}
