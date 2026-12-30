//! Payment platforms in the books: the accounts the owner chose for each, booking their lines to them,
//! and booking the deposits they make at the bank.
//!
//! Every line of a platform moves its clearing account. Sales, fees, refunds and taxes are booked here from
//! the platform's lines; a payout is booked once, from the bank's line, and the platform's own payout line,
//! where it has one, is then linked to that entry. What stays in the clearing account is not paid out yet.
//! What a platform is and which accounts it needs is described in `skutrix_books_core::platforms`.

use std::collections::BTreeMap;

use skutrix_books_core::bankcsv::ParsedRow;
use skutrix_books_core::ledger::{AccountDraft, BatchDraft, EntryDraft, LineDraft, MAX_BATCH_ENTRIES};
use skutrix_books_core::platforms::{self, AccountNeed, Platform, PlatformRole};
use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{stripecsv, Actor, CoreError, Feed, LineKind, ProposalKind, ProposalStatus, Role};
use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::journal::post_entry;
use crate::proposals::{insert_proposal, mark_posted, set_review_outcome};
use crate::setup::{ensure_new_account, insert_account};
use crate::{not_found, now, Account, Connection, Store, StoreError, StoreResult, SYSTEM_TOKEN_ID};

/// An account the owner picked: one the books have, or a new one to make.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum AccountChoice {
    Existing { account_id: i64 },
    New { new_account: AccountDraft },
}

/// What the owner decides when adding a platform or changing it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PlatformSetup {
    /// What to call it; the platform's own name when left out. Only used when adding.
    #[serde(default)]
    pub name: String,
    /// Only used when adding: the clearing account holds the history, so it stays.
    pub clearing: Option<AccountChoice>,
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountChoice>,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    pub start_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OfferedAccount {
    /// `clearing`, or the role.
    pub role: String,
    pub label: &'static str,
    pub help: &'static str,
    /// The types of account that fit.
    pub types: Vec<&'static str>,
    /// What happens when none is chosen, for the ones that can be left out.
    pub optional: Option<&'static str>,
    /// The books' own account for this, or a new one to make. `None` where nothing fits and none is needed.
    pub suggested: Option<AccountChoice>,
    /// What a new account would be, for choosing that instead.
    pub new_account: AccountDraft,
}

#[derive(Debug, Clone, Serialize)]
pub struct OfferedOption {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub choices: Vec<(&'static str, &'static str)>,
}

