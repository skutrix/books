//! Customers, invoices and who owes what, for the UI. The PDF is drawn here and kept with the invoice, so that every
//! copy of an issued invoice is the same file.

use skutrix_books_core::invoices::ONE;
use skutrix_books_core::Actor;
use skutrix_books_store::{BillTo, CreditNoteDraft, CreditUse, CustomerDraft, InvoiceDraft, InvoiceSettings, Paper, PaperLine, PaperOf, PaymentChange, PaymentDraft, ProductDraft, RefundDraft, Store, TaxRateDraft};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{ask, file_answer, invalid, ok, owner_only, refused, shell_of, ApiError, ApiResult, App, RegisterQuery};
use crate::connectors::Connections;
use crate::folder::Folder;
use crate::invoicepdf;

pub fn router() -> Router<App> {
    Router::new()
        .route("/companies/{company}/customers", get(customers).post(add_customer))
        .route("/companies/{company}/customers/{id}", get(customer).post(update_customer))
        .route("/companies/{company}/customers/{id}/use-credit", post(use_credit))
        .route("/companies/{company}/customers/{id}/refund", post(refund))
        .route("/companies/{company}/products", get(products).post(add_product))
        .route("/companies/{company}/products/{id}", post(update_product))
        .route("/companies/{company}/tax-rates", get(tax_rates).post(add_tax_rate))
        .route("/companies/{company}/tax-rates/{id}", post(update_tax_rate))
        .route("/companies/{company}/invoice-setup", get(setup).post(set_setup))
        .route("/companies/{company}/invoice-setup/sample", post(sample))
        .route("/companies/{company}/invoice-logos", post(add_logo).layer(DefaultBodyLimit::max(4 * 1024 * 1024)))
        .route("/companies/{company}/invoice-logos/{id}", get(logo))
        .route("/companies/{company}/owed", get(owed))
        .route("/companies/{company}/invoices", get(invoices).post(add_invoice))
        .route("/companies/{company}/invoices/page", get(invoice_list))
        .route("/companies/{company}/invoices/try", post(try_invoice))
        .route("/companies/{company}/invoices/{id}", get(invoice).post(update_invoice))
        .route("/companies/{company}/invoices/{id}/delete", post(delete_draft))
        .route("/companies/{company}/invoices/{id}/issue", post(issue))
        .route("/companies/{company}/invoices/{id}/pay-link", post(make_pay_link))
        .route("/companies/{company}/invoices/{id}/void", post(void))
        .route("/companies/{company}/invoices/{id}/credit-notes", post(add_credit_note))
        .route("/companies/{company}/invoices/{id}/pdf", get(invoice_pdf))
        .route("/companies/{company}/invoices/{id}/pdf/save", post(save_invoice_pdf))
        .route("/companies/{company}/credit-notes/{id}/void", post(void_credit_note))
        .route("/companies/{company}/credit-notes/{id}/pdf", get(credit_note_pdf))
        .route("/companies/{company}/credit-notes/{id}/pdf/save", post(save_credit_note_pdf))
        .route("/companies/{company}/invoice-payments", post(record_payment))
        .route("/companies/{company}/invoice-payments/{id}", post(change_payment))
        .route("/companies/{company}/bank-transactions/{id}/invoices", get(invoices_for_deposit))
}

pub(crate) fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

async fn customers(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.customers(company).await?)
}

async fn customer(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(json!({
        "customer": store.customer(company, id).await?,
        "invoices": store.invoices(company, Some(id), today()).await?,
        "payments": store.customer_payments(company, id).await?,
    }))
}

async fn add_customer(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(draft): Json<CustomerDraft>) -> ApiResult<Value> {
    ok(store.add_customer(&actor, company, &draft).await?)
}

async fn update_customer(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(draft): Json<CustomerDraft>) -> ApiResult<Value> {
    ok(store.update_customer(&actor, company, id, &draft).await?)
}

