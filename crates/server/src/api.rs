//! The HTTP API used by the UI. Every route requires a bearer token; what the
//! caller may do is decided by the token's role inside the store.

use std::sync::Arc;

use skutrix_books_core::bankcsv::CsvOptions;
use skutrix_books_core::ledger::{AccountDraft, EntryDraft, SplitPart};
use skutrix_books_core::rules::RuleDraft;
use skutrix_books_core::{AccountSubtype, Actor, CoreError, EntityType, Feed, ProposalStatus, Role, TaxBasis};
use skutrix_books_store::{JobSettingPatch, LedgerAccount, PlatformSetup, Store, StoreError, TokenRequest, VendorDraft};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::folder::Folder;
use crate::updates::Updates;

pub type App = Arc<Store>;

pub struct ApiError(pub(crate) StoreError);

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        ApiError(err)
    }
}

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        ApiError(StoreError::Core(err))
    }
}

pub fn status_for(err: &StoreError) -> StatusCode {
    match err {
        StoreError::Core(CoreError::Invalid(_)) => StatusCode::BAD_REQUEST,
        StoreError::Core(CoreError::Forbidden(_)) => StatusCode::FORBIDDEN,
        StoreError::NotFound(_) => StatusCode::NOT_FOUND,
        StoreError::Conflict(_) => StatusCode::CONFLICT,
        StoreError::Db(_) | StoreError::Migrate(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = status_for(&self.0);
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!(error = %self.0, "request failed");
        }
        (status, Json(json!({ "error": self.0.to_string() }))).into_response()
    }
}

pub(crate) type ApiResult<T> = Result<Json<T>, ApiError>;

pub(crate) fn invalid(msg: impl Into<String>) -> ApiError {
    ApiError(StoreError::Core(CoreError::Invalid(msg.into())))
}

pub(crate) fn ok<T: serde::Serialize>(value: T) -> ApiResult<Value> {
    Ok(Json(serde_json::to_value(value).expect("response serializes")))
}

pub fn router() -> Router<App> {
    Router::new()
        .route("/me", get(me))
        .route("/port", get(port_status).post(port_set))
        .route("/folder", get(folder_status))
        .route("/folder/open-other", post(folder_open_other))
        .route("/folder/choose", post(folder_choose))
        .route("/folder/reveal", post(folder_reveal))
        .route("/backup", post(backup_set))
        .route("/backup/run", post(backup_run))
        .route("/updates", get(update_status).post(update_settings))
        .route("/updates/check", post(update_check))
        .route("/updates/install", post(update_install))
        .route("/tokens", get(list_tokens).post(create_token))
        .route("/tokens/{id}/revoke", post(revoke_token))
        .route("/tokens/{id}/regenerate", post(regenerate_token))
        .route("/companies", get(list_companies).post(create_company))
        .route("/companies/{company}/settings", post(update_company))
        .route("/companies/{company}/accounts", get(list_accounts).post(create_account))
        .route("/companies/{company}/opening-balances", get(opening_state).post(record_opening))
        .route("/accounts/{id}", post(update_account))
        .route("/companies/{company}/accounts/{id}/register", get(account_register))
        .route("/companies/{company}/position", get(position))
        .route("/companies/{company}/owner-paid/settings", get(owner_paid_settings).post(set_owner_paid_settings))
        .route("/companies/{company}/owner-paid", post(record_owner_paid))
        .route("/companies/{company}/journal/{id}/page", get(entry_page))
        .route("/companies/{company}/journal/{id}/payee", post(set_entry_payee))
        .route("/companies/{company}/journal/{id}/correct", post(correct_entry))
        .route("/companies/{company}/bank-accounts", get(list_bank_accounts).post(create_bank_account))
        .route("/companies/{company}/bank-accounts/{bank}/import", post(import_csv).layer(axum::extract::DefaultBodyLimit::max(40 * 1024 * 1024)))
        .route("/companies/{company}/bank-transactions", get(list_bank_transactions))
        .route("/companies/{company}/bank-transactions/{id}/match-candidates", get(match_candidates))
        .route("/companies/{company}/bank-transactions/{id}/match", post(match_line))
        .route("/companies/{company}/bank-transactions/{id}/unmatch", post(unmatch_line))
        .route("/companies/{company}/bank-transactions/{id}/split", post(split_line))
        .route("/companies/{company}/bank-transactions/{id}/exclude", post(exclude_line))
        .route("/companies/{company}/bank-transactions/{id}/restore", post(restore_line))
        .route("/companies/{company}/bank-accounts/{bank}/lines", get(bank_lines))
        .route("/companies/{company}/bank-accounts/{bank}/reconciliation", get(reconciliation).post(record_reconciliation))
        .route("/companies/{company}/bank-accounts/{bank}/reconciliations", get(list_reconciliations))
        .route("/sources", get(list_sources))
        .route("/companies/{company}/platforms", get(list_platforms).post(add_platform))
        .route("/companies/{company}/platforms/{bank}", post(set_platform))
        .route("/companies/{company}/platforms/{bank}/write-off", post(write_off_platform))
        .route("/vendor-services", get(vendor_services))
        .route("/companies/{company}/vendors", get(list_vendors).post(add_vendor))
        .route("/companies/{company}/vendors/{id}", get(get_vendor).post(update_vendor))
        .route("/companies/{company}/vendors/{id}/remove", post(remove_vendor))
        .route("/companies/{company}/vendors/{id}/connection/connect", post(vendor_connect))
        .route("/companies/{company}/vendors/{id}/connection/disconnect", post(vendor_disconnect))
        .route("/companies/{company}/vendors/{id}/connection/check", post(vendor_check))
        .route("/companies/{company}/vendors/{id}/connection/auto-check", post(vendor_auto_check))
        // A document arrives as base64 inside JSON, so the limit is well above the 25 MB a file may be.
        .route("/companies/{company}/documents", get(list_documents).post(add_document).layer(axum::extract::DefaultBodyLimit::max(40 * 1024 * 1024)))
        .route("/companies/{company}/documents/check", get(check_documents))
        .route("/companies/{company}/documents/search", get(search_documents))
        .route("/companies/{company}/documents/page", get(document_page))
        .route("/companies/{company}/documents/rejections", get(document_rejections))
        .route("/companies/{company}/documents/match", post(match_documents))
        .route("/companies/{company}/documents/missing", get(missing_documents))
        .route("/companies/{company}/documents/fetch-targets", get(fetch_targets))
        .route("/companies/{company}/documents/fetch-notes", post(set_fetch_note))
        .route("/companies/{company}/mailboxes", get(mailboxes).post(mailbox_connect))
        .route("/companies/{company}/mailboxes/check", post(mailboxes_check))
        .route("/companies/{company}/mail-ignores", get(mail_ignores).post(ignore_mail))
        .route("/companies/{company}/mail-ignores/{ignore}/remove", post(stop_ignoring_mail))
        .route("/companies/{company}/mailboxes/{mailbox}/check", post(mailbox_check))
        .route("/companies/{company}/mailboxes/{mailbox}/auto-check", post(mailbox_auto_check))
        .route("/companies/{company}/mailboxes/{mailbox}/password", post(mailbox_password))
        .route("/companies/{company}/mailboxes/{mailbox}/disconnect", post(mailbox_disconnect))
        .route("/companies/{company}/documents/rules", get(document_rules))
        .route("/companies/{company}/documents/rules/{account}", post(set_document_rule))
        .route("/companies/{company}/documents/{id}/candidates", get(document_candidates))
        .route("/companies/{company}/documents/{id}/review", post(review_document))
        .route("/companies/{company}/documents/{id}", get(get_document))
        .route("/companies/{company}/documents/{id}/file", get(document_file))
        .route("/companies/{company}/documents/{id}/describe", post(describe_document))
        .route("/companies/{company}/documents/{id}/attach", post(attach_document))
        .route("/companies/{company}/documents/{id}/read-statement", post(read_statement))
        .route("/companies/{company}/statements", get(list_statements))
        .route("/companies/{company}/statements/{id}/check", post(check_statement))
        .route("/companies/{company}/statements/{id}/reopen", post(reopen_statement))
        .route("/companies/{company}/document-links/{id}/remove", post(detach_document))
        .route("/companies/{company}/documents/{id}/delete", post(delete_document))
        .route("/companies/{company}/documents/delete", post(delete_documents))
        .route("/companies/{company}/documents/deleted", get(deleted_documents))
        .route("/companies/{company}/evidence", get(list_evidence))
        .route("/companies/{company}/documents/{id}/detach", post(detach_evidence))
        .route("/companies/{company}/bank-accounts/{bank}/connection", get(connection_status))
        .route("/companies/{company}/bank-accounts/{bank}/connection/connect", post(connection_connect))
        .route("/companies/{company}/bank-accounts/{bank}/connection/disconnect", post(connection_disconnect))
        .route("/companies/{company}/bank-accounts/{bank}/connection/sync", post(connection_sync))
        .route("/companies/{company}/bank-accounts/{bank}/connection/auto-sync", post(connection_auto_sync))
        .route("/companies/{company}/rules", get(list_rules))
        .route("/companies/{company}/proposals", get(list_proposals).post(create_proposal))
        .route("/companies/{company}/journal", get(list_journal).post(record_entry))
        .route("/companies/{company}/trial-balance", get(trial_balance))
        .route("/companies/{company}/verify", get(verify))
        .route("/companies/{company}/lock", post(lock_period))
        .route("/proposals/{id}", get(get_proposal))
        .route("/proposals/{id}/{action}", post(act_on_proposal))
        .route("/journal/{id}", get(get_entry))
        .route("/journal/{id}/reverse", post(reverse_entry))
        .route("/companies/{company}/reports/periods", get(report_periods))
        .route("/companies/{company}/reports/profit-and-loss", get(profit_and_loss))
        .route("/companies/{company}/reports/balance-sheet", get(balance_sheet))
        .route("/companies/{company}/export", get(export_books))
        .route("/companies/{company}/export/preview", get(export_preview))
        .route("/companies/{company}/export/save", post(export_save))
        .route("/companies/{company}/jobs", get(list_jobs))
        .route("/companies/{company}/jobs/{key}/settings", post(update_job_setting))
        .route("/companies/{company}/jobs/{key}/run", post(run_job))
        .route("/companies/{company}/job-runs", get(list_job_runs))
        .route("/job-runs/{id}", get(get_job_run))
        .route("/companies/{company}/job-runs/{id}/stop", post(stop_job_run))
}