/// A platform that can be added, with the accounts it would use in these books.
#[derive(Debug, Clone, Serialize)]
pub struct PlatformOffer {
    pub feed: Feed,
    pub name: &'static str,
    pub about: &'static str,
    pub accounts: Vec<OfferedAccount>,
    pub options: Vec<OfferedOption>,
    /// The first day the books can take activity from: when they begin, or the day after the locked periods.
    pub start_date: Option<String>,
    /// Sales already booked by hand into the suggested clearing account. A platform's line of the same amount and
    /// day is linked to its entry, but a monthly total is not recognized, and its sales would be booked twice.
    pub already_booked: Option<AlreadyBooked>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AlreadyBooked {
    pub entries: i64,
    pub cents: i64,
    pub through: String,
}

/// A platform in these books.
#[derive(Debug, Clone, Serialize)]
pub struct PlatformStatus {
    pub bank_account_id: i64,
    pub feed: String,
    pub name: String,
    pub clearing_account_id: i64,
    /// False for one that was imported before its accounts were chosen: its lines wait to be categorized.
    pub set_up: bool,
    pub accounts: BTreeMap<String, i64>,
    pub options: BTreeMap<String, String>,
    pub start_date: Option<String>,
    /// What the books say the platform still owes.
    pub clearing_cents: i64,
    /// Totals of its lines by kind: sales, refunds, fees and so on.
    pub totals: BTreeMap<String, i64>,
    pub first_line: Option<String>,
    pub last_line: Option<String>,
    /// Lines not in the books yet.
    pub open_lines: i64,
    pub last_payout: Option<Payout>,
    pub paid_out_cents: i64,
    pub connection: Option<Connection>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Payout {
    pub entry_id: i64,
    pub date: String,
    pub amount_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Platforms {
    pub platforms: Vec<PlatformStatus>,
    pub offers: Vec<PlatformOffer>,
}

/// Said on the part of an entry that is tax, by the account it belongs to.
fn tax_memo(role: PlatformRole) -> &'static str {
    match role {
        PlatformRole::Taxes => "Sales tax collected",
        _ => "Tax withheld, not a fee",
    }
}

pub(crate) async fn note_tax(conn: &mut SqliteConnection, line: i64, cents: i64, role: PlatformRole) -> StoreResult<()> {
    sqlx::query("INSERT INTO line_taxes (bank_transaction_id, amount_cents, role) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING")
        .bind(line)
        .bind(cents)
        .bind(role.as_str())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// An open line has no live proposal, no match, and was not left out by the owner. `t` is the line.
/// Leaves out a payout the bank may not have shown yet: a deposit is looked for within ten days.
pub(crate) const SETTLED_OR_LATE: &str = "(t.kind IS NOT 'payout' OR t.posted_date < date('now', '-10 days'))";

pub(crate) const OPEN: &str = "NOT EXISTS (SELECT 1 FROM proposals p WHERE p.bank_transaction_id = t.id AND p.status IN ('proposed','escalated','posted'))
           AND NOT EXISTS (SELECT 1 FROM bank_matches m WHERE m.bank_transaction_id = t.id)
           AND NOT EXISTS (SELECT 1 FROM bank_exclusions x WHERE x.bank_transaction_id = t.id)";

fn invalid<T>(message: impl Into<String>) -> StoreResult<T> {
    Err(CoreError::Invalid(message.into()).into())
}

pub(crate) fn parse_day(text: &str) -> StoreResult<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|e| CoreError::Invalid(format!("stored date: {e}")).into())
}

pub(crate) async fn locked_through(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<Option<String>> {
    Ok(sqlx::query_scalar("SELECT locked_through FROM companies WHERE id = ?1").bind(company_id).fetch_one(&mut *conn).await?)
}

/// Books one line of an imported account against `account_id`, on the owner's standing instruction. `part` is an amount
/// of the line that belongs to another account, which, and why.
async fn book(conn: &mut SqliteConnection, company_id: i64, line: (i64, &str, i64, &str), ledger_account: i64, account_id: i64, part: Option<(i64, i64, &str)>, why: &str) -> StoreResult<()> {
    let (txn_id, date, amount, description) = line;
    let mut draft = EntryDraft::for_bank_transaction(parse_day(date)?, description.to_string(), ledger_account, account_id, amount);
    if let Some((other, cents, memo)) = part {
        draft.lines[1].amount_cents += cents;
        draft.lines.push(LineDraft { account_id: other, amount_cents: -cents, memo: memo.into() });
        draft.lines.retain(|l| l.amount_cents != 0);
    }
    let payload = serde_json::to_value(&draft).expect("draft serializes");
    let proposal_id = insert_proposal(conn, company_id, ProposalKind::JournalEntry, &payload, why, Some(txn_id), None, SYSTEM_TOKEN_ID).await?;
    let entry_id = post_entry(conn, company_id, &draft, Some(proposal_id), Some(txn_id), SYSTEM_TOKEN_ID).await?;
    mark_posted(conn, proposal_id, SYSTEM_TOKEN_ID, "booked to the accounts chosen for the platform", Some(entry_id), None).await
}

/// Books the platforms' own lines to the accounts the owner chose. Returns how many entries were posted.
/// A line whose kind has no account, or that falls in a locked period, is left for someone to look at.
#[allow(clippy::type_complexity)]
async fn book_lines(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<i64> {
    // Tax inside a line is booked apart, unless a correction for it is in the books or in review already.
    let lines: Vec<(i64, String, i64, String, i64, String, String, i64, Option<i64>, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.id, t.posted_date, t.amount_cents, t.description, b.ledger_account_id, b.name, t.kind, b.id, w.amount_cents, w.role
         FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id JOIN platform_settings s ON s.bank_account_id = b.id
         LEFT JOIN line_taxes w ON w.bank_transaction_id = t.id
              AND NOT EXISTS (SELECT 1 FROM proposals c WHERE c.id = w.proposal_id AND c.status IN ('proposed','escalated','posted'))
         WHERE t.company_id = ?1 AND t.kind IS NOT NULL AND t.amount_cents <> 0 AND (s.start_date IS NULL OR t.posted_date >= s.start_date) AND {OPEN}
         ORDER BY t.posted_date, t.id"
    )))
    .bind(company_id)
    .fetch_all(&mut *conn)
    .await?;
    if lines.is_empty() {
        return Ok(0);
    }
    let chosen: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT pa.bank_account_id, pa.role, pa.account_id FROM platform_accounts pa JOIN accounts a ON a.id = pa.account_id WHERE a.company_id = ?1 AND a.is_active = 1",
    )
    .bind(company_id)
    .fetch_all(&mut *conn)
    .await?;
    let account_for = |bank: i64, role: PlatformRole| chosen.iter().find(|c| c.0 == bank && c.1 == role.as_str()).map(|c| c.2);
    let locked = locked_through(conn, company_id).await?;
    let of_invoices = crate::payments::linked_lines(conn, company_id).await?;
    let mut posted = 0;
    for (id, date, amount, description, ledger_account, name, kind, bank, tax, tax_role) in lines {
        if of_invoices.contains(&id) {
            continue;
        }
        let Some(role) = LineKind::parse(&kind).and_then(platforms::role_for) else { continue };
        // Refunds come off sales unless they have an account of their own.
        let account = account_for(bank, role).or_else(|| if role == PlatformRole::Refunds { account_for(bank, PlatformRole::Sales) } else { None });
        let Some(account) = account.filter(|a| *a != ledger_account) else { continue };
        if locked.as_deref().is_some_and(|lock| date.as_str() <= lock) {
            continue;
        }
        let part = match tax.zip(tax_role.as_deref().and_then(PlatformRole::parse)) {
            Some((tax, role)) => match account_for(bank, role).filter(|a| *a != ledger_account) {
                Some(other) => Some((other, tax, tax_memo(role))),
                None => continue,
            },
            None => None,
        };
        let why = match LineKind::parse(&kind) {
            Some(LineKind::WithheldTax) => format!("Tax {name} withheld from a sale to pay itself. It was never yours, so it comes off sales."),
            _ if tax_role.as_deref() == Some(PlatformRole::Taxes.as_str()) => {
                format!("A {kind} on {name}, booked to the account you chose for it. The sales tax in it is kept apart, because you owe it and did not earn it.")
            }
            _ => format!("A {kind} on {name}, booked to the account you chose for it."),
        };
        book(conn, company_id, (id, &date, amount, &description), ledger_account, account, part, &why).await?;
        posted += 1;
    }
    Ok(posted)
}

