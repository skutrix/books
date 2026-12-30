//! The rate and boundary files that the states of the Streamlined Sales Tax Agreement publish for sellers.
//! https://www.streamlinedsalestax.org/quick-links/r-b-files describes them.
//!
//! A state's two files are downloaded when a rate of it is first wanted, kept in the books folder, and read on this
//! computer. Nothing about a customer or a sale is sent. Once a day at most, when a rate is wanted, the lists of files
//! are read again and a state's files are replaced when it has published new ones.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use skutrix_books_core::salestax::{rate_in_files, FoundRate, StateRates};
use skutrix_books_store::StoreResult;
use tokio::sync::Mutex;

use super::{TaxProvider, TaxProviderDescription, TaxQuestion};
use crate::connectors::problem;

pub const STREAMLINED: &str = "https://www.streamlinedsalestax.org/ratesandboundry";

const STATES: &[&str] = &["AR", "GA", "IA", "IN", "KS", "KY", "MI", "MN", "NC", "ND", "NE", "NJ", "NV", "OH", "OK", "RI", "SD", "TN", "UT", "VT", "WA", "WI", "WV", "WY"];
const LIST_AGAIN: Duration = Duration::from_secs(24 * 60 * 60);
/// The larger files take minutes on a slow line.
const DOWNLOAD: Duration = Duration::from_secs(15 * 60);
/// Far above any of these files, which are tens of megabytes at most.
const MAX_BYTES: u64 = 500 * 1024 * 1024;
const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];

/// The two kinds of file: the folder each is listed in and the letter in its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Rates,
    Boundaries,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Kind::Rates => "Rates",
            Kind::Boundaries => "Boundary",
        }
    }

    fn letter(self) -> &'static str {
        match self {
            Kind::Rates => "R",
            Kind::Boundaries => "B",
        }
    }
}

/// How recent a file is by its name, "WAR2027Q1DEC1.zip": the year and quarter it is for, then the month and day it
/// was made. `None` when it is not named like that, so that nothing else from the page becomes a file name.
fn recency(name: &str, prefix: &str) -> Option<(u32, u32, usize, u32)> {
    let upper = name.to_ascii_uppercase();
    let stem = upper.strip_suffix(".ZIP").or_else(|| upper.strip_suffix(".CSV"))?;
    let (period, made) = stem.strip_prefix(prefix)?.split_once('Q')?;
    let number = |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse::<u32>().ok()).flatten();
    let month = MONTHS.iter().position(|m| made.get(1..4) == Some(m))?;
    let (quarter, day) = (number(made.get(..1)?)?, number(made.get(4..)?)?);
    (period.len() == 4).then_some((number(period)?, quarter, month, day))
}

/// The newest file of a state among those a page lists.
fn newest(page: &str, state: &str, kind: Kind) -> Option<String> {
    let prefix = format!("{state}{}", kind.letter());
    page.split(|c: char| !c.is_ascii_alphanumeric() && c != '.').filter_map(|name| Some((recency(name, &prefix)?, name))).max().map(|(_, name)| name.to_string())
}

pub struct StateFiles {
    base: String,
    dir: PathBuf,
    /// The pages that list the files, and when they were read. One lookup at a time, so that nothing is downloaded twice.
    lists: Mutex<HashMap<Kind, (Instant, String)>>,
}

impl StateFiles {
    pub fn new(base: impl Into<String>, dir: PathBuf) -> Self {
        StateFiles { base: base.into(), dir, lists: Mutex::default() }
    }

    /// The state's newest file of this kind, downloaded if it is not here yet.
    async fn file(&self, http: &reqwest::Client, lists: &mut HashMap<Kind, (Instant, String)>, state: &str, kind: Kind) -> StoreResult<PathBuf> {
        let unreachable = |_| problem("the states' tax files could not be reached; try again later");
        let folder = format!("{}/{}", self.base, kind.folder());
        if lists.get(&kind).is_none_or(|(at, _)| at.elapsed() > LIST_AGAIN) {
            let page = http.get(format!("{folder}/")).send().await.and_then(|r| r.error_for_status()).map_err(unreachable)?.text().await.map_err(unreachable)?;
            lists.insert(kind, (Instant::now(), page));
        }
        let Some(name) = lists.get(&kind).and_then(|(_, page)| newest(page, state, kind)) else {
            return Err(problem("the list of the states' tax files does not have this state; choose the rate by hand"));
        };
        let path = self.dir.join(&name);
        if path.is_file() {
            return Ok(path);
        }
        let mut answer = http.get(format!("{folder}/{name}")).timeout(DOWNLOAD).send().await.and_then(|r| r.error_for_status()).map_err(unreachable)?;
        std::fs::create_dir_all(&self.dir).map_err(|e| unwritten(&self.dir, e))?;
        // It gets its name only once it is here in full.
        let mut part = tempfile::NamedTempFile::new_in(&self.dir).map_err(|e| unwritten(&self.dir, e))?;
        let mut size = 0;
        while let Some(chunk) = answer.chunk().await.map_err(unreachable)? {
            size += chunk.len() as u64;
            if size > MAX_BYTES {
                return Err(problem("a tax file of this state is larger than expected and was not kept; choose the rate by hand"));
            }
            part.write_all(&chunk).map_err(|e| unwritten(&path, e))?;
        }
        part.persist(&path).map_err(|e| unwritten(&path, e.error))?;
        let prefix = format!("{state}{}", kind.letter());
        for old in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let old_name = old.file_name().to_string_lossy().into_owned();
            if old_name != name && recency(&old_name, &prefix).is_some() {
                let _ = std::fs::remove_file(old.path());
            }
        }
        Ok(path)
    }
}