async fn use_credit(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<CreditUse>) -> ApiResult<Value> {
    store.use_customer_credit(&actor, company, id, &body).await?;
    connections.close_links_soon(&store, company);
    ok(store.customer(company, id).await?)
}

async fn refund(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<RefundDraft>) -> ApiResult<Value> {
    store.refund_customer(&actor, company, id, &body).await?;
    ok(store.customer(company, id).await?)
}

async fn products(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.products(company).await?)
}

async fn add_product(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(draft): Json<ProductDraft>) -> ApiResult<Value> {
    ok(store.save_product(&actor, company, None, &draft).await?)
}

async fn update_product(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(draft): Json<ProductDraft>) -> ApiResult<Value> {
    ok(store.save_product(&actor, company, Some(id), &draft).await?)
}

async fn tax_rates(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.tax_rates(company).await?)
}

async fn add_tax_rate(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(draft): Json<TaxRateDraft>) -> ApiResult<Value> {
    ok(store.save_tax_rate(&actor, company, None, &draft).await?)
}

async fn update_tax_rate(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(draft): Json<TaxRateDraft>) -> ApiResult<Value> {
    ok(store.save_tax_rate(&actor, company, Some(id), &draft).await?)
}

async fn setup(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.invoice_setup(company).await?)
}

async fn set_setup(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(settings): Json<InvoiceSettings>) -> ApiResult<Value> {
    ok(store.set_invoice_settings(&actor, company, &settings).await?)
}

/// How an invoice would look with these settings, before they are saved.
async fn sample(State(store): State<App>, Path(company): Path<i64>, Json(settings): Json<InvoiceSettings>) -> Result<Response, ApiError> {
    let logo = match settings.logo_id {
        Some(id) => Some(store.invoice_logo(company, id).await?),
        None => None,
    };
    let day = today();
    let line = |description: &str, quantity: i64, price: i64| PaperLine { description: description.into(), quantity: Some(quantity * ONE), unit_price_cents: Some(price), amount_cents: quantity * price };
    let paper = Paper {
        number: Some(format!("{}{}", settings.prefix, settings.first_number)),
        credits: None,
        issue_date: day,
        due_date: Some(day + chrono::Duration::days(settings.terms_days.clamp(0, 365))),
        reference: String::new(),
        logo,
        bill_to: BillTo { name: "Your customer".into(), address: "1 Example Street\nSpringfield".into(), tax_id: String::new() },
        lines: vec![line("The first thing you sold", 2, 50_000), line("The second thing you sold", 1, 25_000)],
        net_cents: 125_000,
        taxes: Vec::new(),
        total_cents: 125_000,
        note: String::new(),
        pay_online: None,
        letterhead: settings.into(),
    };
    Ok(file_answer("Sample.pdf", "application/pdf".into(), "no-store", invoicepdf::render(&paper)?))
}

#[derive(Deserialize)]
struct LogoBody {
    content_base64: String,
}

async fn add_logo(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(body): Json<LogoBody>) -> ApiResult<Value> {
    use base64::Engine;
    owner_only(&actor)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(body.content_base64.trim()).map_err(|_| invalid("content_base64 is not valid base64"))?;
    invoicepdf::check_logo(&bytes)?;
    Ok(Json(json!({ "id": store.add_invoice_logo(&actor, company, &bytes).await? })))
}