async fn me(Extension(actor): Extension<Actor>) -> ApiResult<Value> {
    ok(actor)
}

#[derive(Deserialize)]
struct NewToken {
    role: Role,
    label: String,
    agent_cli: Option<String>,
    agent_model: Option<String>,
    job_id: Option<String>,
    ttl_seconds: Option<i64>,
}

async fn create_token(State(store): State<App>, Extension(actor): Extension<Actor>, Json(body): Json<NewToken>) -> ApiResult<Value> {
    let request = TokenRequest {
        label: body.label,
        agent_cli: body.agent_cli,
        agent_model: body.agent_model,
        job_id: body.job_id,
        ttl_seconds: body.ttl_seconds,
    };
    ok(store.create_token(&actor, body.role, request).await?)
}

async fn list_companies(State(store): State<App>) -> ApiResult<Value> {
    ok(store.companies().await?)
}

#[derive(Deserialize)]
struct NewCompany {
    name: String,
    entity_type: EntityType,
    tax_basis: TaxBasis,
    /// False leaves the chart of accounts empty. Defaults to true.
    starter_accounts: Option<bool>,
}

async fn create_company(State(store): State<App>, Extension(actor): Extension<Actor>, Json(body): Json<NewCompany>) -> ApiResult<Value> {
    ok(store.create_company_with(&actor, &body.name, body.entity_type, body.tax_basis, body.starter_accounts.unwrap_or(true)).await?)
}

async fn update_company(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Json(body): Json<skutrix_books_store::CompanySettings>,
) -> ApiResult<Value> {
    ok(store.update_company(&actor, company, body).await?)
}

async fn list_accounts(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.accounts(company).await?)
}

async fn create_account(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Json(draft): Json<AccountDraft>,
) -> ApiResult<Value> {
    ok(store.add_account(&actor, company, &draft).await?)
}

async fn list_bank_accounts(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.bank_accounts(company).await?)
}

#[derive(Deserialize)]
struct NewBankAccount {
    name: String,
    #[serde(default)]
    institution: String,
    /// The account in the books to use, or else a new one to make for it.
    ledger_account_id: Option<i64>,
    new_account: Option<AccountDraft>,
    feed: Option<Feed>,
}

async fn create_bank_account(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Json(body): Json<NewBankAccount>,
) -> ApiResult<Value> {
    let ledger = match (body.ledger_account_id, body.new_account) {
        (Some(id), None) => LedgerAccount::Existing(id),
        (None, Some(draft)) => LedgerAccount::New(draft),
        _ => return Err(invalid("choose an account in the books or give a new one, not both")),
    };
    ok(store.create_feed_account(&actor, company, &body.name, &body.institution, ledger, body.feed.unwrap_or(Feed::Bank)).await?)
}

