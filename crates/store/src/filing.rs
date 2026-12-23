//! Keeps each document's file where a person would look for it: in folders by
//! year, month and vendor. The database holds the place and the fingerprint, so
//! a file is moved when its description is corrected, and one that somebody
//! moved or renamed by hand is found again by its content.

use std::path::{Path, PathBuf};

use skutrix_books_core::filing::{company_folder, numbered, place, Filing};
use chrono::NaiveDate;
use sha2::{Digest, Sha256};

use crate::{Store, StoreResult};

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// The file under `folder` with this content, leaving out the ones in `taken`.
fn find_by_content(folder: &Path, sha256: &str, size: u64, taken: &[PathBuf]) -> Option<PathBuf> {
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file()
                && entry.metadata().is_ok_and(|m| m.len() == size)
                && !taken.contains(&path)
                && std::fs::read(&path).is_ok_and(|bytes| hex::encode(Sha256::digest(&bytes)) == sha256)
            {
                return Some(path);
            }
        }
    }
    None
}

impl Store {
    /// The folder every kept file is under.
    pub fn documents_dir(&self) -> PathBuf {
        self.files.join("documents")
    }

    /// Where a file waits until it is filed: under its fingerprint.
    pub(crate) fn unfiled_path(&self, sha256: &str) -> PathBuf {
        self.documents_dir().join(&sha256[..2]).join(sha256)
    }

    /// The document's file, or `None` when it is nowhere in the documents folder.
    pub(crate) async fn locate_file(&self, id: i64) -> StoreResult<Option<PathBuf>> {
        let (sha256, size, stored): (String, i64, String) =
            sqlx::query_as("SELECT sha256, size_bytes, stored_path FROM documents WHERE id = ?1").bind(id).fetch_one(&self.pool).await?;
        if !stored.is_empty() {
            let path = self.documents_dir().join(&stored);
            if path.is_file() {
                return Ok(Some(path));
            }
        }
        let waiting = self.unfiled_path(&sha256);
        if waiting.is_file() {
            return Ok(Some(waiting));
        }
        // Another company may keep the same file; its copy is not this document's.
        let taken: Vec<String> = sqlx::query_scalar("SELECT stored_path FROM documents WHERE sha256 = ?1 AND id <> ?2 AND stored_path <> ''")
            .bind(&sha256)
            .bind(id)
            .fetch_all(&self.pool)
            .await?;
        let folder = self.documents_dir();
        let found = tokio::task::spawn_blocking(move || {
            // Built up part by part, so that it compares equal to a path read from disk.
            let taken: Vec<PathBuf> = taken.iter().map(|t| t.split('/').fold(folder.clone(), |path, part| path.join(part))).collect();
            find_by_content(&folder, &sha256, size as u64, &taken)
        })
        .await
        .unwrap_or_default();
        Ok(found)
    }

    /// Moves a document's file to where its description says it belongs. A file that cannot be moved now,
    /// because it is open in another program, stays where it is and is tried again when the books are next opened.
    pub(crate) async fn file_document(&self, id: i64) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        #[allow(clippy::type_complexity)]
        let (sha256, stored, company, filename, counterparty, date, amount_cents): (String, String, String, String, String, String, Option<i64>) = sqlx::query_as(
            "SELECT d.sha256, d.stored_path, c.name, d.filename, d.counterparty, COALESCE(d.document_date, d.period_end, substr(d.added_at, 1, 10)), d.amount_cents
             FROM documents d JOIN companies c ON c.id = d.company_id WHERE d.id = ?1",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        let filing = Filing { date: NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok(), vendor: &counterparty, amount_cents, filename: &filename };
        let wanted = format!("{}/{}", company_folder(&company), place(&filing));
        let folder = self.documents_dir();
        if (stored == wanted || stored == numbered(&wanted, id)) && folder.join(&stored).is_file() {
            return Ok(());
        }
        let Some(from) = self.locate_file(id).await? else {
            tracing::warn!(document = id, "the file is missing from the documents folder");
            return Ok(());
        };
        let mut place = wanted;
        let mut to = folder.join(&place);
        if to.exists() && !same_file(&from, &to) {
            place = numbered(&place, id);
            to = folder.join(&place);
        }
        let shared: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM documents WHERE sha256 = ?1 AND stored_path = '' AND id <> ?2").bind(&sha256).bind(id).fetch_one(&self.pool).await?;
        let copy = shared > 0 && from == self.unfiled_path(&sha256);
        let moved = || -> std::io::Result<()> {
            std::fs::create_dir_all(to.parent().expect("a filed document has a folder"))?;
            if same_file(&from, &to) {
                Ok(())
            } else if copy {
                std::fs::copy(&from, &to).map(|_| ())
            } else {
                std::fs::rename(&from, &to)
            }
        }();
        if let Err(e) = moved {
            tracing::warn!(document = id, path = %from.display(), error = %e, "the file could not be moved to where it belongs");
            self.remove_empty_folders(&to);
            return Ok(());
        }
        // Should this fail, the file is found again by its content.
        sqlx::query("UPDATE documents SET stored_path = ?2 WHERE id = ?1").bind(id).bind(&place).execute(&self.pool).await?;
        self.remove_empty_folders(&from);
        Ok(())
    }

    /// Files every document that is not where it belongs.
    pub(crate) async fn file_documents(&self) -> StoreResult<()> {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM documents ORDER BY id").fetch_all(&self.pool).await?;
        for id in ids {
            self.file_document(id).await?;
        }
        Ok(())
    }

    /// Removes the folders above a file that has gone, as far as they are empty. A folder with anything in it is left alone.
    pub(crate) fn remove_empty_folders(&self, file: &Path) {
        let top = self.documents_dir();
        let mut folder = file.parent();
        while let Some(path) = folder.filter(|p| p.starts_with(&top) && *p != top) {
            if std::fs::remove_dir(path).is_err() {
                break;
            }
            folder = path.parent();
        }
    }
}