fn unwritten(path: &Path, error: std::io::Error) -> skutrix_books_store::StoreError {
    problem(format!("the state's tax files could not be saved in {}: {error}", path.display()))
}

/// Reads a file that is plain or the only one in a zip archive.
fn open<T>(path: &Path, read: impl FnOnce(&mut dyn Read) -> StoreResult<T>) -> StoreResult<T> {
    let broken = |e: String| problem(format!("the tax file {} cannot be read: {e}", path.display()));
    let mut file = BufReader::new(File::open(path).map_err(|e| broken(e.to_string()))?);
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        return read(&mut file);
    }
    let mut archive = zip::ZipArchive::new(file).map_err(|e| broken(e.to_string()))?;
    if archive.len() != 1 {
        return Err(broken("it should hold one file".into()));
    }
    let mut inside = archive.by_index(0).map_err(|e| broken(e.to_string()))?;
    read(&mut inside)
}

#[async_trait]
impl TaxProvider for StateFiles {
    fn describe(&self) -> TaxProviderDescription {
        TaxProviderDescription {
            id: "state-files",
            name: "The state's published files",
            states: STATES,
            about: "The state publishes its rates as files for sellers. They are downloaded to your computer and read there, so nothing about your customers is sent. The first look-up in a state takes longer.",
            website: "https://www.streamlinedsalestax.org/quick-links/r-b-files",
            taxed: "https://www.streamlinedsalestax.org/Shared-Pages/State-taxability-matrix",
        }
    }

    async fn rate(&self, http: &reqwest::Client, question: &TaxQuestion) -> StoreResult<FoundRate> {
        let mut lists = self.lists.lock().await;
        let state = question.address.state;
        let rates = self.file(http, &mut lists, state, Kind::Rates).await?;
        let boundaries = self.file(http, &mut lists, state, Kind::Boundaries).await?;
        let question = question.clone();
        // Some of these files hold millions of records.
        let read = move || {
            let rates = open(&rates, |file| Ok(StateRates::read(file, state)?))?;
            open(&boundaries, |file| Ok(rate_in_files(BufReader::new(file), &rates, &question.address, question.day, question.seller_within)?))
        };
        tokio::task::spawn_blocking(read).await.map_err(|e| problem(format!("the state's tax files could not be read: {e}")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_file_of_a_state_is_taken_from_the_list() {
        let page = r#"<a href="/ratesandboundry/Rates/WAR2026Q4SEP3.zip">WAR2026Q4SEP3.zip</a> <a href="/x/WAR2027Q1DEC1.zip">WAR2027Q1DEC1.zip</a>
            <a href="/x/WAR2027Q1NOV20.zip">WAR2027Q1NOV20.zip</a> <a href="/x/WAB2027Q1DEC9.zip">b</a> <a href="/x/KYR2012Q4Aug13.csv">KY</a>"#;
        assert_eq!(newest(page, "WA", Kind::Rates).as_deref(), Some("WAR2027Q1DEC1.zip"));
        assert_eq!(newest(page, "WA", Kind::Boundaries).as_deref(), Some("WAB2027Q1DEC9.zip"));
        assert_eq!(newest(page, "KY", Kind::Rates).as_deref(), Some("KYR2012Q4Aug13.csv"));
        assert_eq!(newest(page, "OH", Kind::Rates), None);
    }

    #[test]
    fn only_a_name_of_the_known_form_becomes_a_file() {
        for name in ["WAR2027Q1DEC1.exe", "WAR2027Q1DEC.zip", "WAR27Q1DEC1.zip", "WAR..Q1DEC1.zip", "WAR2027Q1XXX1.zip", "WAR.zip", "WARé"] {
            assert!(recency(name, "WAR").is_none(), "{name}");
        }
    }
}