/// The text of a report file sent as base64, unpacked if it is zipped.
pub fn report_text(content_base64: &str) -> Result<String, CoreError> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(content_base64.trim()).map_err(|_| CoreError::Invalid("the file's content is not valid base64".into()))?;
    skutrix_books_core::textfile::text_of(&bytes)
}

#[derive(Deserialize)]
struct ImportBody {
    filename: String,
    #[serde(default)]
    csv_text: String,
    /// The file itself, for a report that comes zipped or in another encoding.
    content_base64: Option<String>,
    #[serde(default)]
    options: CsvOptions,
}

async fn import_csv(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, bank)): Path<(i64, i64)>,
    Json(body): Json<ImportBody>,
) -> ApiResult<Value> {
    let text = match &body.content_base64 {
        Some(content) => report_text(content)?,
        None => body.csv_text,
    };
    ok(store.import_bank_csv(&actor, company, bank, &body.filename, &text, &body.options).await?)
}

#[derive(Deserialize)]
struct ListQuery {
    status: Option<String>,
    /// Of a bank account's lines: `review`, `posted` or `excluded`.
    view: Option<String>,
    limit: Option<i64>,
    account_id: Option<i64>,
    bank_account_id: Option<i64>,
    as_of: Option<NaiveDate>,
}

fn limit(query: &ListQuery) -> i64 {
    query.limit.unwrap_or(200).clamp(1, 1000)
}

async fn list_bank_transactions(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<ListQuery>) -> ApiResult<Value> {
    ok(store.bank_transactions_of(company, q.bank_account_id, q.status.as_deref(), limit(&q)).await?)
}

async fn list_rules(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.rules(company).await?)
}

pub fn parse_status(status: Option<&str>) -> Result<Option<ProposalStatus>, CoreError> {
    match status {
        None => Ok(None),
        Some(s) => ProposalStatus::parse(s)
            .map(Some)
            .ok_or_else(|| CoreError::Invalid(format!("unknown status {s:?}; use proposed, posted, rejected, escalated, or withdrawn"))),
    }
}

async fn list_proposals(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<ListQuery>) -> ApiResult<Value> {
    ok(store.proposals(company, parse_status(q.status.as_deref())?, limit(&q)).await?)
}

/// A new proposal. Which fields are needed depends on `kind`.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum NewProposal {
    Categorization { bank_transaction_id: i64, account_id: i64, memo: Option<String>, rationale: String },
    JournalEntry { entry: EntryDraft, bank_transaction_id: Option<i64>, rationale: String },
    Rule { rule: RuleDraft, rationale: String },
}

async fn create_proposal(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Json(body): Json<NewProposal>,
) -> ApiResult<Value> {
    ok(match body {
        NewProposal::Categorization { bank_transaction_id, account_id, memo, rationale } => {
            store.propose_categorization(&actor, company, bank_transaction_id, account_id, memo.as_deref(), &rationale).await?
        }
        NewProposal::JournalEntry { entry, bank_transaction_id, rationale } => {
            store.propose_journal_entry(&actor, company, &entry, &rationale, bank_transaction_id).await?
        }
        NewProposal::Rule { rule, rationale } => store.propose_rule(&actor, company, &rule, &rationale).await?,
    })
}

async fn get_proposal(State(store): State<App>, Path(id): Path<i64>) -> ApiResult<Value> {
    ok(store.proposal(id).await?)
}

#[derive(Deserialize, Default)]
struct ActionBody {
    #[serde(default)]
    note: String,
    payload: Option<Value>,
    #[serde(default)]
    rationale: String,
    /// Which of the reviewer's choices the owner picked, counted from 0.
    choice: Option<usize>,
    /// The account the owner answered with instead.
    account_id: Option<i64>,
}

async fn act_on_proposal(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((id, action)): Path<(i64, String)>,
    body: Option<Json<ActionBody>>,
) -> ApiResult<Value> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    ok(match action.as_str() {
        "approve" => store.approve_proposal(&actor, id, &body.note).await?,
        "reject" => store.reject_proposal(&actor, id, &body.note).await?,
        "escalate" => store.escalate_proposal(&actor, id, &body.note, None).await?,
        "answer" => store.answer_proposal(&actor, id, body.choice, body.account_id, &body.note).await?,
        "withdraw" => store.withdraw_proposal(&actor, id, &body.note).await?,
        "revise" => {
            let payload = body.payload.ok_or_else(|| invalid("revise needs a payload"))?;
            store.revise_proposal(&actor, id, payload, &body.rationale).await?
        }
        other => return Err(invalid(format!("unknown action {other:?}"))),
    })
}

#[derive(Deserialize)]
pub(crate) struct RegisterQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    text: Option<String>,
    min_cents: Option<i64>,
    max_cents: Option<i64>,
    side: Option<String>,
    skip: Option<i64>,
    limit: Option<i64>,
}

impl RegisterQuery {
    pub(crate) fn filter(self) -> (skutrix_books_store::RegisterFilter, i64) {
        let limit = self.limit.unwrap_or(500).clamp(1, 5000);
        let filter = skutrix_books_store::RegisterFilter {
            from: self.from,
            to: self.to,
            text: self.text,
            min_cents: self.min_cents,
            max_cents: self.max_cents,
            side: self.side,
            skip: self.skip.unwrap_or(0),
        };
        (filter, limit)
    }
}

async fn account_register(State(store): State<App>, Path((company, id)): Path<(i64, i64)>, Query(q): Query<RegisterQuery>) -> ApiResult<Value> {
    let (filter, limit) = q.filter();
    ok(store.account_register(company, id, &filter, limit).await?)
}

async fn bank_lines(State(store): State<App>, Path((company, bank)): Path<(i64, i64)>, Query(list): Query<ListQuery>, Query(q): Query<RegisterQuery>) -> ApiResult<Value> {
    let (filter, limit) = q.filter();
    ok(store.bank_lines(company, bank, list.view.as_deref().unwrap_or("review"), &filter, limit).await?)
}

async fn position(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.position(company).await?)
}

async fn owner_paid_settings(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.owner_paid_settings(company).await?)
}

async fn set_owner_paid_settings(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Json(body): Json<skutrix_books_store::OwnerPaidSettings>,
) -> ApiResult<Value> {
    ok(store.set_owner_paid_settings(&actor, company, &body).await?)
}

async fn record_owner_paid(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Json(body): Json<skutrix_books_store::OwnerPaidExpense>,
) -> ApiResult<Value> {
    ok(store.record_owner_paid_expense(&actor, company, &body).await?)
}

async fn entry_page(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.entry_page(company, id).await?)
}