async fn logo(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> Result<Response, ApiError> {
    let (media_type, bytes) = store.invoice_logo(company, id).await?;
    Ok(file_answer("logo", media_type, "private, max-age=3600", bytes))
}

async fn owed(State(store): State<App>, Path(company): Path<i64>) -> ApiResult<Value> {
    ok(store.owed(company, today()).await?)
}

async fn invoices(State(store): State<App>, Path(company): Path<i64>, Query(q): Query<InvoicesQuery>) -> ApiResult<Value> {
    ok(store.invoices(company, q.customer_id, today()).await?)
}

#[derive(Deserialize)]
struct ViewQuery {
    view: Option<String>,
}

async fn invoice_list(State(store): State<App>, Path(company): Path<i64>, Query(list): Query<ViewQuery>, Query(q): Query<RegisterQuery>) -> ApiResult<Value> {
    let (filter, limit) = q.filter();
    ok(store.invoice_list(company, list.view.as_deref().unwrap_or("all"), &filter, limit, today()).await?)
}

#[derive(Deserialize)]
struct InvoicesQuery {
    customer_id: Option<i64>,
}

async fn invoice(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.invoice(company, id, today()).await?)
}

async fn add_invoice(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(draft): Json<InvoiceDraft>) -> ApiResult<Value> {
    ok(store.save_invoice_draft(&actor, company, None, &draft, today()).await?)
}

async fn try_invoice(State(store): State<App>, Extension(actor): Extension<Actor>, Path(company): Path<i64>, Json(draft): Json<InvoiceDraft>) -> ApiResult<Value> {
    ok(store.try_invoice_draft(&actor, company, &draft, today()).await?)
}

async fn update_invoice(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>, Json(draft): Json<InvoiceDraft>) -> ApiResult<Value> {
    ok(store.save_invoice_draft(&actor, company, Some(id), &draft, today()).await?)
}

async fn delete_draft(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    store.delete_invoice_draft(&actor, company, id).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Default, Deserialize)]
struct IssueBody {
    /// Also make a link the customer can pay with.
    #[serde(default)]
    pay_link: bool,
}

async fn issue(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path((company, id)): Path<(i64, i64)>, body: Option<Json<IssueBody>>) -> ApiResult<Value> {
    owner_only(&actor)?;
    // An issued invoice cannot be changed, so whatever cannot be printed has to come up before.
    invoicepdf::render(&store.paper(company, PaperOf::Invoice(id)).await?)?;
    let issued = store.issue_invoice(&actor, company, id, today()).await?;
    // The invoice stands whether or not its link can be made. Without the link its PDF is not kept yet, so that a link
    // made on a second try is still on it.
    if body.is_some_and(|b| b.pay_link) && issued.invoice.owed_cents > 0 {
        if let Err(error) = connections.make_pay_link(&store, &actor, company, id).await {
            let mut answer = json!(issued);
            answer["pay_link_problem"] = json!(error.to_string());
            return Ok(Json(answer));
        }
    }
    keep(&store, &actor, company, PaperOf::Invoice(id)).await;
    ok(store.invoice(company, id, today()).await?)
}

async fn make_pay_link(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    connections.make_pay_link(&store, &actor, company, id).await?;
    keep(&store, &actor, company, PaperOf::Invoice(id)).await;
    ok(store.invoice(company, id, today()).await?)
}

#[derive(Deserialize)]
struct ReasonBody {
    #[serde(default)]
    reason: String,
}

async fn void(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<ReasonBody>) -> ApiResult<Value> {
    let page = store.void_invoice(&actor, company, id, &body.reason, today()).await?;
    connections.close_links_soon(&store, company);
    ok(page)
}

async fn add_credit_note(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path((company, id)): Path<(i64, i64)>, Json(draft): Json<CreditNoteDraft>) -> ApiResult<Value> {
    invoicepdf::check_text("the reason", &draft.reason)?;
    let page = store.issue_credit_note(&actor, company, id, &draft, today()).await?;
    connections.close_links_soon(&store, company);
    if let Some(note) = page.credit_notes.iter().max_by_key(|n| n.id) {
        keep(&store, &actor, company, PaperOf::CreditNote(note.id)).await;
    }
    ok(page)
}

async fn void_credit_note(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path((company, id)): Path<(i64, i64)>, Json(body): Json<ReasonBody>) -> ApiResult<Value> {
    let page = store.void_credit_note(&actor, company, id, &body.reason, today()).await?;
    connections.close_links_soon(&store, company);
    ok(page)
}