/// Books money a platform paid into the bank against its clearing account, when the bank's words name exactly one.
async fn book_deposits(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<i64> {
    let set_up: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT b.feed, b.name, b.ledger_account_id FROM bank_accounts b JOIN platform_settings s ON s.bank_account_id = b.id JOIN accounts a ON a.id = b.ledger_account_id
         WHERE b.company_id = ?1 AND a.is_active = 1",
    )
    .bind(company_id)
    .fetch_all(&mut *conn)
    .await?;
    if set_up.is_empty() {
        return Ok(0);
    }
    let lines: Vec<(i64, String, i64, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.id, t.posted_date, t.amount_cents, t.description, b.ledger_account_id FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id
         WHERE t.company_id = ?1 AND b.feed = 'bank' AND t.amount_cents > 0 AND {OPEN} ORDER BY t.posted_date, t.id"
    )))
    .bind(company_id)
    .fetch_all(&mut *conn)
    .await?;
    let locked = locked_through(conn, company_id).await?;
    let mut posted = 0;
    for (id, date, amount, description, ledger_account) in lines {
        let payers: Vec<_> = set_up.iter().filter(|p| Feed::parse(&p.0).and_then(platforms::platform).is_some_and(|d| d.is_deposit(&description))).collect();
        let [(_, name, clearing)] = payers.as_slice() else { continue };
        if *clearing == ledger_account || locked.as_deref().is_some_and(|lock| date.as_str() <= lock) {
            continue;
        }
        let why = format!("A payout from {name}. It lowers what {name} still owes; the sales behind it are booked on their own.");
        book(conn, company_id, (id, &date, amount, &description), ledger_account, *clearing, None, &why).await?;
        posted += 1;
    }
    Ok(posted)
}