#[derive(Deserialize)]
struct Payee {
    payee: String,
}

async fn set_entry_payee(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<Payee>) -> ApiResult<Value> {
    ok(store.set_entry_payee(&actor, company, id, &body.payee).await?)
}

/// An entry the owner makes or corrects, and why.
#[derive(Deserialize)]
struct OwnEntry {
    #[serde(flatten)]
    entry: EntryDraft,
    reason: String,
}

async fn record_entry(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<OwnEntry>) -> ApiResult<Value> {
    ok(store.record_journal_entry(&actor, company, &body.entry, &body.reason).await?)
}

async fn opening_state(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.opening_state(company).await?)
}

#[derive(Deserialize)]
struct Opening {
    #[serde(flatten)]
    opening: skutrix_books_store::OpeningBalances,
    reason: String,
}

async fn record_opening(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<Opening>) -> ApiResult<Value> {
    ok(store.record_opening_balances(&actor, company, &body.opening, &body.reason).await?)
}

async fn correct_entry(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<OwnEntry>) -> ApiResult<Value> {
    ok(store.correct_entry(&actor, company, id, &body.entry, &body.reason).await?)
}

async fn list_journal(State(store): State<App>, Path(company): Path<i64>, Query(list): Query<ListQuery>, Query(q): Query<RegisterQuery>) -> ApiResult<Value> {
    let (filter, limit) = q.filter();
    ok(store.journal_page(company, list.account_id, &filter, limit).await?)
}

async fn get_entry(State(store): State<App>, Path(id): Path<i64>) -> ApiResult<Value> {
    ok(store.journal_entry(id).await?)
}

async fn trial_balance(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<ListQuery>) -> ApiResult<Value> {
    ok(store.trial_balance(company, q.as_of).await?)
}

async fn verify(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.verify_chain(company).await?)
}

#[derive(Deserialize)]
struct LockBody {
    through: NaiveDate,
}

async fn lock_period(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Json(body): Json<LockBody>,
) -> ApiResult<Value> {
    ok(store.lock_period(&actor, company, body.through).await?)
}

async fn list_jobs(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.jobs(&actor, company).await?)
}

async fn update_job_setting(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, key)): Path<(i64, String)>,
    Json(patch): Json<JobSettingPatch>,
) -> ApiResult<Value> {
    ok(store.update_job_setting(&actor, company, &key, patch).await?)
}

async fn run_job(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, key)): Path<(i64, String)>) -> ApiResult<Value> {
    ok(store.request_job(&actor, company, &key).await?)
}

async fn stop_job_run(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.stop_job_run(&actor, company, id).await?)
}

async fn list_job_runs(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path(company): Path<i64>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Value> {
    ok(store.job_runs(&actor, company, q.limit.unwrap_or(30).clamp(1, 200)).await?)
}

async fn get_job_run(State(store): State<App>, Extension(actor): Extension<Actor>, Path(id): Path<i64>) -> ApiResult<Value> {
    ok(store.job_run(&actor, id).await?)
}

async fn list_tokens(State(store): State<App>, Extension(actor): Extension<Actor>) -> ApiResult<Value> {
    ok(store.tokens(&actor).await?)
}

async fn revoke_token(State(store): State<App>, Extension(actor): Extension<Actor>, Path(id): Path<i64>) -> ApiResult<Value> {
    store.revoke_token(&actor, id).await?;
    ok(json!({ "revoked": id }))
}

async fn regenerate_token(State(store): State<App>, Extension(actor): Extension<Actor>, Path(id): Path<i64>) -> ApiResult<Value> {
    ok(store.regenerate_token(&actor, id).await?)
}

#[derive(Deserialize)]
struct AccountPatch {
    name: Option<String>,
    is_active: Option<bool>,
    /// `bank` or `credit_card`; empty for neither.
    subtype: Option<String>,
}

async fn update_account(State(store): State<App>, Extension(actor): Extension<Actor>, Path(id): Path<i64>, Json(body): Json<AccountPatch>) -> ApiResult<Value> {
    if let Some(subtype) = &body.subtype {
        let subtype = match subtype.as_str() {
            "" => None,
            s => Some(AccountSubtype::parse(s).ok_or_else(|| invalid(format!("unknown kind of account {s:?}")))?),
        };
        store.set_account_subtype(&actor, id, subtype).await?;
    }
    ok(store.update_account(&actor, id, body.name.as_deref(), body.is_active).await?)
}

#[derive(Deserialize)]
struct Reverse {
    /// Defaults to the date of the entry being reversed.
    entry_date: Option<NaiveDate>,
    rationale: String,
}

async fn reverse_entry(State(store): State<App>, Extension(actor): Extension<Actor>, Path(id): Path<i64>, Json(body): Json<Reverse>) -> ApiResult<Value> {
    ok(store.propose_reversal(&actor, id, body.entry_date, &body.rationale).await?)
}

#[derive(Deserialize)]
struct Period {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    as_of: Option<NaiveDate>,
}

async fn report_periods(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.report_periods(company, chrono::Local::now().date_naive()).await?)
}

async fn profit_and_loss(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<Period>) -> ApiResult<Value> {
    ok(store.profit_and_loss(company, q.from, q.to).await?)
}

async fn balance_sheet(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<Period>) -> ApiResult<Value> {
    ok(store.balance_sheet(company, q.as_of.unwrap_or_else(|| chrono::Local::now().date_naive())).await?)
}

async fn match_candidates(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.match_candidates(company, id).await?)
}

#[derive(Deserialize)]
struct MatchBody {
    entry_id: i64,
    #[serde(default)]
    note: String,
}

async fn match_line(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<MatchBody>,
) -> ApiResult<Value> {
    ok(store.match_bank_transaction(&actor, company, id, body.entry_id, &body.note).await?)
}

#[derive(Deserialize)]
struct Split {
    parts: Vec<SplitPart>,
    #[serde(default)]
    memo: String,
    reason: String,
}

async fn split_line(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<Split>) -> ApiResult<Value> {
    ok(store.record_split(&actor, company, id, &body.parts, &body.memo, &body.reason).await?)
}

#[derive(Deserialize)]
struct Exclude {
    reason: String,
}

async fn exclude_line(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<Exclude>) -> ApiResult<Value> {
    ok(store.exclude_bank_transaction(&actor, company, id, Some(&body.reason)).await?)
}

async fn restore_line(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.exclude_bank_transaction(&actor, company, id, None).await?)
}

async fn unmatch_line(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.unmatch_bank_transaction(&actor, company, id).await?)
}

#[derive(Deserialize)]
struct StatementQuery {
    as_of: Option<NaiveDate>,
    statement_balance_cents: Option<i64>,
}

