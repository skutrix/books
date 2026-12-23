//! Everything the books hold for a span of dates, gathered for an export.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use skutrix_books_core::reports::{BalanceSheet, ProfitAndLoss};
use skutrix_books_core::CoreError;
use chrono::{Days, NaiveDate};
use serde::Serialize;
use sqlx::FromRow;

use crate::{Account, BankAccount, BankTransaction, ChainReport, Company, Document, JournalLine, MissingFilter, MissingReport, Store, StoreError, StoreResult, TrialBalanceRow, Vendor};

#[derive(Debug, Clone, FromRow)]
pub struct ExportEntry {
    pub id: i64,
    pub seq: i64,
    pub entry_date: String,
    pub memo: String,
    #[sqlx(default)]
    pub payee: String,
    pub set_payee: Option<String>,
    pub document_payee: Option<String>,
    pub bank_text: Option<String>,
    /// The numbers of the entries it reverses, is reversed by, corrects, and is corrected by.
    pub reverses: Option<i64>,
    pub reversed_by: Option<i64>,
    pub corrects: Option<i64>,
    pub corrected_by: Option<i64>,
    pub posted_at: String,
    pub posted_by_label: String,
    /// Why no document is needed, when the owner has said so.
    pub waiver: Option<String>,
    #[sqlx(skip)]
    pub lines: Vec<JournalLine>,
    /// The documents that support it.
    #[sqlx(skip)]
    pub documents: Vec<i64>,
    /// Why it was booked, and who decided so. An entry the owner made without a proposal has none.
    #[sqlx(skip)]
    pub decision: Option<Decision>,
}

#[derive(Debug, Clone, FromRow)]
pub struct Decision {
    pub entry_id: i64,
    pub reason: String,
    pub question: Option<String>,
    pub note: Option<String>,
    pub proposed_by: String,
    pub proposed_at: String,
    pub approved_by: String,
    pub approved_at: Option<String>,
}

/// What an export says of a bank line beside the line itself.
#[derive(Debug, Clone, Default)]
pub struct LineExtra {
    /// What a line of a payment platform is: a sale, a fee and so on.
    pub kind: Option<String>,
    /// The documents attached to it or to its entry.
    pub documents: Vec<i64>,
}

/// A document's attachment to an entry or a bank line.
#[derive(Debug, Clone, FromRow)]
pub struct Attachment {
    pub document_id: i64,
    pub entry_id: Option<i64>,
    pub bank_transaction_id: Option<i64>,
    pub note: String,
    pub attached_by: String,
    pub attached_at: String,
}

/// A bank statement's balance held against the books.
#[derive(Debug, Clone, FromRow)]
pub struct StatementRow {
    pub bank_account: String,
    pub period_start: Option<String>,
    pub statement_date: String,
    pub statement_cents: i64,
    pub books_cents: Option<i64>,
    /// `reconciled`, or where an unfinished one stands.
    pub status: String,
    pub difference_cents: Option<i64>,
    pub note: String,
    pub recorded_by: String,
    pub recorded_at: String,
    pub document_id: Option<i64>,
}

#[derive(Debug, Clone, FromRow)]
pub struct RuleRow {
    pub pattern: String,
    pub account_id: i64,
    pub memo: String,
    pub is_active: bool,
    pub created_at: String,
    /// How many entries it has booked.
    pub booked: i64,
}

