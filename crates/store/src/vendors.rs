//! Vendors: who the company buys from, what was spent with each, and where their documents come from.
//!
//! An entry belongs to a vendor through its payee, or, when nobody is named, through the bank's words. Both are
//! compared with the names the vendor goes by, so nothing about an entry has to change when a vendor is added,
//! and putting an expense under a vendor means setting its payee.

use std::collections::{BTreeMap, HashMap, HashSet};

use skutrix_books_core::fetchguide::{self, Guide};
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError, Role};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::entrypage::{payee_of, DOCUMENT_PAYEE, SET_PAYEE};
use crate::{not_found, now, MissingDocument, MissingFilter, Store, StoreError, StoreResult};

const MAX_NAMES: usize = 30;

/// What the owner or an assistant says about a vendor.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct VendorDraft {
    pub name: String,
    /// Other names it goes by, on invoices and in the bank's words.
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub website: String,
    #[serde(default)]
    pub instructions: String,
    pub account_id: Option<i64>,
}

#[derive(Debug, Clone, FromRow)]
struct VendorRow {
    id: i64,
    name: String,
    website: String,
    instructions: String,
    account_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct VendorConnection {
    pub vendor_id: i64,
    /// Which connector it uses.
    pub service: String,
    #[serde(skip)]
    pub secret_ref: String,
    pub credential_hint: String,
    pub credential_warning: Option<String>,
    pub auto_check: bool,
    pub connected_at: String,
    pub last_attempt_at: Option<String>,
    pub last_success_at: Option<String>,
    pub last_error: Option<String>,
    /// What the last check brought.
    #[serde(serialize_with = "as_json")]
    pub last_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Vendor {
    pub id: i64,
    pub name: String,
    pub names: Vec<String>,
    pub website: String,
    pub instructions: String,
    pub account_id: Option<i64>,
    /// Expenses under this vendor: all of them, and those of the last twelve months.
    pub entries: i64,
    pub spent_cents: i64,
    pub spent_year_cents: i64,
    pub last_date: Option<String>,
    /// Payments to it that are not posted yet and lack their document.
    pub missing: i64,
    pub connection: Option<VendorConnection>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VendorEntry {
    pub id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    pub accounts: String,
    pub amount_cents: i64,
    pub documents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct VendorPage {
    #[serde(flatten)]
    pub vendor: Vendor,
    pub history: Vec<VendorEntry>,
}

/// Someone the books pay who is not a vendor yet.
#[derive(Debug, Clone, Serialize)]
pub struct VendorSuggestion {
    pub name: String,
    pub names: Vec<String>,
    pub website: String,
    pub instructions: String,
    /// The account most of its expenses went to.
    pub account_id: Option<i64>,
    pub entries: i64,
    pub spent_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Vendors {
    pub vendors: Vec<Vendor>,
    pub suggestions: Vec<VendorSuggestion>,
}

/// An expense entry with everything that can say whom it was paid to.
#[derive(Debug, Clone, FromRow)]
struct Expense {
    id: i64,
    seq: i64,
    entry_date: String,
    memo: String,
    set_payee: Option<String>,
    document_payee: Option<String>,
    description: Option<String>,
    details: Option<String>,
    amount_cents: i64,
    accounts: String,
    account_id: i64,
    documents: i64,
}

impl Expense {
    fn payee(&self) -> String {
        payee_of(self.set_payee.as_deref(), &self.memo, self.document_payee.as_deref()).0
    }
    fn words(&self) -> String {
        [Some(self.memo.as_str()), self.description.as_deref(), self.details.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" ")
    }
}

fn as_json<S: serde::Serializer>(text: &Option<String>, out: S) -> Result<S::Ok, S::Error> {
    text.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()).serialize(out)
}

fn invalid<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(CoreError::Invalid(message.into()).into())
}

pub(crate) fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The words of a name in capitals, without punctuation.
pub(crate) fn words_of(text: &str) -> Vec<String> {
    text.to_uppercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// The words that tell a name apart: without the legal form at its end, so "Fastly, Inc." is "Fastly".
pub(crate) fn key_of(name: &str) -> Vec<String> {
    const FORMS: &[&str] = &["INC", "LLC", "LTD", "LIMITED", "CORP", "CORPORATION", "CO", "COMPANY", "PBC", "GMBH", "OPCO", "PLC", "LP", "LLP", "SA", "BV", "L", "C"];
    let mut words = words_of(name);
    while words.len() > 1 && words.last().is_some_and(|w| FORMS.contains(&w.as_str())) {
        words.pop();
    }
    words
}

/// Finds the vendor a name or a bank's words belong to.
struct Index {
    /// Each name's words and its vendor, the longest first, so the more specific name wins.
    names: Vec<(Vec<String>, i64)>,
}

impl Index {
    fn new<'a>(names: impl Iterator<Item = (&'a str, i64)>) -> Self {
        let mut names: Vec<(Vec<String>, i64)> = names.map(|(n, id)| (key_of(n), id)).filter(|(k, _)| !k.is_empty()).collect();
        names.sort_by_key(|(k, id)| (std::cmp::Reverse((k.len(), k.iter().map(String::len).sum::<usize>())), *id));
        Index { names }
    }

    /// `words` counts only when nobody is named.
    fn find(&self, payee: &str, words: &str) -> Option<i64> {
        let payee = key_of(payee);
        if !payee.is_empty() {
            return self.names.iter().find(|(name, _)| payee.starts_with(name)).map(|(_, id)| *id);
        }
        let words = words_of(words);
        // One or two letters turn up by chance.
        self.names.iter().filter(|(name, _)| name.iter().map(String::len).sum::<usize>() > 2).find(|(name, _)| words.windows(name.len()).any(|w| w == name.as_slice())).map(|(_, id)| *id)
    }
}

/// The page address as entered, with `https://` added when no scheme was given.
fn website(entered: &str) -> StoreResult<String> {
    let entered = entered.trim();
    if entered.is_empty() {
        return Ok(String::new());
    }
    let url = if entered.contains("://") { entered.to_string() } else { format!("https://{entered}") };
    let host = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(""));
    match host {
        Some(host) if host.contains('.') && !host.contains('@') && url.len() <= 500 && !url.contains(char::is_whitespace) => Ok(url),
        _ => invalid("the website should be a web address, such as https://example.com/billing"),
    }
}

/// The names to keep beside the main one: tidied, without repeats.
fn other_names(name: &str, names: &[String]) -> StoreResult<Vec<String>> {
    let mut kept: Vec<String> = Vec::new();
    for other in names.iter().map(|n| tidy(n)).filter(|n| !n.is_empty()) {
        if other.chars().count() > 120 {
            return invalid("a name is at most 120 characters");
        }
        if !other.eq_ignore_ascii_case(name) && !kept.iter().any(|k| k.eq_ignore_ascii_case(&other)) {
            kept.push(other);
        }
    }
    if kept.len() > MAX_NAMES {
        return invalid(format!("a vendor has at most {MAX_NAMES} other names"));
    }
    Ok(kept)
}

async fn check_draft(conn: &mut SqliteConnection, company_id: i64, id: Option<i64>, draft: &VendorDraft) -> StoreResult<(String, Vec<String>, String)> {
    let name = tidy(&draft.name);
    if name.is_empty() || name.chars().count() > 120 {
        return invalid("a vendor needs a name of at most 120 characters");
    }
    if draft.instructions.chars().count() > 1000 {
        return invalid("the instructions are at most 1000 characters");
    }
    let names = other_names(&name, &draft.names)?;
    for candidate in std::iter::once(&name).chain(&names) {
        let taken: Option<String> = sqlx::query_scalar(
            "SELECT v.name FROM vendors v WHERE v.company_id = ?1 AND v.id <> ?2 AND (v.name = ?3 OR EXISTS (SELECT 1 FROM vendor_names n WHERE n.vendor_id = v.id AND n.name = ?3))",
        )
        .bind(company_id)
        .bind(id.unwrap_or(0))
        .bind(candidate)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(taken) = taken {
            return Err(StoreError::Conflict(format!("{candidate} already belongs to the vendor {taken}")));
        }
    }
    if let Some(account) = draft.account_id {
        let found: Option<String> = sqlx::query_scalar("SELECT type FROM accounts WHERE id = ?1 AND company_id = ?2").bind(account).bind(company_id).fetch_optional(&mut *conn).await?;
        match found.as_deref() {
            None => return not_found(format!("account {account}")),
            Some("expense" | "asset") => {}
            Some(_) => return invalid("the usual account is an expense or asset account"),
        }
    }
    Ok((name, names, website(&draft.website)?))
}

async fn write_names(conn: &mut SqliteConnection, company_id: i64, vendor_id: i64, names: &[String]) -> StoreResult<()> {
    sqlx::query("DELETE FROM vendor_names WHERE vendor_id = ?1").bind(vendor_id).execute(&mut *conn).await?;
    for name in names {
        sqlx::query("INSERT INTO vendor_names (vendor_id, company_id, name) VALUES (?1, ?2, ?3)").bind(vendor_id).bind(company_id).bind(name).execute(&mut *conn).await?;
    }
    Ok(())
}

const CONNECTION: &str = "SELECT vendor_id, service, secret_ref, credential_hint, credential_warning, auto_check, connected_at, last_attempt_at, last_success_at, last_error, last_summary FROM vendor_connections";
const NOT_CONNECTED: &str = "this vendor is not connected; the owner connects it on the vendor's page";

impl Store {
    async fn vendor_rows(&self, company_id: i64) -> StoreResult<(Vec<VendorRow>, Vec<(i64, String)>)> {
        self.company(company_id).await?;
        let rows = sqlx::query_as("SELECT id, name, website, instructions, account_id FROM vendors WHERE company_id = ?1 ORDER BY name").bind(company_id).fetch_all(&self.pool).await?;
        let names = sqlx::query_as("SELECT vendor_id, name FROM vendor_names WHERE company_id = ?1 ORDER BY name").bind(company_id).fetch_all(&self.pool).await?;
        Ok((rows, names))
    }

