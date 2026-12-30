//! The line between an assistant and the app's window: the window hears of every change to the books, tells what
//! page it is on, opens the page an assistant wants to show, and puts its questions to the owner.
//!
//! All of it is kept in memory. A question does not outlive the assistant that asked it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use skutrix_books_core::{Actor, CoreError};
use skutrix_books_store::{Store, StoreError, StoreResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};

use crate::folder::Shell;

/// How long one call waits when the caller has not said it can wait longer. Programs give up on a call after a minute.
const WAIT_SECONDS: u64 = 45;
/// How long an assistant is kept waiting in all.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
/// How often to look whether the owner has done what a question is about, besides when the books say they changed.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// A question nobody has come back for in this long is forgotten.
const FORGOTTEN: Duration = Duration::from_secs(5 * 60);

/// What the window is told.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// The stream is open.
    Hello,
    /// Something in the books, the jobs or the questions is different.
    Changed,
    /// An assistant wants to show this page.
    Open { path: String, note: Option<String>, by: String },
}

/// The page the owner has open.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct View {
    pub path: String,
    #[serde(default)]
    pub title: String,
}

/// What ends the wait for an answer by itself.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Until {
    ProposalDecided { proposal_id: i64 },
    DocumentAttached { company_id: i64, entry_id: i64 },
}

#[derive(Debug, Clone, Serialize)]
pub struct Ask {
    pub id: u64,
    pub question: String,
    pub detail: Option<String>,
    pub buttons: Vec<String>,
    /// The page it is about.
    pub path: Option<String>,
    pub until: Option<Until>,
    pub by: String,
    #[serde(skip)]
    token_id: i64,
    #[serde(skip)]
    asked: Instant,
    #[serde(skip)]
    waited: Instant,
    #[serde(skip)]
    waiting: usize,
    #[serde(skip)]
    outcome: Option<Outcome>,
}

pub struct NewAsk {
    pub question: String,
    pub detail: Option<String>,
    pub buttons: Vec<String>,
    pub path: Option<String>,
    pub until: Option<Until>,
}

#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    Answered(String),
    Dismissed,
    Done(String),
}

struct Inner {
    store: Arc<Store>,
    shell: Option<Arc<dyn Shell>>,
    events: broadcast::Sender<Event>,
    windows: AtomicUsize,
    view: Mutex<Option<View>>,
    asks: Mutex<(u64, Vec<Ask>)>,
    asks_changed: watch::Sender<u64>,
}

#[derive(Clone)]
pub struct Live(Arc<Inner>);

/// A window's place in the stream of events.
pub struct Listener {
    live: Live,
    events: broadcast::Receiver<Event>,
    books: watch::Receiver<u64>,
    greeted: bool,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.live.0.windows.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Listener {
    /// The next event. `None` when the app is closing.
    pub async fn next(&mut self) -> Option<Event> {
        if !std::mem::replace(&mut self.greeted, true) {
            return Some(Event::Hello);
        }
        tokio::select! {
            event = self.events.recv() => match event {
                Ok(event) => Some(event),
                // Too far behind to know what was missed.
                Err(broadcast::error::RecvError::Lagged(_)) => Some(Event::Changed),
                Err(broadcast::error::RecvError::Closed) => None,
            },
            changed = self.books.changed() => {
                changed.ok()?;
                // One action often commits several times, and the database speaks up just before it is done.
                tokio::time::sleep(Duration::from_millis(120)).await;
                self.books.borrow_and_update();
                Some(Event::Changed)
            }
        }
    }
}

fn invalid<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(StoreError::Core(CoreError::Invalid(message.into())))
}

/// Counts a call as waiting for as long as it is, however it ends.
struct Waiting<'a>(&'a Live, u64);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.with(self.1, |ask| {
            ask.waiting -= 1;
            ask.waited = Instant::now();
        });
    }
}

impl Live {
    pub fn new(store: Arc<Store>, shell: Option<Arc<dyn Shell>>) -> Self {
        Live(Arc::new(Inner { store, shell, events: broadcast::channel(64).0, windows: AtomicUsize::new(0), view: Mutex::new(None), asks: Default::default(), asks_changed: watch::channel(0).0 }))
    }

    pub fn listen(&self) -> Listener {
        self.0.windows.fetch_add(1, Ordering::Relaxed);
        Listener { live: self.clone(), events: self.0.events.subscribe(), books: self.0.store.changes(), greeted: false }
    }