/// A bank account or payment platform, with how it is set up.
#[derive(Debug, Clone)]
pub struct BankRow {
    pub account: BankAccount,
    pub lines: i64,
    pub first_line: Option<String>,
    pub last_line: Option<String>,
    pub last_synced: Option<String>,
    /// For a platform: each use, such as sales or fees, with the account chosen for it.
    pub roles: Vec<(String, i64)>,
    pub options: Vec<(String, String)>,
    pub start_date: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExportDocument {
    pub document: Document,
    /// The entries it supports, by number, including ones outside the span.
    pub entries: Vec<i64>,
}

#[derive(Debug, Clone)]
pub struct BooksExport {
    pub company: Company,
    /// Everything the books hold rather than a span: documents that support nothing are in it as well.
    pub everything: bool,
    /// The span asked for, or where it was left open, the first and last date with an entry.
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub accounts: Vec<Account>,
    /// Balances at the end of the day before `from`, and at the end of `to`.
    pub opening: Vec<TrialBalanceRow>,
    pub closing: Vec<TrialBalanceRow>,
    /// Oldest first.
    pub entries: Vec<ExportEntry>,
    /// Bank lines in the span, oldest first, with the name of their account.
    pub bank_lines: Vec<(String, BankTransaction)>,
    pub line_extras: HashMap<i64, LineExtra>,
    pub attachments: Vec<Attachment>,
    pub statements: Vec<StatementRow>,
    pub banks: Vec<BankRow>,
    pub vendors: Vec<Vendor>,
    pub rules: Vec<RuleRow>,
    /// The number of each entry a bank line is in the books as, by entry id.
    pub entry_numbers: HashMap<i64, i64>,
    pub documents: Vec<ExportDocument>,
    pub missing: MissingReport,
    pub profit_and_loss: ProfitAndLoss,
    pub balance_sheet: BalanceSheet,
    pub chain: ChainReport,
}

/// What an export would hold, for showing before it is made.
#[derive(Debug, Clone, Serialize)]
pub struct ExportSummary {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub entries: usize,
    pub documents: usize,
    pub document_bytes: i64,
    /// Entries that call for a document and have none.
    pub missing_documents: i64,
    /// Bank lines in the span that are not in the books.
    pub unposted_lines: usize,
}

impl BooksExport {
    pub fn unposted_lines(&self) -> usize {
        self.bank_lines.iter().filter(|(_, l)| matches!(l.status.as_str(), "uncategorized" | "pending")).count()
    }