    /// Posted expenses that still count, with what names their payee. A platform's own fees are not a vendor's.
    async fn expenses(&self, company_id: i64) -> StoreResult<Vec<Expense>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT x.*, t.description, (SELECT sd.details FROM bank_line_details sd WHERE sd.bank_transaction_id = t.id) AS details FROM (
                SELECT e.id, e.seq, e.entry_date, e.memo, {SET_PAYEE} AS set_payee, {DOCUMENT_PAYEE} AS document_payee,
                       SUM(l.amount_cents) AS amount_cents, group_concat(DISTINCT a.code || ' ' || a.name) AS accounts, MIN(a.id) AS account_id, {evidence} AS documents,
                       COALESCE(e.bank_transaction_id, (SELECT bm.bank_transaction_id FROM bank_matches bm WHERE bm.entry_id = e.id ORDER BY bm.bank_transaction_id LIMIT 1)) AS line_id
                FROM journal_entries e JOIN journal_lines l ON l.entry_id = e.id JOIN accounts a ON a.id = l.account_id
                WHERE e.company_id = ?1 AND e.posted = 1 AND a.type = 'expense' AND e.reverses_entry_id IS NULL
                  AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
                GROUP BY e.id) x
             LEFT JOIN bank_transactions t ON t.id = x.line_id
             WHERE t.id IS NULL OR (SELECT b.feed FROM bank_accounts b WHERE b.id = t.bank_account_id) = 'bank'
             ORDER BY x.entry_date DESC, x.seq DESC",
            evidence = crate::documents::ENTRY_EVIDENCE.replace("{e}", "e.id")
        )))
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Which vendor each payment that lacks a document is to, by its memo and the bank's words.
    pub(crate) async fn vendors_of_missing(&self, company_id: i64, payments: &[MissingDocument]) -> StoreResult<Vec<Option<i64>>> {
        let (rows, names) = self.vendor_rows(company_id).await?;
        let index = index_of(&rows, &names);
        Ok(payments.iter().map(|m| index.find(&payee_of(None, &m.memo, None).0, &format!("{} {}", m.memo, m.bank_description.as_deref().unwrap_or("")))).collect())
    }

    /// The vendor a payee's name belongs to, for showing it beside the name.
    pub(crate) async fn vendor_named(&self, company_id: i64, payee: &str, words: &str) -> StoreResult<Option<(i64, String)>> {
        let (rows, names) = self.vendor_rows(company_id).await?;
        let found = index_of(&rows, &names).find(payee, words);
        Ok(found.and_then(|id| rows.into_iter().find(|v| v.id == id)).map(|v| (v.id, v.name)))
    }

    async fn vendors_with_history(&self, company_id: i64) -> StoreResult<(Vec<(Vendor, Vec<VendorEntry>)>, Vec<Expense>)> {
        let (rows, names) = self.vendor_rows(company_id).await?;
        let index = index_of(&rows, &names);
        let connections: Vec<VendorConnection> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{CONNECTION} WHERE vendor_id IN (SELECT id FROM vendors WHERE company_id = ?1)"))).bind(company_id).fetch_all(&self.pool).await?;
        let open = self.missing_documents(company_id, &MissingFilter { limit: Some(2000), ..Default::default() }).await?.items;
        let missing = self.vendors_of_missing(company_id, &open).await?;
        let year_ago = (chrono::Utc::now().date_naive() - chrono::Duration::days(365)).to_string();
        let mut histories: BTreeMap<i64, Vec<VendorEntry>> = BTreeMap::new();
        let mut nobody = Vec::new();
        for e in self.expenses(company_id).await? {
            match index.find(&e.payee(), &e.words()) {
                Some(id) => histories.entry(id).or_default().push(VendorEntry {
                    id: e.id,
                    seq: e.seq,
                    entry_date: e.entry_date,
                    memo: e.memo,
                    accounts: e.accounts,
                    amount_cents: e.amount_cents,
                    documents: e.documents,
                }),
                None => nobody.push(e),
            }
        }
        let vendors = rows
            .into_iter()
            .map(|v| {
                let history = histories.remove(&v.id).unwrap_or_default();
                let vendor = Vendor {
                    names: names.iter().filter(|n| n.0 == v.id).map(|n| n.1.clone()).collect(),
                    entries: history.len() as i64,
                    spent_cents: history.iter().map(|e| e.amount_cents).sum(),
                    spent_year_cents: history.iter().filter(|e| e.entry_date > year_ago).map(|e| e.amount_cents).sum(),
                    last_date: history.first().map(|e| e.entry_date.clone()),
                    missing: missing.iter().filter(|m| **m == Some(v.id)).count() as i64,
                    connection: connections.iter().find(|c| c.vendor_id == v.id).cloned(),
                    id: v.id,
                    name: v.name,
                    website: v.website,
                    instructions: v.instructions,
                    account_id: v.account_id,
                };
                (vendor, history)
            })
            .collect();
        Ok((vendors, nobody))
    }

    /// Every vendor with what was spent, and the payees in the books that are not vendors yet.
    pub async fn vendors(&self, company_id: i64) -> StoreResult<Vendors> {
        let (vendors, nobody) = self.vendors_with_history(company_id).await?;
        let vendors: Vec<Vendor> = vendors.into_iter().map(|v| v.0).collect();
        let mut suggestions: Vec<(Vec<String>, VendorSuggestion, HashMap<i64, i64>)> = Vec::new();
        for e in nobody {
            let payee = match e.payee() {
                named if !named.is_empty() => Some(named),
                _ => e.description.as_deref().and_then(|d| skutrix_books_core::bankname::counterparty(d, e.details.as_deref())),
            };
            let guide: Option<&Guide> = fetchguide::guide_for(payee.as_deref().unwrap_or(&e.words())).filter(|g| !vendors.iter().any(|v| v.name.eq_ignore_ascii_case(g.vendor)));
            let (key, name) = match (guide, &payee) {
                (Some(guide), _) => (vec![guide.vendor.to_string()], guide.vendor.to_string()),
                (None, Some(payee)) => (key_of(payee), payee.clone()),
                (None, None) => continue,
            };
            if key.is_empty() {
                continue;
            }
            let place = suggestions.iter().position(|s| s.0 == key).unwrap_or_else(|| {
                suggestions.push((
                    key,
                    VendorSuggestion {
                        name,
                        names: guide.map(|g| g.words.iter().map(|w| w.to_string()).filter(|w| !w.eq_ignore_ascii_case(g.vendor)).collect()).unwrap_or_default(),
                        website: guide.map(|g| g.site.to_string()).unwrap_or_default(),
                        instructions: guide.map(|g| g.how.to_string()).unwrap_or_default(),
                        account_id: None,
                        entries: 0,
                        spent_cents: 0,
                    },
                    HashMap::new(),
                ));
                suggestions.len() - 1
            });
            let (key, found, accounts) = &mut suggestions[place];
            found.entries += 1;
            found.spent_cents += e.amount_cents;
            *accounts.entry(e.account_id).or_default() += 1;
            // Keep a name only when the vendor would not be recognized by it otherwise.
            if let Some(payee) = payee {
                let known = Index::new(std::iter::once(found.name.as_str()).chain(found.names.iter().map(String::as_str)).map(|n| (n, 1)));
                if known.find(&payee, "").is_none() && key_of(&payee) != *key {
                    found.names.push(payee);
                }
            }
        }
        let mut suggestions: Vec<VendorSuggestion> = suggestions
            .into_iter()
            .map(|(_, mut s, accounts)| {
                s.account_id = accounts.into_iter().max_by_key(|(id, n)| (*n, -*id)).map(|(id, _)| id);
                s
            })
            .collect();
        suggestions.sort_by_key(|s| (std::cmp::Reverse(s.entries), s.name.clone()));
        Ok(Vendors { vendors, suggestions })
    }

    pub async fn vendor_page(&self, company_id: i64, id: i64) -> StoreResult<VendorPage> {
        match self.vendors_with_history(company_id).await?.0.into_iter().find(|(v, _)| v.id == id) {
            Some((vendor, history)) => Ok(VendorPage { vendor, history }),
            None => not_found(format!("vendor {id}")),
        }
    }

    /// Adds a vendor. An assistant may name one and its usual account; the website it is fetched from is the owner's to give.
    pub async fn add_vendor(&self, actor: &Actor, company_id: i64, draft: &VendorDraft) -> StoreResult<VendorPage> {
        ensure(actor, Action::Propose)?;
        if actor.role != Role::Human && !(draft.website.trim().is_empty() && draft.instructions.trim().is_empty()) {
            return Err(CoreError::Forbidden("only the owner sets a vendor's website and instructions, because assistants open that page in the owner's browser".into()).into());
        }
        self.company(company_id).await?;
        let id = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let (name, names, site) = check_draft(&mut tx, company_id, None, draft).await?;
            // What the owner told the fetch job about this vendor before it had a page of its own.
            let note: Option<String> = sqlx::query_scalar("SELECT note FROM fetch_notes WHERE company_id = ?1 AND vendor = ?2 COLLATE NOCASE").bind(company_id).bind(&name).fetch_optional(&mut *tx).await?;
            let instructions = match (draft.instructions.trim(), note) {
                (given, Some(note)) if !given.contains(&note) => format!("{note}\n{given}").trim().to_string(),
                (given, _) => given.to_string(),
            };
            let id = sqlx::query("INSERT INTO vendors (company_id, name, website, instructions, account_id, created_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")
                .bind(company_id)
                .bind(&name)
                .bind(site)
                .bind(instructions)
                .bind(draft.account_id)
                .bind(actor.token_id)
                .bind(now())
                .execute(&mut *tx)
                .await?
                .last_insert_rowid();
            write_names(&mut tx, company_id, id, &names).await?;
            tx.commit().await?;
            id
        };
        self.vendor_page(company_id, id).await
    }

    /// Changes a vendor. A name it no longer goes by stays among its other names, so its expenses stay with it.
    pub async fn update_vendor(&self, actor: &Actor, company_id: i64, id: i64, draft: &VendorDraft) -> StoreResult<VendorPage> {
        ensure(actor, Action::Administer)?;
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let before: Option<String> = sqlx::query_scalar("SELECT name FROM vendors WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(&mut *tx).await?;
            let Some(before) = before else { return not_found(format!("vendor {id}")) };
            let (name, mut names, site) = check_draft(&mut tx, company_id, Some(id), draft).await?;
            if !before.eq_ignore_ascii_case(&name) && !names.iter().any(|n| n.eq_ignore_ascii_case(&before)) {
                names.push(before);
            }
            sqlx::query("UPDATE vendors SET name = ?1, website = ?2, instructions = ?3, account_id = ?4 WHERE id = ?5")
                .bind(&name)
                .bind(site)
                .bind(draft.instructions.trim())
                .bind(draft.account_id)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            write_names(&mut tx, company_id, id, &names).await?;
            tx.commit().await?;
        }
        self.vendor_page(company_id, id).await
    }

    /// Removes a vendor from the list. Its entries and documents are not touched.
    pub async fn remove_vendor(&self, actor: &Actor, company_id: i64, id: i64) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        if self.vendor_connection(company_id, id).await?.is_some() {
            return Err(StoreError::Conflict("disconnect the vendor first, so that its credentials are removed too".into()));
        }
        let _guard = self.write.lock().await;
        sqlx::query("DELETE FROM vendors WHERE id = ?1").bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Puts an entry under a vendor by naming the vendor as its payee.
    pub async fn set_entry_vendor(&self, actor: &Actor, company_id: i64, entry_id: i64, vendor_id: i64) -> StoreResult<crate::EntryPage> {
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM vendors WHERE id = ?1 AND company_id = ?2").bind(vendor_id).bind(company_id).fetch_optional(&self.pool).await?;
        match name {
            Some(name) => self.set_entry_payee(actor, company_id, entry_id, &name).await,
            None => not_found(format!("vendor {vendor_id}")),
        }
    }

    /// The connection of a vendor of this company; an error when there is no such vendor.
    pub async fn vendor_connection(&self, company_id: i64, vendor_id: i64) -> StoreResult<Option<VendorConnection>> {
        self.vendor_name(company_id, vendor_id).await?;
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("{CONNECTION} WHERE vendor_id = ?1"))).bind(vendor_id).fetch_optional(&self.pool).await?)
    }

    pub async fn vendor_name(&self, company_id: i64, vendor_id: i64) -> StoreResult<String> {
        match sqlx::query_scalar("SELECT name FROM vendors WHERE id = ?1 AND company_id = ?2").bind(vendor_id).bind(company_id).fetch_optional(&self.pool).await? {
            Some(name) => Ok(name),
            None => not_found(format!("vendor {vendor_id}")),
        }
    }

    /// Records that credentials were saved for a vendor. Replacing them keeps their place in the secret store.
    pub async fn save_vendor_connection(&self, actor: &Actor, company_id: i64, vendor_id: i64, service: &str, hint: &str, warning: Option<&str>) -> StoreResult<VendorConnection> {
        ensure(actor, Action::Administer)?;
        self.vendor_name(company_id, vendor_id).await?;
        let _guard = self.write.lock().await;
        let fresh: [u8; 16] = rand::rng().random();
        sqlx::query(
            "INSERT INTO vendor_connections (vendor_id, service, secret_ref, credential_hint, credential_warning, connected_by, connected_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (vendor_id) DO UPDATE SET service = excluded.service, credential_hint = excluded.credential_hint, credential_warning = excluded.credential_warning,
                 connected_by = excluded.connected_by, connected_at = excluded.connected_at, last_error = NULL",
        )
        .bind(vendor_id)
        .bind(service)
        .bind(format!("vendor-{service}-{}", hex::encode(fresh)))
        .bind(hint)
        .bind(warning)
        .bind(actor.token_id)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(self.vendor_connection(company_id, vendor_id).await?.expect("the connection was just saved"))
    }

    pub async fn remove_vendor_connection(&self, actor: &Actor, company_id: i64, vendor_id: i64) -> StoreResult<VendorConnection> {
        ensure(actor, Action::Administer)?;
        let Some(connection) = self.vendor_connection(company_id, vendor_id).await? else { return Err(StoreError::Conflict(NOT_CONNECTED.into())) };
        let _guard = self.write.lock().await;
        sqlx::query("DELETE FROM vendor_connections WHERE vendor_id = ?1").bind(vendor_id).execute(&self.pool).await?;
        Ok(connection)
    }

    pub async fn set_vendor_auto_check(&self, actor: &Actor, company_id: i64, vendor_id: i64, on: bool) -> StoreResult<()> {
        ensure(actor, Action::Administer)?;
        if self.vendor_connection(company_id, vendor_id).await?.is_none() {
            return Err(StoreError::Conflict(NOT_CONNECTED.into()));
        }
        let _guard = self.write.lock().await;
        sqlx::query("UPDATE vendor_connections SET auto_check = ?1 WHERE vendor_id = ?2").bind(on).bind(vendor_id).execute(&self.pool).await?;
        Ok(())
    }

    /// Records how a check of a connected vendor ended: what it brought, as JSON, or why it failed.
    pub async fn record_vendor_check(&self, vendor_id: i64, outcome: Result<&str, &str>) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        let (sql, text) = match outcome {
            Ok(summary) => ("UPDATE vendor_connections SET last_attempt_at = ?1, last_success_at = ?1, last_error = NULL, last_summary = ?2 WHERE vendor_id = ?3", summary),
            Err(error) => ("UPDATE vendor_connections SET last_attempt_at = ?1, last_error = ?2 WHERE vendor_id = ?3", error),
        };
        sqlx::query(sql).bind(now()).bind(text).bind(vendor_id).execute(&self.pool).await?;
        Ok(())
    }

    /// Vendors checked on their own that were last tried before `cutoff`, with the company of each.
    pub async fn vendor_connections_due(&self, cutoff: &str) -> StoreResult<Vec<(i64, i64)>> {
        Ok(sqlx::query_as(
            "SELECT v.company_id, v.id FROM vendor_connections c JOIN vendors v ON v.id = c.vendor_id
             WHERE c.auto_check = 1 AND (c.last_attempt_at IS NULL OR c.last_attempt_at < ?1) ORDER BY v.id",
        )
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The vendor's own ids of the documents already taken from it.
    pub async fn vendor_documents_taken(&self, vendor_id: i64) -> StoreResult<HashSet<String>> {
        Ok(sqlx::query_scalar("SELECT remote_id FROM vendor_documents WHERE vendor_id = ?1").bind(vendor_id).fetch_all(&self.pool).await?.into_iter().collect())
    }

    pub async fn record_vendor_document(&self, vendor_id: i64, remote_id: &str, document_id: Option<i64>) -> StoreResult<()> {
        let _guard = self.write.lock().await;
        sqlx::query("INSERT INTO vendor_documents (vendor_id, remote_id, document_id, taken_at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING")
            .bind(vendor_id)
            .bind(remote_id)
            .bind(document_id)
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The date of the first entry in the books, for deciding how far back to look for documents.
    pub async fn books_begin(&self, company_id: i64) -> StoreResult<Option<chrono::NaiveDate>> {
        let first: Option<String> = sqlx::query_scalar("SELECT MIN(entry_date) FROM journal_entries WHERE company_id = ?1 AND posted = 1").bind(company_id).fetch_one(&self.pool).await?;
        Ok(first.and_then(|d| d.parse().ok()))
    }
}

fn index_of(rows: &[VendorRow], names: &[(i64, String)]) -> Index {
    Index::new(rows.iter().map(|v| (v.name.as_str(), v.id)).chain(names.iter().map(|(id, n)| (n.as_str(), *id))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vendor_is_found_by_any_of_its_names_and_the_closest_one_wins() {
        let index = Index::new([("Google", 1), ("Google Voice", 2), ("Fastly", 3), ("msft", 4), ("Microsoft", 4), ("fal", 5)].into_iter());
        assert_eq!(index.find("Google LLC", ""), Some(1));
        assert_eq!(index.find("Google Voice Inc", ""), Some(2));
        assert_eq!(index.find("Fastly, Inc.", ""), Some(3));
        assert_eq!(index.find("", "Debit Card Purchase MSFT *AZURE"), Some(4));
        assert_eq!(index.find("", "MICROSOFT#G*****0003 ONE MICROSOFT WAY"), Some(4));
        assert_eq!(index.find("", "BUFFALO WINGS"), None, "letters inside a word are not the name");
        assert_eq!(index.find("Buffalo Wings", "FASTLY"), None, "who was named counts before the bank's words");
    }

    #[test]
    fn a_website_is_an_address_that_can_be_opened() {
        assert_eq!(website("example.com/billing").unwrap(), "https://example.com/billing");
        assert_eq!(website(" ").unwrap(), "");
        for bad in ["javascript:alert(1)", "file:///C:/x", "https://user@example.com", "somewhere", "https://a b.com"] {
            assert!(website(bad).is_err(), "{bad}");
        }
    }
}