async fn reconciliation(State(store): State<App>, Path((company, bank)): Path<(i64, i64)>, Query(q): Query<StatementQuery>) -> ApiResult<Value> {
    let as_of = q.as_of.unwrap_or_else(|| chrono::Local::now().date_naive());
    ok(store.reconciliation_report(company, bank, as_of, q.statement_balance_cents).await?)
}

#[derive(Deserialize)]
struct StatementBody {
    as_of: NaiveDate,
    statement_balance_cents: i64,
    #[serde(default)]
    note: String,
}

async fn record_reconciliation(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, bank)): Path<(i64, i64)>,
    Json(body): Json<StatementBody>,
) -> ApiResult<Value> {
    ok(store.record_reconciliation(&actor, company, bank, body.as_of, body.statement_balance_cents, &body.note).await?)
}

async fn list_reconciliations(State(store): State<App>, Path((company, bank)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.reconciliations(company, bank).await?)
}

#[derive(Deserialize)]
struct DocumentQuery {
    kind: Option<skutrix_books_core::DocumentKind>,
    unattached: Option<bool>,
    text: Option<String>,
    entry_id: Option<i64>,
    bank_transaction_id: Option<i64>,
    state: Option<String>,
    limit: Option<i64>,
}

async fn list_documents(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<DocumentQuery>) -> ApiResult<Value> {
    let filter = skutrix_books_store::DocumentFilter { kind: q.kind, unattached: q.unattached, text: q.text, entry_id: q.entry_id, bank_transaction_id: q.bank_transaction_id, state: q.state };
    ok(store.documents(company, &filter, q.limit.unwrap_or(500).clamp(1, 5000)).await?)
}

/// The record a document supports: exactly one of the two.
#[derive(Deserialize, Default)]
struct Target {
    entry_id: Option<i64>,
    bank_transaction_id: Option<i64>,
}

impl Target {
    fn resolve(&self) -> Result<skutrix_books_store::EvidenceTarget, ApiError> {
        match (self.entry_id, self.bank_transaction_id) {
            (Some(entry), None) => Ok(skutrix_books_store::EvidenceTarget::Entry(entry)),
            (None, Some(line)) => Ok(skutrix_books_store::EvidenceTarget::BankLine(line)),
            _ => Err(invalid("give either entry_id or bank_transaction_id")),
        }
    }
}

#[derive(Deserialize)]
struct NewDocumentBody {
    filename: String,
    content_base64: String,
    #[serde(default)]
    source_detail: String,
    #[serde(default)]
    description: skutrix_books_store::Description,
    /// Attach it to this record straight away.
    attach: Option<Target>,
    #[serde(default)]
    note: String,
    /// Keep a file the rules call not financial. Only honoured for the owner.
    #[serde(default)]
    keep_anyway: bool,
    /// For a bank statement, the account it is of.
    bank_account_id: Option<i64>,
}

/// Takes in one file: checks it, classifies it, turns away what is not financial or already kept, and matches or reads the rest.
async fn add_document(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<NewDocumentBody>) -> ApiResult<Value> {
    use base64::Engine;
    let target = body.attach.as_ref().map(Target::resolve).transpose()?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(body.content_base64.trim()).map_err(|_| invalid("content_base64 is not valid base64"))?;
    let new = skutrix_books_store::NewDocument {
        filename: body.filename,
        bytes,
        source: if actor.role == Role::Human { "upload" } else { "agent" }.into(),
        source_detail: body.source_detail,
        description: body.description,
    };
    let options = skutrix_books_store::IntakeOptions { attach: target.map(|t| (t, body.note.clone())), keep_anyway: body.keep_anyway, bank_account_id: body.bank_account_id, quiet: false };
    ok(store.intake_document(&actor, company, new, options).await?)
}

async fn search_documents(State(store): State<App>, Path(company): Path<i64>, Query(search): Query<skutrix_books_store::DocumentSearch>) -> ApiResult<Value> {
    ok(store.search_documents(company, &search).await?)
}

async fn document_page(State(store): State<App>, Path(company): Path<i64>, Query(search): Query<skutrix_books_store::DocumentSearch>) -> ApiResult<Value> {
    ok(store.document_page(company, &search).await?)
}

async fn document_rejections(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.document_rejections(company, 200).await?)
}

#[derive(Deserialize, Default)]
struct RematchBody {
    /// Also try documents whose retry window has passed.
    #[serde(default)]
    all: bool,
}

async fn match_documents(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<RematchBody>) -> ApiResult<Value> {
    skutrix_books_core::policy::ensure(&actor, skutrix_books_core::policy::Action::Propose).map_err(StoreError::Core)?;
    ok(json!({ "attached": store.match_documents(company, body.all).await? }))
}

async fn document_candidates(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.document_candidates(company, id).await?)
}

#[derive(Deserialize)]
struct ReviewDocumentBody {
    outcome: String,
    #[serde(default)]
    note: String,
}

async fn review_document(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<ReviewDocumentBody>,
) -> ApiResult<Value> {
    ok(store.review_document(&actor, company, id, &body.outcome, &body.note).await?)
}

async fn missing_documents(State(store): State<App>, Path(company): Path<i64>, Query(filter): Query<skutrix_books_store::MissingFilter>) -> ApiResult<Value> {
    ok(store.missing_documents(company, &skutrix_books_store::MissingFilter { limit: filter.limit.map(|n| n.min(2000)), ..filter }).await?)
}

async fn fetch_targets(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(json!({ "downloads_folder": store.downloads_dir().display().to_string(), "targets": store.fetch_targets(company).await? }))
}

#[derive(Deserialize)]
struct FetchNoteBody {
    vendor: String,
    #[serde(default)]
    note: String,
}

async fn set_fetch_note(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<FetchNoteBody>) -> ApiResult<Value> {
    ok(store.set_fetch_note(&actor, company, &body.vendor, &body.note).await?)
}

async fn document_rules(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.document_rules(company).await?)
}

#[derive(Deserialize)]
struct DocumentRuleBody {
    /// True or false; null hands the decision back to the general rule.
    needs_document: Option<bool>,
}

async fn set_document_rule(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, account)): Path<(i64, i64)>,
    Json(body): Json<DocumentRuleBody>,
) -> ApiResult<Value> {
    ok(store.set_document_rule(&actor, company, account, body.needs_document).await?)
}

async fn get_document(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.document(company, id).await?)
}