    pub fn summary(&self) -> ExportSummary {
        ExportSummary {
            from: self.from,
            to: self.to,
            entries: self.entries.len(),
            documents: self.documents.len(),
            document_bytes: self.documents.iter().map(|d| d.document.size_bytes).sum(),
            missing_documents: self.missing.count,
            unposted_lines: self.unposted_lines(),
        }
    }
}

/// A document's file as it stands on disk, for a backup.
#[derive(Debug, Clone)]
pub struct KeptFile {
    pub document_id: i64,
    pub sha256: String,
    /// Within the `documents` folder.
    pub stored_path: String,
    pub path: Option<PathBuf>,
}

/// Every document of a company with each entry it supports, directly or through a bank line.
const SUPPORTS: &str = "SELECT DISTINCT l.document_id, e.id, e.seq FROM document_links l
    JOIN documents d ON d.id = l.document_id AND d.company_id = ?1
    JOIN journal_entries e ON e.posted = 1 AND (e.id = l.entry_id OR (l.bank_transaction_id IS NOT NULL AND
         (e.bank_transaction_id = l.bank_transaction_id OR e.id IN (SELECT m.entry_id FROM bank_matches m WHERE m.bank_transaction_id = l.bank_transaction_id))))
    WHERE l.removed_at IS NULL ORDER BY l.document_id, e.seq";

impl Store {
    /// The books from one day to another, either of which may be left open, or with `everything` all they hold,
    /// whatever its date and whether or not it supports an entry.
    pub async fn export_books(&self, company_id: i64, from: Option<NaiveDate>, to: Option<NaiveDate>, everything: bool) -> StoreResult<BooksExport> {
        let (from, to) = if everything { (None, None) } else { (from, to) };
        let company = self.company(company_id).await?;
        let bounds: (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT MIN(day), MAX(day) FROM (SELECT entry_date AS day FROM journal_entries WHERE company_id = ?1 AND posted = 1
             UNION ALL SELECT posted_date FROM bank_transactions WHERE ?2 AND company_id = ?1)",
        )
        .bind(company_id)
        .bind(everything)
        .fetch_one(&self.pool)
        .await?;
        let today = chrono::Local::now().date_naive();
        let day = |text: Option<String>| text.and_then(|t| NaiveDate::parse_from_str(&t, "%Y-%m-%d").ok());
        let (first, last) = (day(bounds.0), day(bounds.1));
        let to_date = to.unwrap_or_else(|| last.unwrap_or(today).max(from.unwrap_or(NaiveDate::MIN)));
        let from_date = from.unwrap_or_else(|| first.unwrap_or(to_date).min(to_date));
        if from_date > to_date {
            return Err(CoreError::Invalid("the period's start date is after its end date".into()).into());
        }
        let (start, end) = (from_date.to_string(), to_date.to_string());
        let within = |date: &str| date >= start.as_str() && date <= end.as_str();

        let mut entries: Vec<ExportEntry> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT e.id, e.seq, e.entry_date, e.memo, {set_payee} AS set_payee, {document_payee} AS document_payee,
                    (SELECT group_concat(t.description || char(31) || COALESCE((SELECT sd.details FROM bank_line_details sd WHERE sd.bank_transaction_id = t.id), ''), char(30))
                       FROM bank_transactions t
                      WHERE t.id = e.bank_transaction_id OR t.id IN (SELECT m.bank_transaction_id FROM bank_matches m WHERE m.entry_id = e.id)) AS bank_text,
                    (SELECT x.seq FROM journal_entries x WHERE x.id = e.reverses_entry_id) AS reverses,
                    (SELECT x.seq FROM journal_entries x WHERE x.reverses_entry_id = e.id AND x.posted = 1) AS reversed_by,
                    (SELECT x.seq FROM journal_entries x WHERE x.id = e.corrects_entry_id) AS corrects,
                    (SELECT x.seq FROM journal_entries x WHERE x.corrects_entry_id = e.id AND x.posted = 1) AS corrected_by,
                    e.posted_at, COALESCE((SELECT t.label FROM api_tokens t WHERE t.id = e.posted_by), '') AS posted_by_label,
                    (SELECT w.note FROM document_waivers w WHERE w.entry_id = e.id AND w.removed_at IS NULL) AS waiver
             FROM journal_entries e WHERE e.company_id = ?1 AND e.posted = 1 AND e.entry_date BETWEEN ?2 AND ?3 ORDER BY e.entry_date, e.seq",
            set_payee = crate::entrypage::SET_PAYEE,
            document_payee = crate::entrypage::DOCUMENT_PAYEE,
        )))
        .bind(company_id)
        .bind(&start)
        .bind(&end)
        .fetch_all(&self.pool)
        .await?;
        let mut lines: HashMap<i64, Vec<JournalLine>> = HashMap::new();
        let rows: Vec<JournalLine> = sqlx::query_as(
            "SELECT l.entry_id, l.line_no, l.account_id, a.code AS account_code, a.name AS account_name, l.amount_cents, l.memo
             FROM journal_lines l JOIN accounts a ON a.id = l.account_id JOIN journal_entries e ON e.id = l.entry_id
             WHERE e.company_id = ?1 AND e.posted = 1 AND e.entry_date BETWEEN ?2 AND ?3 ORDER BY l.entry_id, l.line_no",
        )
        .bind(company_id)
        .bind(&start)
        .bind(&end)
        .fetch_all(&self.pool)
        .await?;
        for line in rows {
            lines.entry(line.entry_id).or_default().push(line);
        }

        let supports: Vec<(i64, i64, i64)> = sqlx::query_as(SUPPORTS).bind(company_id).fetch_all(&self.pool).await?;
        let mut of_entry: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut of_document: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for (document, entry, seq) in supports {
            of_entry.entry(entry).or_default().push(document);
            of_document.entry(document).or_default().push(seq);
        }
        let mut decisions: HashMap<i64, Decision> = sqlx::query_as::<_, Decision>(
            "SELECT e.id AS entry_id, p.rationale AS reason, p.question, p.review_note AS note, a.label AS proposed_by, p.proposed_at,
                    COALESCE(b.label, '') AS approved_by, p.reviewed_at AS approved_at
             FROM journal_entries e JOIN proposals p ON p.id = e.proposal_id JOIN api_tokens a ON a.id = p.proposed_by LEFT JOIN api_tokens b ON b.id = p.reviewed_by
             WHERE e.company_id = ?1 AND e.posted = 1 AND e.entry_date BETWEEN ?2 AND ?3",
        )
        .bind(company_id)
        .bind(&start)
        .bind(&end)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|d| (d.entry_id, d))
        .collect();
        for entry in &mut entries {
            entry.decision = decisions.remove(&entry.id);
            entry.lines = lines.remove(&entry.id).unwrap_or_default();
            entry.documents = of_entry.get(&entry.id).cloned().unwrap_or_default();
            entry.payee = crate::register::payee_with_bank(entry.set_payee.as_deref(), &entry.memo, entry.document_payee.as_deref(), &crate::register::bank_parts(entry.bank_text.as_deref()));
        }

        let accounts = self.bank_accounts(company_id).await?;
        let names: HashMap<i64, String> = accounts.iter().map(|b| (b.id, b.name.clone())).collect();
        let mut bank_lines: Vec<(String, BankTransaction)> = self
            .bank_transactions_of(company_id, None, None, -1)
            .await?
            .into_iter()
            .filter(|t| within(&t.posted_date))
            .map(|t| (names.get(&t.bank_account_id).cloned().unwrap_or_default(), t))
            .collect();
        bank_lines.sort_by(|(a, x), (b, y)| (a, &x.posted_date, x.id).cmp(&(b, &y.posted_date, y.id)));
        let entry_numbers: HashMap<i64, i64> =
            sqlx::query_as("SELECT id, seq FROM journal_entries WHERE company_id = ?1 AND posted = 1").bind(company_id).fetch_all(&self.pool).await?.into_iter().collect();

        // What supports a record in the span, and what is itself dated in it, such as a statement or an unpaid bill.
        let attached: std::collections::HashSet<i64> = entries.iter().flat_map(|e| e.documents.iter().copied()).collect();
        let mut attachments: Vec<Attachment> = sqlx::query_as(
            "SELECT l.document_id, l.entry_id, l.bank_transaction_id, l.note, k.label AS attached_by, l.linked_at AS attached_at
             FROM document_links l JOIN documents d ON d.id = l.document_id JOIN api_tokens k ON k.id = l.linked_by
             WHERE d.company_id = ?1 AND l.removed_at IS NULL ORDER BY l.document_id, l.id",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let kinds: Vec<(i64, String)> =
            sqlx::query_as("SELECT id, kind FROM bank_transactions WHERE company_id = ?1 AND kind IS NOT NULL").bind(company_id).fetch_all(&self.pool).await?;
        let mut kinds: HashMap<i64, String> = kinds.into_iter().collect();
        let mut of_line: HashMap<i64, Vec<i64>> = HashMap::new();
        for a in &attachments {
            if let Some(line) = a.bank_transaction_id {
                of_line.entry(line).or_default().push(a.document_id);
            }
        }
        let mut line_extras: HashMap<i64, LineExtra> = HashMap::new();
        for (_, t) in &bank_lines {
            let mut documents = t.entry_id.and_then(|e| of_entry.get(&e)).cloned().unwrap_or_default();
            documents.extend(of_line.remove(&t.id).unwrap_or_default());
            documents.sort_unstable();
            documents.dedup();
            line_extras.insert(t.id, LineExtra { kind: kinds.remove(&t.id), documents });
        }
        let on_lines: std::collections::HashSet<i64> = line_extras.values().flat_map(|x| x.documents.iter().copied()).collect();
        let mut documents: Vec<ExportDocument> = self
            .documents(company_id, &Default::default(), i64::MAX)
            .await?
            .into_iter()
            .filter(|d| {
                let dated = d.document_date.as_deref().or(d.period_end.as_deref()).unwrap_or(&d.added_at[..10]);
                let covers = matches!((d.period_start.as_deref(), d.period_end.as_deref()), (Some(s), Some(e)) if s <= end.as_str() && e >= start.as_str());
                everything || attached.contains(&d.id) || on_lines.contains(&d.id) || (d.financial != "no" && (within(dated) || covers))
            })
            .map(|document| ExportDocument { entries: of_document.remove(&document.id).unwrap_or_default(), document })
            .collect();
        documents.sort_by(|a, b| (&a.document.stored_path, a.document.id).cmp(&(&b.document.stored_path, b.document.id)));

        let here: std::collections::HashSet<i64> = documents.iter().map(|d| d.document.id).collect();
        attachments.retain(|a| here.contains(&a.document_id));

        let statements: Vec<StatementRow> = sqlx::query_as(
            "SELECT * FROM (
                SELECT b.name AS bank_account, s.period_start, r.statement_date, r.statement_balance_cents AS statement_cents, r.ledger_balance_cents AS books_cents,
                       'reconciled' AS status, NULL AS difference_cents, r.note, k.label AS recorded_by, r.recorded_at, s.document_id
                  FROM reconciliations r JOIN bank_accounts b ON b.id = r.bank_account_id JOIN api_tokens k ON k.id = r.recorded_by
                  LEFT JOIN statement_reconciliations s ON s.document_id = (SELECT MIN(x.document_id) FROM statement_reconciliations x WHERE x.reconciliation_id = r.id)
                 WHERE r.company_id = ?1
                UNION ALL
                SELECT b.name, s.period_start, s.period_end, s.closing_cents, NULL, s.status, s.difference_cents, COALESCE(s.explanation, ''), '', s.updated_at, s.document_id
                  FROM statement_reconciliations s JOIN bank_accounts b ON b.id = s.bank_account_id
                 WHERE s.company_id = ?1 AND s.reconciliation_id IS NULL)
             WHERE ?4 OR statement_date BETWEEN ?2 AND ?3 ORDER BY bank_account, statement_date",
        )
        .bind(company_id)
        .bind(&start)
        .bind(&end)
        .bind(everything)
        .fetch_all(&self.pool)
        .await?;
        let rules: Vec<RuleRow> = sqlx::query_as(
            "SELECT r.pattern, r.account_id, r.memo, r.is_active, r.created_at,
                    (SELECT COUNT(*) FROM proposals p WHERE p.origin_rule_id = r.id AND p.status = 'posted') AS booked
             FROM rules r WHERE r.company_id = ?1 ORDER BY r.pattern",
        )
        .bind(company_id)
        .fetch_all(&self.pool)
        .await?;
        let mut banks = Vec::new();
        for account in accounts {
            let (lines, first_line, last_line): (i64, Option<String>, Option<String>) =
                sqlx::query_as("SELECT COUNT(*), MIN(posted_date), MAX(posted_date) FROM bank_transactions WHERE bank_account_id = ?1").bind(account.id).fetch_one(&self.pool).await?;
            let roles = sqlx::query_as("SELECT role, account_id FROM platform_accounts WHERE bank_account_id = ?1 ORDER BY rowid").bind(account.id).fetch_all(&self.pool).await?;
            let start_date: Option<Option<String>> =
                sqlx::query_scalar("SELECT start_date FROM platform_settings WHERE bank_account_id = ?1").bind(account.id).fetch_optional(&self.pool).await?;
            banks.push(BankRow {
                lines,
                first_line,
                last_line,
                last_synced: self.connection(company_id, account.id).await?.and_then(|c| c.last_success_at),
                roles,
                options: self.platform_options(account.id).await?.into_iter().collect(),
                start_date: start_date.flatten(),
                account,
            });
        }

        Ok(BooksExport {
            everything,
            line_extras,
            attachments,
            statements,
            banks,
            vendors: self.vendors(company_id).await?.vendors,
            rules,
            accounts: self.accounts(company_id).await?,
            opening: self.trial_balance(company_id, from_date.checked_sub_days(Days::new(1))).await?,
            closing: self.trial_balance(company_id, Some(to_date)).await?,
            missing: self.missing_documents(company_id, &MissingFilter { from: Some(from_date), to: Some(to_date), limit: Some(i64::MAX), ..Default::default() }).await?,
            profit_and_loss: self.profit_and_loss(company_id, Some(from_date), Some(to_date)).await?,
            balance_sheet: self.balance_sheet(company_id, to_date).await?,
            chain: self.verify_chain(company_id).await?,
            company,
            from: from_date,
            to: to_date,
            entries,
            bank_lines,
            entry_numbers,
            documents,
        })
    }

    /// Writes a complete, consistent copy of the database to a new file, while the books stay open.
    pub async fn snapshot(&self, to: &std::path::Path) -> StoreResult<()> {
        if to.exists() {
            return Err(StoreError::Conflict(format!("{} already exists", to.display())));
        }
        sqlx::query("VACUUM INTO ?1").bind(to.to_string_lossy().into_owned()).execute(&self.pool).await?;
        Ok(())
    }

    /// Every kept file, of every company.
    pub async fn kept_files(&self) -> StoreResult<Vec<KeptFile>> {
        let rows: Vec<(i64, String, String)> = sqlx::query_as("SELECT id, sha256, stored_path FROM documents ORDER BY id").fetch_all(&self.pool).await?;
        let mut files = Vec::with_capacity(rows.len());
        for (document_id, sha256, stored_path) in rows {
            let path = self.locate_file(document_id).await?;
            let stored_path = if stored_path.is_empty() { format!("{}/{sha256}", &sha256[..2]) } else { stored_path };
            files.push(KeptFile { document_id, sha256, stored_path, path });
        }
        Ok(files)
    }
}