    fn need_window(&self) -> StoreResult<()> {
        if self.0.windows.load(Ordering::Relaxed) == 0 {
            return invalid("the Skutrix Books window is not open, so the owner cannot see this. Say it in your answer instead.");
        }
        Ok(())
    }

    pub fn set_view(&self, view: View) {
        *self.0.view.lock().unwrap() = Some(view);
    }

    pub fn view(&self) -> StoreResult<Value> {
        self.need_window()?;
        let Some(view) = self.0.view.lock().unwrap().clone() else { return invalid("the window has not said yet what it shows; try again in a moment") };
        Ok(describe(&view))
    }

    pub fn show(&self, by: &Actor, path: String, note: Option<String>) -> StoreResult<Value> {
        self.need_window()?;
        let _ = self.0.events.send(Event::Open { path, note: note.filter(|n| !n.trim().is_empty()), by: name_of(by) });
        Ok(json!({ "shown": true, "note": "If the owner is typing on the page they are on, it is offered to them instead of opened. get_view tells what is open." }))
    }

    fn with<T>(&self, id: u64, f: impl FnOnce(&mut Ask) -> T) -> Option<T> {
        self.0.asks.lock().unwrap().1.iter_mut().find(|a| a.id == id).map(f)
    }

    fn asks_changed(&self) {
        self.0.asks_changed.send_modify(|n| *n += 1);
        let _ = self.0.events.send(Event::Changed);
    }

    /// Puts a question to the owner and returns its number.
    pub fn ask(&self, by: &Actor, new: NewAsk) -> StoreResult<u64> {
        // The app opens its window for a question. A server without the app has none to open.
        if self.0.shell.is_none() {
            self.need_window()?;
        }
        if new.question.trim().is_empty() {
            return invalid("the question is empty");
        }
        if new.buttons.len() > 5 || new.buttons.iter().any(|b| b.trim().is_empty() || b.chars().count() > 60) {
            return invalid("give at most 5 buttons, each with a short text");
        }
        let page = new.path.clone();
        let id = {
            let mut asks = self.0.asks.lock().unwrap();
            // Asking the same again, after a lost connection for instance, does not fill the window.
            asks.1.retain(|a| !(a.token_id == by.token_id && a.question == new.question));
            if asks.1.iter().filter(|a| a.token_id == by.token_id && a.outcome.is_none()).count() >= 3 {
                return invalid("three of your questions are still open; wait for an answer to one of them first");
            }
            asks.0 += 1;
            let id = asks.0;
            let now = Instant::now();
            asks.1.push(Ask {
                id,
                question: new.question.trim().into(),
                detail: new.detail.filter(|d| !d.trim().is_empty()),
                buttons: new.buttons,
                path: new.path,
                until: new.until,
                by: name_of(by),
                token_id: by.token_id,
                asked: now,
                waited: now,
                waiting: 0,
                outcome: None,
            });
            id
        };
        self.asks_changed();
        if let Some(path) = page.clone() {
            let _ = self.0.events.send(Event::Open { path, note: None, by: name_of(by) });
        }
        if let Some(shell) = &self.0.shell {
            shell.call_owner(page.as_deref());
        }
        Ok(id)
    }

    /// Waits for the answer, for as long as the caller's connection allows.
    pub async fn wait(&self, by: &Actor, id: u64, patient: bool) -> StoreResult<Value> {
        // Someone else's question is as good as none.
        let known = self.with(id, |ask| (ask.token_id == by.token_id).then(|| ask.waiting += 1)).flatten();
        if known.is_none() {
            return Err(StoreError::NotFound(format!("question {id}; it was answered or has expired")));
        }
        let waiting = Waiting(self, id);
        let limit = Duration::from_secs(if patient { skutrix_books_harness::PATIENT_WAIT_SECONDS } else { WAIT_SECONDS });
        let answered = tokio::time::timeout(limit, self.outcome(id)).await;
        drop(waiting);
        let answer = match answered {
            Ok(outcome) => {
                // Settled, or about something that is not there: either way the question goes.
                self.forget(id);
                let outcome = outcome?;
                match outcome {
                    Some(Outcome::Answered(answer)) => json!({ "status": "answered", "answer": answer }),
                    Some(Outcome::Done(what)) => json!({ "status": "done", "what": what }),
                    Some(Outcome::Dismissed) | None => json!({ "status": "dismissed", "note": "The owner closed the question without an answer. Do not ask it again; go on without it or stop and say what is left." }),
                }
            }
            Err(_) if self.with(id, |ask| ask.asked.elapsed() >= PATIENCE).unwrap_or(true) => {
                self.forget(id);
                json!({ "status": "no_answer", "note": "The owner has not answered for 15 minutes. Go on without the answer, or stop and say what is left." })
            }
            Err(_) => json!({ "status": "waiting", "question_id": id, "next": "Not answered yet. Call wait_for_owner with this question_id to keep waiting." }),
        };
        Ok(answer)
    }