/// Keeps the PDF of what was issued a moment ago. If that fails, the invoice stands and the PDF is kept when it is first opened.
async fn keep(store: &Store, actor: &Actor, company: i64, of: PaperOf) {
    if let Err(ApiError(e)) = pdf(store, actor, company, of).await {
        tracing::warn!(error = %e, "the PDF of an invoice could not be kept yet");
    }
}

/// The PDF and its name: the kept file, or one drawn now.
pub(crate) async fn pdf(store: &Store, actor: &Actor, company: i64, of: PaperOf) -> Result<(String, Vec<u8>), ApiError> {
    let paper = store.paper(company, of).await?;
    let name = invoicepdf::filename(&paper);
    if let Some(kept) = store.invoice_file(company, of).await? {
        return Ok((name, kept));
    }
    let bytes = invoicepdf::render(&paper)?;
    if paper.number.is_some() && owner_only(actor).is_ok() {
        store.keep_invoice_file(actor, company, of, paper.pay_online.as_ref().map(|p| p.url.as_str()), &bytes).await?;
    }
    Ok((name, bytes))
}

async fn show_pdf(store: App, actor: Actor, company: i64, of: PaperOf) -> Result<Response, ApiError> {
    let (name, bytes) = pdf(&store, &actor, company, of).await?;
    Ok(file_answer(&name, "application/pdf".into(), "no-store", bytes))
}

/// Asks where to save the PDF and saves it there. `path` is null when the owner changes their mind.
async fn save_pdf(store: App, actor: Actor, folder: Folder, company: i64, of: PaperOf) -> ApiResult<Value> {
    owner_only(&actor)?;
    let shell = shell_of(&folder)?;
    let (name, bytes) = pdf(&store, &actor, company, of).await?;
    let Some(path) = ask(move || shell.choose_file("Save as PDF", &name)).await? else { return Ok(Json(json!({ "path": null }))) };
    let to = path.clone();
    ask(move || crate::export::save(&bytes[..], &to)).await?.map_err(|e| refused(format!("the PDF could not be saved to {}: {e}", path.display())))?;
    let shown = path.display().to_string();
    *folder.last_export.lock().unwrap() = Some(path);
    Ok(Json(json!({ "path": shown })))
}

async fn invoice_pdf(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> Result<Response, ApiError> {
    show_pdf(store, actor, company, PaperOf::Invoice(id)).await
}

async fn credit_note_pdf(State(store): State<App>, Extension(actor): Extension<Actor>, Path((company, id)): Path<(i64, i64)>) -> Result<Response, ApiError> {
    show_pdf(store, actor, company, PaperOf::CreditNote(id)).await
}

async fn save_invoice_pdf(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    save_pdf(store, actor, folder, company, PaperOf::Invoice(id)).await
}

async fn save_credit_note_pdf(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(folder): Extension<Folder>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    save_pdf(store, actor, folder, company, PaperOf::CreditNote(id)).await
}

async fn record_payment(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path(company): Path<i64>, Json(draft): Json<PaymentDraft>) -> ApiResult<Value> {
    store.record_invoice_payment(&actor, company, &draft).await?;
    connections.close_links_soon(&store, company);
    Ok(Json(json!({ "ok": true })))
}

async fn change_payment(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(connections): Extension<Connections>, Path((company, id)): Path<(i64, i64)>, Json(change): Json<PaymentChange>) -> ApiResult<Value> {
    store.change_invoice_payment(&actor, company, id, &change).await?;
    connections.close_links_soon(&store, company);
    Ok(Json(json!({ "ok": true })))
}

async fn invoices_for_deposit(State(store): State<App>, Path((company, id)): Path<(i64, i64)>) -> ApiResult<Value> {
    ok(store.invoices_for_deposit(company, id, today()).await?)
}