/// Asks the owner to correct lines that were booked with tax in them. Tax the platform withheld comes off the fee and off
/// sales; tax the company collected comes off sales, or refunds, and is owed. One proposal for each platform and kind of tax, handed straight to the owner. Entries in locked periods, and ones somebody has
/// divided or booked elsewhere, are left as they are. A correction the owner turned down is not proposed again.
#[allow(clippy::type_complexity)]
async fn propose_tax_corrections(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<()> {
    let waiting: Vec<(i64, i64, String, i64, String, i64, String, i64, String)> = sqlx::query_as(
        "SELECT q.line, q.tax, q.description, q.bank, q.name, q.belongs, e.entry_date, l.account_id, q.role FROM (
            SELECT t.id AS line, t.amount_cents AS amount, w.amount_cents AS tax, w.role, t.description, b.id AS bank, b.name, b.ledger_account_id AS clearing, s.account_id AS belongs,
                   COALESCE((SELECT m.entry_id FROM bank_matches m WHERE m.bank_transaction_id = t.id),
                            (SELECT MAX(x.id) FROM journal_entries x WHERE x.bank_transaction_id = t.id AND x.posted = 1 AND x.reverses_entry_id IS NULL)) AS entry
              FROM line_taxes w JOIN bank_transactions t ON t.id = w.bank_transaction_id JOIN bank_accounts b ON b.id = t.bank_account_id
              JOIN platform_accounts s ON s.bank_account_id = b.id AND s.role = w.role JOIN accounts sa ON sa.id = s.account_id AND sa.is_active = 1
             WHERE t.company_id = ?1 AND w.proposal_id IS NULL) q
         JOIN journal_entries e ON e.id = q.entry AND e.posted = 1
         JOIN journal_lines l ON l.entry_id = e.id AND l.account_id <> q.clearing AND l.amount_cents = -q.amount
         JOIN accounts a ON a.id = l.account_id AND a.type = CASE q.role WHEN 'taxes' THEN 'income' ELSE 'expense' END AND a.is_active = 1
         WHERE NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
           AND (SELECT COUNT(*) FROM journal_lines o WHERE o.entry_id = e.id) = 2
           AND e.entry_date > COALESCE((SELECT locked_through FROM companies WHERE id = ?1), '')
         ORDER BY q.bank, q.role, e.entry_date, q.line",
    )
    .bind(company_id)
    .fetch_all(&mut *conn)
    .await?;
    let system = Actor { token_id: SYSTEM_TOKEN_ID, role: Role::System, label: "Skutrix Books".into(), job_id: None };
    for group in waiting.chunk_by(|a, b| (a.3, &a.8) == (b.3, &b.8)).flat_map(|group| group.chunks(MAX_BATCH_ENTRIES)) {
        let name = &group[0].4;
        let collected = group[0].8 == PlatformRole::Taxes.as_str();
        let mut entries = Vec::new();
        for (_, tax, description, _, _, belongs, date, booked, _) in group {
            let line = |account_id: i64, amount_cents: i64| LineDraft { account_id, amount_cents, memo: String::new() };
            let about = description.split_once(": ").map_or(description.as_str(), |(_, about)| about);
            let memo = if collected { format!("Sales tax collected through {name}: {about}") } else { format!("Tax withheld by {name}, not a fee: {about}") };
            entries.push(EntryDraft { entry_date: parse_day(date)?, memo, lines: vec![line(*belongs, -tax), line(*booked, *tax)] });
        }
        let total = skutrix_books_core::money::format_cents(group.iter().map(|g| g.1).sum::<i64>().abs());
        let (count, were) = if group.len() == 1 { ("1", "was") } else { (&*group.len().to_string(), "were") };
        let (why, question, source) = if collected {
            let sales = if group.len() == 1 { "sale or refund" } else { "sales and refunds" };
            (
                format!("You owe the sales tax you collected through {name} and did not earn it. {count} {sales} {were} booked as income with the tax in, ${total} in all after refunds. This moves the tax to the account you chose for it, so income and profit change by that much."),
                format!("Take the sales tax you collected through {name} out of your income?"),
                format!("Sales tax collected through {name}"),
            )
        } else {
            let fees = if group.len() == 1 { "fee" } else { "fees" };
            (
                format!("{name} withheld sales tax from these sales to pay it itself, and counts that in its fee. So {count} {fees} {were} booked with ${total} of tax in, and sales are too high by the same. This takes the tax off both; profit stays the same."),
                format!("Take the tax {name} withheld out of its fees and your sales?"),
                format!("{name}’s tax breakdown"),
            )
        };
        let batch = BatchDraft { source, entries };
        batch.validate()?;
        let payload = serde_json::to_value(&batch).expect("batch serializes");
        let proposal_id = insert_proposal(conn, company_id, ProposalKind::JournalBatch, &payload, &why, None, None, SYSTEM_TOKEN_ID).await?;
        set_review_outcome(conn, proposal_id, &system, ProposalStatus::Escalated, "Nothing is posted until you answer.").await?;
        sqlx::query("UPDATE proposals SET question = ?1 WHERE id = ?2").bind(question).bind(proposal_id).execute(&mut *conn).await?;
        for (line, ..) in group {
            sqlx::query("UPDATE line_taxes SET proposal_id = ?1 WHERE bank_transaction_id = ?2").bind(proposal_id).bind(line).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

/// Links and books every open line that needs no person: transfers and entries the books already have, the
/// platforms' lines and payouts, and what approved rules cover. Returns (linked, posted).
pub(crate) async fn settle_lines(conn: &mut SqliteConnection, company_id: i64) -> StoreResult<(i64, i64)> {
    let mut matched = crate::reconcile::auto_match_company(conn, company_id).await?;
    let on_platforms = book_lines(conn, company_id).await? + book_deposits(conn, company_id).await?;
    if on_platforms > 0 {
        // A payout just booked from the bank's line is the same money as the platform's own payout line.
        matched += crate::reconcile::auto_match_company(conn, company_id).await?;
    }
    let of_invoices = crate::payments::settle_deposits(conn, company_id).await?;
    let by_rule = crate::bank::apply_rules(conn, company_id).await?;
    propose_tax_corrections(conn, company_id).await?;
    Ok((matched, on_platforms + of_invoices + by_rule))
}

/// The books' account that suits a need best, by its name.
pub(crate) fn existing<'a>(accounts: &'a [Account], need: &AccountNeed, taken: &[i64]) -> Option<&'a Account> {
    accounts
        .iter()
        .filter(|a| a.is_active && !taken.contains(&a.id) && need.kinds.iter().any(|k| k.as_str() == a.kind))
        .filter_map(|a| need.fits(&a.name).map(|place| (place, a)))
        .min_by_key(|(place, a)| (*place, a.code.clone()))
        .map(|(_, a)| a)
}

pub(crate) fn new_account(need: &AccountNeed, codes: &mut Vec<String>) -> AccountDraft {
    let mut code = need.code_from;
    while codes.contains(&code.to_string()) {
        code += 10;
    }
    codes.push(code.to_string());
    AccountDraft { code: code.to_string(), name: need.new_name.into(), kind: need.kinds[0], subtype: None }
}

impl Store {
    /// Takes out of `rows` what the account already has under another division of fee and tax. A fee imported before
    /// the two were told apart has the tax in it: how much is noted, and the tax gets no line of its own. The other way
    /// round, a report that does not name the tax must not bring it in again as a fee. Sales tax the company collected is
    /// noted on the known line it is part of.
    pub(crate) async fn set_aside_known_taxes(&self, bank_account_id: i64, rows: &mut Vec<ParsedRow>) -> StoreResult<()> {
        let pair = |r: &ParsedRow| r.external_id.as_deref().and_then(stripecsv::counterpart);
        if !rows.iter().any(|r| pair(r).is_some() || r.collected_tax_cents.is_some()) {
            return Ok(());
        }
        let known: std::collections::HashMap<String, (i64, i64)> =
            sqlx::query_as::<_, (String, i64, i64)>("SELECT external_id, id, amount_cents FROM bank_transactions WHERE bank_account_id = ?1 AND external_id IS NOT NULL")
                .bind(bank_account_id)
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|(external, id, cents)| (external, (id, cents)))
                .collect();
        let fees: std::collections::HashMap<String, i64> =
            rows.iter().filter(|r| r.kind == Some(LineKind::Fee)).filter_map(|r| Some((r.external_id.clone()?, r.amount_cents))).collect();
        let mut taxes = Vec::new();
        for r in rows.iter() {
            if let (Some(tax), Some((line, cents))) = (r.collected_tax_cents.filter(|t| *t != 0), r.external_id.as_ref().and_then(|id| known.get(id))) {
                if *cents == r.amount_cents {
                    taxes.push((*line, tax, PlatformRole::Taxes));
                }
            }
        }
        rows.retain(|r| {
            let Some(other) = pair(r) else { return true };
            let Some((line, cents)) = known.get(&other) else { return true };
            if r.kind == Some(LineKind::WithheldTax) {
                let together = *cents == r.amount_cents + fees.get(&other).copied().unwrap_or(0);
                if together {
                    taxes.push((*line, r.amount_cents, PlatformRole::Sales));
                }
                !together
            } else {
                // The tax has its line. A fee that is new now is that tax once more.
                known.contains_key(r.external_id.as_deref().unwrap_or_default()) || *cents != r.amount_cents
            }
        });
        if taxes.is_empty() {
            return Ok(());
        }
        let _guard = self.write.lock().await;
        let mut tx = self.begin_write().await?;
        for (line, cents, role) in taxes {
            note_tax(&mut tx, line, cents, role).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn platform_options(&self, bank_account_id: i64) -> StoreResult<BTreeMap<String, String>> {
        let stored: Option<String> = sqlx::query_scalar("SELECT options FROM platform_settings WHERE bank_account_id = ?1").bind(bank_account_id).fetch_optional(&self.pool).await?;
        Ok(stored.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
    }

    /// Whether the owner chose an account for the sales tax collected through the platform, so that it is to be told apart.
    pub async fn splits_sales_tax(&self, bank_account_id: i64) -> StoreResult<bool> {
        Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM platform_accounts WHERE bank_account_id = ?1 AND role = ?2)")
            .bind(bank_account_id)
            .bind(PlatformRole::Taxes.as_str())
            .fetch_one(&self.pool)
            .await?)
    }

    /// The day a platform's activity is taken from, and its options, for whatever reads its lines.
    pub async fn platform_reading(&self, company_id: i64, bank_account_id: i64) -> StoreResult<(Option<NaiveDate>, BTreeMap<String, String>)> {
        self.feed_of(company_id, bank_account_id).await?;
        let start: Option<Option<String>> = sqlx::query_scalar("SELECT start_date FROM platform_settings WHERE bank_account_id = ?1").bind(bank_account_id).fetch_optional(&self.pool).await?;
        Ok((start.flatten().as_deref().map(parse_day).transpose()?, self.platform_options(bank_account_id).await?))
    }

    /// The platforms in these books, and the ones that can be added with the accounts they would use.
    pub async fn platforms(&self, company_id: i64) -> StoreResult<Platforms> {
        self.company(company_id).await?;
        let mut here = Vec::new();
        for bank in self.bank_accounts(company_id).await? {
            if bank.feed != Feed::Bank.as_str() {
                here.push(self.platform_status(company_id, &bank).await?);
            }
        }
        let accounts = self.accounts(company_id).await?;
        let mut offers = Vec::new();
        for platform in platforms::PLATFORMS {
            offers.push(self.platform_offer(company_id, platform, &accounts).await?);
        }
        Ok(Platforms { platforms: here, offers })
    }

    /// Lines somebody has to look at. A payout that is still on its way to the bank is not one of them.
    pub(crate) async fn platform_lines_to_decide(&self, company_id: i64, bank_account_id: Option<i64>) -> StoreResult<i64> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM bank_transactions t JOIN bank_accounts b ON b.id = t.bank_account_id
             WHERE t.company_id = ?1 AND b.feed <> 'bank' AND (?2 IS NULL OR b.id = ?2) AND {OPEN} AND {SETTLED_OR_LATE}"
        )))
        .bind(company_id)
        .bind(bank_account_id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn platform_status(&self, company_id: i64, bank: &crate::BankAccount) -> StoreResult<PlatformStatus> {
        let settings: Option<(Option<String>, String)> =
            sqlx::query_as("SELECT start_date, options FROM platform_settings WHERE bank_account_id = ?1").bind(bank.id).fetch_optional(&self.pool).await?;
        let accounts: Vec<(String, i64)> = sqlx::query_as("SELECT role, account_id FROM platform_accounts WHERE bank_account_id = ?1").bind(bank.id).fetch_all(&self.pool).await?;
        let mut totals: BTreeMap<String, i64> =
            sqlx::query_as::<_, (String, i64)>("SELECT COALESCE(kind, 'adjustment'), SUM(amount_cents) FROM bank_transactions WHERE bank_account_id = ?1 GROUP BY 1").bind(bank.id).fetch_all(&self.pool).await?.into_iter().collect();
        // Tax inside a line is shown as what it is.
        let inside: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT COALESCE(t.kind, 'adjustment'), w.role, SUM(w.amount_cents) FROM line_taxes w JOIN bank_transactions t ON t.id = w.bank_transaction_id WHERE t.bank_account_id = ?1 GROUP BY 1, 2",
        )
        .bind(bank.id)
        .fetch_all(&self.pool)
        .await?;
        for (kind, role, cents) in inside {
            let tax = if role == PlatformRole::Taxes.as_str() { LineKind::Tax } else { LineKind::WithheldTax };
            *totals.entry(kind).or_default() -= cents;
            *totals.entry(tax.as_str().into()).or_default() += cents;
        }
        let (first_line, last_line): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT MIN(posted_date), MAX(posted_date) FROM bank_transactions WHERE bank_account_id = ?1").bind(bank.id).fetch_one(&self.pool).await?;
        let open_lines = self.platform_lines_to_decide(company_id, Some(bank.id)).await?;
        let clearing_cents: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(l.amount_cents), 0) FROM journal_lines l JOIN journal_entries e ON e.id = l.entry_id WHERE l.account_id = ?1 AND e.posted = 1")
                .bind(bank.ledger_account_id)
                .fetch_one(&self.pool)
                .await?;
        // Money that left the clearing account for a bank account.
        let payouts: Vec<Payout> = sqlx::query_as(
            "SELECT e.id AS entry_id, e.entry_date AS date, -SUM(l.amount_cents) AS amount_cents FROM journal_entries e JOIN journal_lines l ON l.entry_id = e.id
             WHERE l.account_id = ?1 AND e.posted = 1 AND e.reverses_entry_id IS NULL AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
               AND EXISTS (SELECT 1 FROM journal_lines o JOIN bank_accounts b ON b.ledger_account_id = o.account_id WHERE o.entry_id = e.id AND b.feed = 'bank')
             GROUP BY e.id HAVING SUM(l.amount_cents) < 0 ORDER BY e.entry_date DESC, e.id DESC",
        )
        .bind(bank.ledger_account_id)
        .fetch_all(&self.pool)
        .await?;
        let set_up = settings.is_some();
        let (start_date, options) = settings.unwrap_or_default();
        Ok(PlatformStatus {
            bank_account_id: bank.id,
            feed: bank.feed.clone(),
            name: bank.name.clone(),
            clearing_account_id: bank.ledger_account_id,
            set_up,
            accounts: accounts.into_iter().collect(),
            options: serde_json::from_str(&options).unwrap_or_default(),
            start_date,
            clearing_cents,
            totals,
            first_line,
            last_line,
            open_lines,
            paid_out_cents: payouts.iter().map(|p| p.amount_cents).sum(),
            last_payout: payouts.into_iter().next(),
            connection: self.connection(company_id, bank.id).await?,
        })
    }

    async fn platform_offer(&self, company_id: i64, platform: &Platform, accounts: &[Account]) -> StoreResult<PlatformOffer> {
        let in_use: Vec<i64> = sqlx::query_scalar("SELECT ledger_account_id FROM bank_accounts WHERE company_id = ?1").bind(company_id).fetch_all(&self.pool).await?;
        let mut codes: Vec<String> = accounts.iter().map(|a| a.code.clone()).collect();
        let mut offer = |role: String, need: &AccountNeed, optional: Option<&'static str>, taken: &[i64]| {
            let fresh = new_account(need, &mut codes);
            let suggested = match existing(accounts, need, taken) {
                Some(account) => Some(AccountChoice::Existing { account_id: account.id }),
                None if optional.is_some() => None,
                None => Some(AccountChoice::New { new_account: fresh.clone() }),
            };
            OfferedAccount { role, label: need.label, help: need.help, types: need.kinds.iter().map(|k| k.as_str()).collect(), optional, suggested, new_account: fresh }
        };
        let mut offered = vec![offer("clearing".into(), &platform.clearing, None, &in_use)];
        offered.extend(platform.roles.iter().map(|r| offer(r.role.as_str().into(), &r.account, r.optional, &[])));

        // Sales someone already booked into the clearing account must not be booked a second time from the platform's lines.
        let clearing = match &offered[0].suggested {
            Some(AccountChoice::Existing { account_id }) => Some(*account_id),
            _ => None,
        };
        let already_booked: Option<AlreadyBooked> = sqlx::query_as(
            "SELECT COUNT(DISTINCT e.id) AS entries, SUM(l.amount_cents) AS cents, MAX(e.entry_date) AS through FROM journal_entries e JOIN journal_lines l ON l.entry_id = e.id
             WHERE l.account_id = ?1 AND l.amount_cents > 0 AND e.posted = 1
               AND e.reverses_entry_id IS NULL AND NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = e.id AND r.posted = 1)
               AND EXISTS (SELECT 1 FROM journal_lines o JOIN accounts a ON a.id = o.account_id WHERE o.entry_id = e.id AND a.type = 'income')
             HAVING COUNT(*) > 0",
        )
        .bind(clearing)
        .fetch_optional(&self.pool)
        .await?;
        let (locked, begins): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT (SELECT locked_through FROM companies WHERE id = ?1), (SELECT MIN(entry_date) FROM journal_entries WHERE company_id = ?1 AND posted = 1)")
                .bind(company_id)
                .fetch_one(&self.pool)
                .await?;
        let open_from = locked.as_deref().map(parse_day).transpose()?.and_then(|d| d.checked_add_days(Days::new(1))).map(|d| d.to_string());
        let start_date = open_from.max(begins);
        let options = platform.options.iter().map(|o| OfferedOption { key: o.key, label: o.label, help: o.help, choices: o.choices.to_vec() }).collect();
        Ok(PlatformOffer { feed: platform.feed, name: platform.name, about: platform.about, accounts: offered, options, start_date, already_booked })
    }

    /// Adds a platform with the accounts chosen for it, making new ones, all or nothing.
    pub async fn add_platform(&self, actor: &Actor, company_id: i64, feed: Feed, setup: &PlatformSetup) -> StoreResult<PlatformStatus> {
        ensure(actor, Action::Administer)?;
        self.company(company_id).await?;
        let Some(platform) = platforms::platform(feed) else { return invalid("a bank is added as a bank account, not as a payment platform") };
        let Some(clearing) = &setup.clearing else { return invalid("choose the clearing account, which holds what the platform owes you") };
        let name = if setup.name.trim().is_empty() { platform.name } else { setup.name.trim() };
        let id = {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            let taken: Option<i64> = sqlx::query_scalar("SELECT id FROM bank_accounts WHERE company_id = ?1 AND name = ?2").bind(company_id).bind(name).fetch_optional(&mut *tx).await?;
            if taken.is_some() {
                return Err(StoreError::Conflict(format!("there is already an account named {name}; give this one another name")));
            }
            let ledger = choose(&mut tx, company_id, clearing, &platform.clearing).await?;
            let used: Option<String> = sqlx::query_scalar("SELECT name FROM bank_accounts WHERE ledger_account_id = ?1").bind(ledger).fetch_optional(&mut *tx).await?;
            if let Some(used) = used {
                return Err(StoreError::Conflict(format!("that account already holds {used}; each platform needs a clearing account of its own")));
            }
            let id = sqlx::query("INSERT INTO bank_accounts (company_id, name, institution, ledger_account_id, feed) VALUES (?1, ?2, ?3, ?4, ?5)")
                .bind(company_id)
                .bind(name)
                .bind(platform.name)
                .bind(ledger)
                .bind(feed.as_str())
                .execute(&mut *tx)
                .await?
                .last_insert_rowid();
            write_setup(&mut tx, actor, company_id, id, ledger, platform, setup).await?;
            settle_lines(&mut tx, company_id).await?;
            tx.commit().await?;
            id
        };
        self.platform_of(company_id, id).await
    }

    /// Changes the accounts and choices of a platform. Entries already posted stay as they are;
    /// lines still waiting are booked with the new choices.
    pub async fn set_platform(&self, actor: &Actor, company_id: i64, bank_account_id: i64, setup: &PlatformSetup) -> StoreResult<PlatformStatus> {
        ensure(actor, Action::Administer)?;
        let feed = self.feed_of(company_id, bank_account_id).await?;
        let Some(platform) = platforms::platform(feed) else { return invalid("this is a bank account, not a payment platform") };
        let before = self.platform_of(company_id, bank_account_id).await?;
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            write_setup(&mut tx, actor, company_id, bank_account_id, before.clearing_account_id, platform, setup).await?;
            let earlier = match (&before.start_date, setup.start_date) {
                (Some(old), Some(new)) => new.to_string() < *old,
                (Some(_), None) => true,
                _ => false,
            };
            let taxes = PlatformRole::Taxes.as_str();
            if earlier || (setup.accounts.contains_key(taxes) && !before.accounts.contains_key(taxes)) {
                // The next sync has to go back further than the last one did, or learn the tax in lines it already read.
                sqlx::query("UPDATE connections SET cursor = NULL WHERE bank_account_id = ?1").bind(bank_account_id).execute(&mut *tx).await?;
            }
            settle_lines(&mut tx, company_id).await?;
            tx.commit().await?;
        }
        self.platform_of(company_id, bank_account_id).await
    }

    async fn platform_of(&self, company_id: i64, bank_account_id: i64) -> StoreResult<PlatformStatus> {
        match self.bank_accounts(company_id).await?.iter().find(|b| b.id == bank_account_id) {
            Some(bank) => self.platform_status(company_id, bank).await,
            None => not_found(format!("platform {bank_account_id}")),
        }
    }

    /// Takes a remainder out of the clearing account, such as what a currency conversion left behind. `amount_cents`
    /// is how much the platform's balance goes down by; negative raises it. Only the owner does this.
    pub async fn write_off_platform(&self, actor: &Actor, company_id: i64, bank_account_id: i64, date: NaiveDate, amount_cents: i64) -> StoreResult<PlatformStatus> {
        ensure(actor, Action::Administer)?;
        let platform = self.platform_of(company_id, bank_account_id).await?;
        let Some(account) = platform.accounts.get(PlatformRole::Differences.as_str()) else {
            return invalid("choose the account for differences in the platform's settings first");
        };
        if amount_cents == 0 {
            return invalid("the amount cannot be zero");
        }
        let line = |account_id: i64, amount_cents: i64| LineDraft { account_id, amount_cents, memo: String::new() };
        let draft = EntryDraft { entry_date: date, memo: format!("{}: difference written off", platform.name), lines: vec![line(*account, amount_cents), line(platform.clearing_account_id, -amount_cents)] };
        {
            let _guard = self.write.lock().await;
            let mut tx = self.begin_write().await?;
            post_entry(&mut tx, company_id, &draft, None, None, actor.token_id).await?;
            tx.commit().await?;
        }
        self.platform_of(company_id, bank_account_id).await
    }
}