    fn forget(&self, id: u64) {
        self.0.asks.lock().unwrap().1.retain(|a| a.id != id);
        self.asks_changed();
    }

    /// Returns when the question is settled: by an answer, or by the owner having done what it was about.
    async fn outcome(&self, id: u64) -> StoreResult<Option<Outcome>> {
        let mut asks = self.0.asks_changed.subscribe();
        let mut books = self.0.store.changes();
        loop {
            asks.borrow_and_update();
            books.borrow_and_update();
            let Some((outcome, until)) = self.with(id, |ask| (ask.outcome.clone(), ask.until)) else { return Ok(None) };
            if outcome.is_some() {
                return Ok(outcome);
            }
            if let Some(what) = self.happened(until).await? {
                return Ok(Some(Outcome::Done(what)));
            }
            tokio::select! {
                changed = asks.changed() => if changed.is_err() { return Ok(None) },
                changed = books.changed() => {
                    if changed.is_err() { return Ok(None) }
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                // The books speak up before a change can be read. When saving takes longer than that, nothing else would say so.
                _ = tokio::time::sleep(LOOK_AGAIN) => {}
            }
        }
    }

    async fn happened(&self, until: Option<Until>) -> StoreResult<Option<String>> {
        Ok(match until {
            None => None,
            Some(Until::ProposalDecided { proposal_id }) => {
                let status = self.0.store.proposal(proposal_id).await?.proposal.status.to_string();
                (!matches!(status.as_str(), "proposed" | "escalated")).then(|| format!("proposal {proposal_id} is now {status}"))
            }
            Some(Until::DocumentAttached { company_id, entry_id }) => {
                let page = self.0.store.entry_page(company_id, entry_id).await?;
                (page.entry.documents > 0).then(|| format!("entry {entry_id} now has a document"))
            }
        })
    }

    /// The questions still open, without those whose asker is gone.
    pub async fn open_asks(&self) -> StoreResult<Vec<Ask>> {
        let open: Vec<Ask> = self.0.asks.lock().unwrap().1.iter().filter(|a| a.outcome.is_none()).cloned().collect();
        let mut kept = Vec::new();
        for ask in open {
            if (ask.waiting > 0 || ask.waited.elapsed() < FORGOTTEN) && self.0.store.token_works(ask.token_id).await? {
                kept.push(ask);
            } else {
                self.forget(ask.id);
            }
        }
        Ok(kept)
    }

    /// The owner's answer, or `None` when they close the question.
    pub fn answer(&self, id: u64, answer: Option<String>) -> StoreResult<()> {
        let outcome = match answer.map(|a| a.trim().to_string()) {
            Some(text) if text.is_empty() => return invalid("the answer is empty"),
            Some(text) => Outcome::Answered(text),
            None => Outcome::Dismissed,
        };
        if self.with(id, |ask| ask.outcome = Some(outcome)).is_none() {
            return Err(StoreError::NotFound("this question; the assistant is no longer waiting for it".into()));
        }
        self.asks_changed();
        Ok(())
    }
}

fn name_of(actor: &Actor) -> String {
    if actor.job_id.as_deref().is_some_and(|id| id.starts_with("run-")) {
        // Only the job that fetches documents reaches the owner.
        return "Document fetching".into();
    }
    let label = actor.label.trim_end_matches(" in the app");
    if label.is_empty() { "An assistant".into() } else { label.into() }
}

/// The pages an assistant can open.
pub const PAGES: [&str; 14] = ["home", "review", "transactions", "platforms", "invoices", "customers", "products", "vendors", "documents", "missing_documents", "accounts", "journal", "reports", "assistants"];

/// The app's address for a page or one record on it.
pub fn path_of(page: &str, id: Option<i64>, view: Option<&str>) -> StoreResult<String> {
    let views: &[&str] = match page {
        "invoices" => &["owed"],
        "transactions" => &["review", "posted", "excluded", "reconcile"],
        "reports" => &["profit-and-loss", "balance-sheet", "trial-balance"],
        "assistants" => &["jobs", "providers", "connections", "rules"],
        _ => &[],
    };
    if let Some(view) = view {
        if !views.contains(&view) {
            return invalid(if views.is_empty() { format!("the page {page:?} has no views") } else { format!("view must be one of: {}", views.join(", ")) });
        }
    }
    let section = match page {
        "transactions" => "bank",
        "customers" => "invoices/customers",
        "products" => "invoices/products",
        "missing_documents" => return Ok("/documents/missing".into()),
        p if PAGES.contains(&p) => p,
        _ => return invalid(format!("page must be one of: {}", PAGES.join(", "))),
    };
    let mut path = format!("/{section}");
    if let Some(id) = id {
        if matches!(page, "home" | "platforms" | "products" | "reports" | "assistants") {
            return invalid(format!("the page {page:?} takes no id"));
        }
        path.push_str(&format!("/{id}"));
    } else if page == "transactions" && view.is_some() {
        return invalid("give the bank account's id to open a view of its transactions");
    }
    if page == "invoices" && id.is_some() && view.is_some() {
        return invalid("give either an invoice's id or a view of all invoices");
    }
    if let Some(view) = view {
        path.push_str(&format!("/{view}"));
    }
    Ok(path)
}

/// The same the other way round, so that what the owner has open is named as the tools name it.
fn describe(view: &View) -> Value {
    let mut parts: Vec<&str> = view.path.trim_matches('/').split('/').collect();
    // Customers and products have pages of their own under the invoices.
    if parts[0] == "invoices" && matches!(parts.get(1), Some(&"customers" | &"products")) {
        parts.remove(0);
    }
    let id = parts.get(1).and_then(|p| p.parse::<i64>().ok());
    let page = match parts[0] {
        "bank" => "transactions",
        "documents" if parts.get(1) == Some(&"missing") => "missing_documents",
        "" => "home",
        other => other,
    };
    let what = id.and(match page {
        "transactions" => Some("bank_account_id"),
        "journal" => Some("entry_id"),
        "documents" => Some("document_id"),
        "accounts" => Some("account_id"),
        "vendors" => Some("vendor_id"),
        "invoices" => Some("invoice_id"),
        "customers" => Some("customer_id"),
        "review" => Some("proposal_id"),
        _ => None,
    });
    let mut described = json!({ "page": page, "title": view.title });
    if let (Some(id), Some(what)) = (id, what) {
        described[what] = json!(id);
    }
    if let Some(shown) = parts.last().filter(|p| parts.len() > 1 && p.parse::<i64>().is_err() && page != "missing_documents") {
        described["view"] = json!(shown);
    }
    described
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_named_the_same_both_ways() {
        let round = |page: &str, id, view| describe(&View { path: path_of(page, id, view).unwrap(), title: "T".into() });
        assert_eq!(round("journal", Some(7), None), json!({ "page": "journal", "title": "T", "entry_id": 7 }));
        assert_eq!(round("transactions", Some(2), Some("posted")), json!({ "page": "transactions", "title": "T", "bank_account_id": 2, "view": "posted" }));
        assert_eq!(round("reports", None, Some("balance-sheet")), json!({ "page": "reports", "title": "T", "view": "balance-sheet" }));
        assert_eq!(round("missing_documents", None, None), json!({ "page": "missing_documents", "title": "T" }));
        assert_eq!(round("home", None, None)["page"], "home");
        assert_eq!(path_of("customers", Some(3), None).unwrap(), "/invoices/customers/3");
        assert_eq!(round("customers", Some(3), None), json!({ "page": "customers", "title": "T", "customer_id": 3 }));
        assert_eq!(round("products", None, None), json!({ "page": "products", "title": "T" }));
        assert_eq!(round("invoices", Some(4), None), json!({ "page": "invoices", "title": "T", "invoice_id": 4 }));
        assert_eq!(round("invoices", None, Some("owed")), json!({ "page": "invoices", "title": "T", "view": "owed" }));
        for page in PAGES {
            assert!(path_of(page, None, None).is_ok(), "{page}");
        }
        for (page, id, view) in [("settings", None, None), ("../x", None, None), ("home", Some(1), None), ("products", Some(1), None), ("invoices", Some(1), Some("owed")), ("journal", None, Some("x")), ("transactions", None, Some("posted"))] {
            assert!(path_of(page, id, view).is_err(), "{page} {id:?} {view:?}");
        }
    }
}