async fn document_file(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> Result<Response, ApiError> {
    let (document, bytes) = store.document_file(company, id).await?;
    Ok(file_answer(&document.filename, document.media_type, "private, max-age=3600", bytes))
}

/// A kept file, for the UI to show or save.
pub(crate) fn file_answer(filename: &str, media_type: String, cache: &str, bytes: Vec<u8>) -> Response {
    use axum::http::header;
    // Shown by the browser only as what it was recognized to be, never as a page that could run scripts.
    // The name is percent-encoded, as a header holds plain characters only.
    let name: String = filename.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    (
        [
            (header::HeaderName::from_static("x-document-filename"), name),
            (header::ACCESS_CONTROL_EXPOSE_HEADERS, "X-Document-Filename".to_string()),
            (header::CONTENT_TYPE, media_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CONTENT_SECURITY_POLICY, "sandbox".to_string()),
            (header::CACHE_CONTROL, cache.to_string()),
        ],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize)]
struct DescribeBody {
    #[serde(flatten)]
    description: skutrix_books_store::Description,
    #[serde(default)]
    note: String,
}

async fn describe_document(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<DescribeBody>,
) -> ApiResult<Value> {
    ok(store.describe_document(&actor, company, id, &body.description, &body.note).await?)
}

#[derive(Deserialize)]
struct AttachBody {
    #[serde(flatten)]
    target: Target,
    #[serde(default)]
    note: String,
}

async fn attach_document(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<AttachBody>,
) -> ApiResult<Value> {
    ok(store.attach_document(&actor, company, id, body.target.resolve()?, &body.note).await?)
}

/// Takes a document off a record, however it is attached to it.
async fn detach_evidence(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<AttachBody>,
) -> ApiResult<Value> {
    ok(store.detach_evidence(&actor, company, id, body.target.resolve()?, &body.note).await?)
}

#[derive(Deserialize)]
struct NoteBody {
    #[serde(default)]
    note: String,
}

async fn delete_document(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<NoteBody>,
) -> ApiResult<Value> {
    ok(store.delete_document(&actor, company, id, &body.note).await?)
}

#[derive(Deserialize)]
struct DeleteDocuments {
    ids: Vec<i64>,
    note: String,
}

async fn delete_documents(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<DeleteDocuments>) -> ApiResult<Value> {
    ok(store.delete_documents(&actor, company, &body.ids, &body.note).await?)
}

async fn deleted_documents(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.deleted_documents(company).await?)
}

async fn detach_document(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<NoteBody>,
) -> ApiResult<Value> {
    ok(store.detach_document(&actor, company, id, &body.note).await?)
}

#[derive(Deserialize)]
struct ReadStatementBody {
    bank_account_id: Option<i64>,
}

async fn read_statement(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<ReadStatementBody>,
) -> ApiResult<Value> {
    ok(store.read_statement(&actor, company, id, body.bank_account_id).await?)
}

#[derive(Deserialize)]
struct StatementsQuery {
    bank_account_id: Option<i64>,
    status: Option<String>,
}

async fn list_statements(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<StatementsQuery>) -> ApiResult<Value> {
    ok(store.statement_reconciliations(company, q.bank_account_id, q.status.as_deref()).await?)
}

async fn check_statement(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.reconcile_statement(&actor, company, id).await?)
}

async fn reopen_statement(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<NoteBody>,
) -> ApiResult<Value> {
    ok(store.reopen_statement(&actor, company, id, &body.note).await?)
}

async fn list_evidence(State(store): State<App>, Path(company): Path<i64>, Query(target): Query<Target>) -> ApiResult<Value> {
    ok(store.evidence(company, target.resolve()?).await?)
}

async fn check_documents(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.verify_documents(company).await?)
}

type Outside = Extension<crate::connectors::Connections>;
type Mail = Extension<crate::mailboxes::Mailboxes>;

async fn mailboxes(State(store): State<App>, Extension(mail): Mail, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(mail.list(&store, company).await?)
}

async fn mailbox_connect(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Extension(mail): Mail,
    Path(company): Path<i64>,
    Json(body): Json<crate::mailboxes::ConnectMailbox>,
) -> ApiResult<Value> {
    ok(mail.connect(&store, &actor, company, body).await?)
}

async fn mailboxes_check(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(mail): Mail, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(mail.check_all(&store, &actor, company).await?)
}

#[derive(Deserialize)]
struct IgnoreMail {
    #[serde(default)]
    sender: String,
    #[serde(default)]
    subject: String,
}

async fn mail_ignores(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.mail_ignores(company).await?)
}

async fn ignore_mail(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<IgnoreMail>) -> ApiResult<Value> {
    ok(store.ignore_mail(&actor, company, &body.sender, &body.subject).await?)
}

async fn stop_ignoring_mail(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.stop_ignoring_mail(&actor, company, id).await?)
}

async fn mailbox_check(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(mail): Mail, Path((company, mailbox)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(mail.check(&store, &actor, company, mailbox).await?)
}

async fn mailbox_auto_check(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, mailbox)): Path<(i64, i64)>, Json(body): Json<Switch>) -> ApiResult<Value> {
    ok(store.set_mailbox_auto_check(&actor, company, mailbox, body.on).await?)
}

#[derive(Deserialize)]
struct NewPassword {
    password: String,
}

async fn mailbox_password(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Extension(mail): Mail,
    Path((company, mailbox)): Path<(i64, i64)>,
    Json(body): Json<NewPassword>,
) -> ApiResult<Value> {
    ok(mail.replace_password(&store, &actor, company, mailbox, &body.password).await?)
}

async fn mailbox_disconnect(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(mail): Mail, Path((company, mailbox)): Path<(i64, i64)>) -> ApiResult<Value> {
    mail.disconnect(&store, &actor, company, mailbox).await?;
    ok(json!({ "disconnected": true }))
}

/// Every source an imported account can be of: how its files are read and how it is connected.
async fn list_sources(Extension(outside): Outside) -> ApiResult<Value> {
    ok(outside.sources())
}

async fn connection_status(State(store): State<App>, Extension(outside): Outside, Path((company, bank)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(outside.status(&store, company, bank).await?)
}

#[derive(Deserialize)]
struct Connect {
    credentials: crate::connectors::Credentials,
}

async fn connection_connect(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Extension(outside): Outside,
    Path((company, bank)): Path<(i64, i64)>,
    Json(body): Json<Connect>,
) -> ApiResult<Value> {
    ok(outside.connect(&store, &actor, company, bank, &body.credentials).await?)
}

async fn connection_disconnect(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Extension(outside): Outside,
    Path((company, bank)): Path<(i64, i64)>,
) -> ApiResult<Value> {
    outside.disconnect(&store, &actor, company, bank).await?;
    ok(json!({ "disconnected": true }))
}

async fn connection_sync(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Extension(outside): Outside,
    Path((company, bank)): Path<(i64, i64)>,
) -> ApiResult<Value> {
    ok(outside.sync(&store, &actor, company, bank).await?)
}

#[derive(Deserialize)]
struct Switch {
    on: bool,
}

async fn connection_auto_sync(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Path((company, bank)): Path<(i64, i64)>,
    Json(body): Json<Switch>,
) -> ApiResult<Value> {
    ok(store.set_auto_sync(&actor, company, bank, body.on).await?)
}

// ---- Payment platforms. ----

async fn list_platforms(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.platforms(company).await?)
}