/// The account of a choice, made now if it is new, checked to be of a type that fits.
async fn choose(conn: &mut SqliteConnection, company_id: i64, choice: &AccountChoice, need: &AccountNeed) -> StoreResult<i64> {
    let id = match choice {
        AccountChoice::Existing { account_id } => *account_id,
        AccountChoice::New { new_account } => {
            ensure_new_account(conn, company_id, new_account).await?;
            insert_account(conn, company_id, new_account).await?
        }
    };
    let found: Option<(String, String, bool)> =
        sqlx::query_as("SELECT code || ' ' || name, type, is_active FROM accounts WHERE id = ?1 AND company_id = ?2").bind(id).bind(company_id).fetch_optional(&mut *conn).await?;
    match found {
        None => not_found(format!("account {id}")),
        Some((label, _, false)) => invalid(format!("{label} is inactive")),
        Some((_, kind, true)) if need.kinds.iter().any(|k| k.as_str() == kind) => Ok(id),
        Some((label, kind, true)) => {
            invalid(format!("{label} is an account of type {kind}; \"{}\" needs {}", need.label, need.kinds.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(" or ")))
        }
    }
}

async fn write_setup(conn: &mut SqliteConnection, actor: &Actor, company_id: i64, bank_account_id: i64, clearing: i64, platform: &Platform, setup: &PlatformSetup) -> StoreResult<()> {
    if let Some(unknown) = setup.accounts.keys().find(|k| !platform.roles.iter().any(|r| r.role.as_str() == *k)) {
        return invalid(format!("{} has no account called {unknown:?}", platform.name));
    }
    let mut options = BTreeMap::new();
    for option in platform.options {
        let value = setup.options.get(option.key).map(String::as_str).unwrap_or(option.choices[0].0);
        if !option.choices.iter().any(|c| c.0 == value) {
            return invalid(format!("{value:?} is not one of the choices for {}", option.label));
        }
        options.insert(option.key, value);
    }
    sqlx::query(
        "INSERT INTO platform_settings (bank_account_id, start_date, options, set_by, set_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (bank_account_id) DO UPDATE SET start_date = excluded.start_date, options = excluded.options, set_by = excluded.set_by, set_at = excluded.set_at",
    )
    .bind(bank_account_id)
    .bind(setup.start_date.map(|d| d.to_string()))
    .bind(serde_json::to_string(&options).expect("options serialize"))
    .bind(actor.token_id)
    .bind(now())
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM platform_accounts WHERE bank_account_id = ?1").bind(bank_account_id).execute(&mut *conn).await?;
    for need in platform.roles {
        let Some(choice) = setup.accounts.get(need.role.as_str()) else {
            if need.optional.is_none() {
                return invalid(format!("choose the account for {}", need.account.label.to_lowercase()));
            }
            continue;
        };
        let account = choose(conn, company_id, choice, &need.account).await?;
        if account == clearing {
            return invalid(format!("{} cannot go to the clearing account itself", need.account.label.to_lowercase()));
        }
        sqlx::query("INSERT INTO platform_accounts (bank_account_id, role, account_id) VALUES (?1, ?2, ?3)").bind(bank_account_id).bind(need.role.as_str()).bind(account).execute(&mut *conn).await?;
    }
    Ok(())
}