#[derive(Deserialize)]
struct NewPlatform {
    feed: Feed,
    #[serde(flatten)]
    setup: PlatformSetup,
}

async fn add_platform(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<NewPlatform>) -> ApiResult<Value> {
    ok(store.add_platform(&actor, company, body.feed, &body.setup).await?)
}

async fn set_platform(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, bank)): Path<(i64, i64)>, Json(setup): Json<PlatformSetup>) -> ApiResult<Value> {
    ok(store.set_platform(&actor, company, bank, &setup).await?)
}

#[derive(Deserialize)]
struct WriteOff {
    date: NaiveDate,
    amount_cents: i64,
}

async fn write_off_platform(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, bank)): Path<(i64, i64)>, Json(body): Json<WriteOff>) -> ApiResult<Value> {
    ok(store.write_off_platform(&actor, company, bank, body.date, body.amount_cents).await?)
}

// ---- Vendors. ----

type Feeds = Extension<crate::vendorfeeds::VendorFeeds>;

/// The services a vendor can be connected to, with what each asks for.
async fn vendor_services(Extension(feeds): Feeds) -> ApiResult<Value> {
    ok(feeds.services())
}

async fn list_vendors(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.vendors(company).await?)
}

async fn add_vendor(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(draft): Json<VendorDraft>) -> ApiResult<Value> {
    ok(store.add_vendor(&actor, company, &draft).await?)
}

async fn get_vendor(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.vendor_page(company, id).await?)
}

async fn update_vendor(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(draft): Json<VendorDraft>) -> ApiResult<Value> {
    ok(store.update_vendor(&actor, company, id, &draft).await?)
}

async fn remove_vendor(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    store.remove_vendor(&actor, company, id).await?;
    ok(json!({ "removed": true }))
}

#[derive(Deserialize)]
struct ConnectVendor {
    service: String,
    credentials: crate::connectors::Credentials,
}

async fn vendor_connect(
    State(store): State<App>,
    Extension(actor): Extension<Actor>,
    Extension(feeds): Feeds,
    Path((company, id)): Path<(i64, i64)>,
    Json(body): Json<ConnectVendor>,
) -> ApiResult<Value> {
    ok(feeds.connect(&store, &actor, company, id, &body.service, &body.credentials).await?)
}

async fn vendor_disconnect(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(feeds): Feeds, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    feeds.disconnect(&store, &actor, company, id).await?;
    ok(json!({ "disconnected": true }))
}

async fn vendor_check(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(feeds): Feeds, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(feeds.check(&store, &actor, company, id).await?)
}

async fn vendor_auto_check(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<Switch>) -> ApiResult<Value> {
    store.set_vendor_auto_check(&actor, company, id, body.on).await?;
    ok(json!({ "on": body.on }))
}

// ---- The books folder, its backup, and exports. ----

/// The folder and its files belong to the owner alone; an agent's token does not reach them.
pub(crate) fn owner_only(actor: &Actor) -> Result<(), ApiError> {
    Ok(skutrix_books_core::policy::ensure(actor, skutrix_books_core::policy::Action::Administer)?)
}

/// Something about the folders on this computer that stands in the way, in words for the owner.
pub(crate) fn refused(why: String) -> ApiError {
    ApiError(StoreError::Conflict(why))
}

fn folder_json(folder: &Folder) -> Value {
    json!({
        "path": folder.dir.display().to_string(),
        "synced_by": crate::folder::synced_by(&folder.dir),
        "desktop": folder.shell.is_some(),
        "backup": folder.backup.status(),
    })
}

async fn folder_status(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>) -> ApiResult<Value> {
    owner_only(&actor)?;
    Ok(Json(folder_json(&folder)))
}

fn port_json(folder: &Folder) -> Value {
    json!({
        "port": folder.port,
        "chosen": crate::port::saved(&folder.dir),
        "usual": crate::port::DEFAULT_PORT,
        "desktop": folder.shell.is_some(),
        "bridge": bridge_command(folder),
    })
}

/// How a program that starts local MCP servers is to start the bridge to these books.
fn bridge_command(folder: &Folder) -> Option<Value> {
    let program = std::env::current_exe().ok()?;
    let dir = folder.dir.to_string_lossy();
    let args = if folder.shell.is_some() { json!(["mcp", dir]) } else { json!(["--data-dir", dir, "mcp"]) };
    Some(json!({ "command": program.to_string_lossy(), "args": args }))
}

async fn port_status(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>) -> ApiResult<Value> {
    owner_only(&actor)?;
    Ok(Json(port_json(&folder)))
}

#[derive(Deserialize)]
struct PortBody {
    port: u16,
}

/// Chooses the port. The desktop app moves to it at once by starting again; a server does the next time it is started.
async fn port_set(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Json(body): Json<PortBody>) -> ApiResult<Value> {
    owner_only(&actor)?;
    crate::port::allowed(body.port).map_err(|e| refused(e.to_string()))?;
    let moving = body.port != folder.port;
    if moving {
        crate::port::listen(([127, 0, 0, 1], body.port).into()).await.map_err(|e| refused(e.to_string()))?;
        if folder.shell.is_some() && store.run_in_progress().await? {
            return Err(refused("A job is running, and changing the port restarts Skutrix Books. Wait for the job to finish or stop it first.".into()));
        }
    }
    crate::port::save(&folder.dir, body.port).map_err(|e| refused(format!("the port could not be saved: {e}")))?;
    if let Some(shell) = folder.shell.as_ref().filter(|_| moving) {
        shell.restart();
    }
    Ok(Json(port_json(&folder)))
}

pub(crate) fn shell_of(folder: &Folder) -> Result<Arc<dyn crate::folder::Shell>, ApiError> {
    folder.shell.clone().ok_or_else(|| refused("this is available in the desktop app only".into()))
}

/// Runs something that waits for the person at the computer.
pub(crate) async fn ask<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| refused(format!("the window could not be shown: {e}")))
}

async fn folder_open_other(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>) -> ApiResult<Value> {
    owner_only(&actor)?;
    let shell = shell_of(&folder)?;
    Ok(Json(json!({ "opening": ask(move || shell.open_other_books()).await? })))
}

async fn folder_choose(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>) -> ApiResult<Value> {
    owner_only(&actor)?;
    let shell = shell_of(&folder)?;
    let chosen = ask(move || shell.choose_folder("Choose where to keep the backup", None)).await?;
    Ok(Json(json!({ "path": chosen.map(|p| p.display().to_string()) })))
}

#[derive(Deserialize)]
struct RevealBody {
    /// `books`, `backup`, `licences`, or `export` for the folder the last one was saved in.
    what: String,
}

async fn folder_reveal(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Json(body): Json<RevealBody>) -> ApiResult<Value> {
    owner_only(&actor)?;
    let shell = shell_of(&folder)?;
    let path = match body.what.as_str() {
        "books" => folder.dir.clone(),
        "backup" => folder.backup.path().ok_or_else(|| refused("no backup folder is set".into()))?,
        "export" => folder.last_export.lock().unwrap().as_ref().and_then(|p| p.parent()).map(Into::into).ok_or_else(|| refused("nothing has been exported yet".into()))?,
        "licences" => shell.licences().ok_or_else(|| refused("this copy came without the licences".into()))?,
        other => return Err(invalid(format!("unknown folder {other:?}"))),
    };
    ask(move || shell.reveal(&path)).await?.map_err(refused)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct BackupBody {
    /// The folder to back up to. Null stops backing up.
    folder: Option<String>,
}

async fn backup_set(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Json(body): Json<BackupBody>) -> ApiResult<Value> {
    owner_only(&actor)?;
    let to = body.folder.map(|f| f.trim().to_string()).filter(|f| !f.is_empty()).map(std::path::PathBuf::from);
    let start = to.is_some();
    folder.backup.set_folder(to).await.map_err(refused)?;
    if start {
        folder.backup.run(&store).await.map_err(refused)?;
    }
    Ok(Json(folder_json(&folder)))
}

async fn backup_run(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>) -> ApiResult<Value> {
    owner_only(&actor)?;
    folder.backup.run(&store).await.map_err(refused)?;
    Ok(Json(folder_json(&folder)))
}

fn update_json(folder: &Folder, updates: &Updates) -> Value {
    let shell = folder.shell.as_ref();
    let mut status = serde_json::to_value(updates.status()).expect("the status serializes");
    status["desktop"] = json!(shell.is_some());
    status["installs"] = json!(shell.is_some_and(|s| s.can_update()) && updates.offer().is_some_and(|o| o.manifest.is_some()));
    status
}

async fn update_status(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Extension(updates): Extension<Updates>) -> ApiResult<Value> {
    owner_only(&actor)?;
    Ok(Json(update_json(&folder, &updates)))
}

#[derive(Deserialize)]
struct UpdateBody {
    automatic: bool,
    betas: bool,
}

async fn update_settings(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Extension(updates): Extension<Updates>, Json(body): Json<UpdateBody>) -> ApiResult<Value> {
    owner_only(&actor)?;
    updates.set(body.automatic, body.betas).map_err(|e| refused(format!("the choice could not be saved: {e}")))?;
    Ok(Json(update_json(&folder, &updates)))
}

async fn update_check(Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Extension(updates): Extension<Updates>) -> ApiResult<Value> {
    owner_only(&actor)?;
    shell_of(&folder)?;
    updates.check().await;
    Ok(Json(update_json(&folder, &updates)))
}

/// Downloads the newer version, copies the database, and hands over to the installer. The app then ends and starts again.
async fn update_install(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Extension(updates): Extension<Updates>) -> ApiResult<Value> {
    owner_only(&actor)?;
    let shell = shell_of(&folder)?;
    let _one = updates.installing.try_lock().map_err(|_| refused("The update is already being downloaded.".into()))?;
    let offer = updates.offer().ok_or_else(|| refused("There is no newer version to install.".into()))?;
    let manifest = offer.manifest.filter(|_| shell.can_update()).ok_or_else(|| refused("This version cannot be installed from here. Download it from its page.".into()))?;
    let working = || refused("An assistant is working, and updating restarts Skutrix Books. Wait for the job to finish or stop it first.".into());
    if store.run_in_progress().await? {
        return Err(working());
    }
    let version = offer.version.clone();
    let install = ask(move || shell.fetch_update(&manifest, &version)).await?.map_err(refused)?;
    // A job may have started during the download.
    if store.run_in_progress().await? {
        return Err(working());
    }
    crate::updates::keep_copy(&store, &folder.dir).await.map_err(|e| refused(format!("Nothing was updated, because the books could not be copied first: {e}")))?;
    install();
    Ok(Json(json!({ "installing": offer.version })))
}

#[derive(Deserialize)]
struct ExportQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    /// All the books hold, whatever `from` and `to` say.
    #[serde(default)]
    everything: bool,
    /// Leave the supporting files out with `false`.
    files: Option<bool>,
}

async fn export_preview(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Query(q): Query<ExportQuery>) -> ApiResult<Value> {
    owner_only(&actor)?;
    ok(store.export_books(company, q.from, q.to, q.everything).await?.summary())
}

/// Asks where to save the export and under what name, and saves it there. `path` is null when the owner changes their mind.
async fn export_save(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Path(company): Path<i64>, Query(q): Query<ExportQuery>) -> ApiResult<Value> {
    owner_only(&actor)?;
    let shell = shell_of(&folder)?;
    let books = store.export_books(company, q.from, q.to, q.everything).await?;
    let name = format!("{}.zip", crate::export::name(&books));
    let Some(path) = ask(move || shell.choose_file("Save the export", &name)).await? else { return Ok(Json(json!({ "path": null }))) };
    let file = crate::export::build(&store, books, q.files.unwrap_or(true)).await?;
    let to = path.clone();
    ask(move || crate::export::save(file, &to)).await?.map_err(|e| refused(format!("the export could not be saved to {}: {e}", path.display())))?;
    let shown = path.display().to_string();
    *folder.last_export.lock().unwrap() = Some(path);
    Ok(Json(json!({ "path": shown })))
}

async fn export_books(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Query(q): Query<ExportQuery>) -> Result<Response, ApiError> {
    use axum::http::header;
    owner_only(&actor)?;
    let books = store.export_books(company, q.from, q.to, q.everything).await?;
    let file = crate::export::build(&store, books, q.files.unwrap_or(true)).await?;
    let size = file.metadata().map_or(0, |m| m.len());
    let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(file)));
    Ok(([(header::CONTENT_TYPE, "application/zip".to_string()), (header::CONTENT_LENGTH, size.to_string()), (header::CACHE_CONTROL, "no-store".to_string())], body).into_response())
}
