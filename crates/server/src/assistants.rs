//! What the window needs to work beside an assistant: the CLIs there are, the chat in a terminal, the stream of
//! changes, and the questions assistants ask.

use std::convert::Infallible;
use std::sync::Arc;

use skutrix_books_core::policy::{ensure, Action};
use skutrix_books_core::{Actor, CoreError, Role};
use skutrix_books_harness::{cli_status, Chat, ChatStatus, CliStatus};
use skutrix_books_store::{ProviderPatch, ProviderSetting, StoreError, UI_TOKEN_LABEL};
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::{ok, ApiError, ApiResult, App};
use crate::live::{Live, View};

/// The chat, unless the server is open to other computers: a terminal is not something to offer them.
#[derive(Clone)]
pub struct AppChat(pub Option<Arc<Chat>>);

pub fn router() -> Router<App> {
    Router::new()
        .route("/events", get(events))
        .route("/view", post(set_view))
        .route("/questions", get(questions))
        .route("/questions/{id}/answer", post(answer))
        .route("/providers", get(providers))
        .route("/providers/{key}", post(set_provider))
        .route("/chat", get(chat_status))
        .route("/chat/start", post(chat_start))
        .route("/chat/output", get(chat_output))
        .route("/chat/input", post(chat_input))
        .route("/chat/size", post(chat_size))
        .route("/chat/stop", post(chat_stop))
}

fn refuse(message: impl Into<String>) -> ApiError {
    StoreError::Conflict(message.into()).into()
}

/// The terminal is for the app's own window alone. Another token, whatever its role, does not reach it.
fn terminal(actor: &Actor, chat: AppChat) -> Result<Arc<Chat>, ApiError> {
    if actor.role != Role::Human || actor.label != UI_TOKEN_LABEL {
        return Err(CoreError::Forbidden("the chat can only be used from the app's window".into()).into());
    }
    chat.0.ok_or_else(|| refuse("The chat is off while this server is open to other computers."))
}

fn chat_error(err: anyhow::Error) -> ApiError {
    refuse(format!("{err:#}"))
}

fn stream(body: impl futures_util::Stream<Item = Result<Bytes, Infallible>> + Send + 'static, media_type: &str) -> Response {
    Response::builder().header("Content-Type", media_type).header("Cache-Control", "no-store").body(Body::from_stream(body)).expect("the headers are valid")
}

/// One JSON object a line, for as long as the window is open.
async fn events(Extension(actor): Extension<Actor>, Extension(live): Extension<Live>) -> Result<Response, ApiError> {
    ensure(&actor, Action::Administer)?;
    let lines = futures_util::stream::unfold(live.listen(), |mut listener| async move {
        // An empty line now and then shows a window that has gone away, which would otherwise count as open.
        let line = match tokio::time::timeout(std::time::Duration::from_secs(20), listener.next()).await {
            Ok(event) => serde_json::to_string(&event?).expect("an event serializes"),
            Err(_) => String::new(),
        };
        Some((Ok(Bytes::from(line + "\n")), listener))
    });
    Ok(stream(lines, "application/x-ndjson"))
}

async fn set_view(Extension(actor): Extension<Actor>, Extension(live): Extension<Live>, Json(view): Json<View>) -> ApiResult<Value> {
    ensure(&actor, Action::Administer)?;
    live.set_view(view);
    ok(json!({}))
}

async fn questions(Extension(actor): Extension<Actor>, Extension(live): Extension<Live>) -> ApiResult<Value> {
    ensure(&actor, Action::Administer)?;
    ok(live.open_asks().await?)
}

#[derive(Deserialize)]
struct Answer {
    /// Absent when the owner closes the question.
    answer: Option<String>,
}

async fn answer(Extension(actor): Extension<Actor>, Extension(live): Extension<Live>, Path(id): Path<u64>, Json(body): Json<Answer>) -> ApiResult<Value> {
    ensure(&actor, Action::Administer)?;
    live.answer(id, body.answer)?;
    ok(json!({}))
}

#[derive(Serialize)]
struct Provider {
    key: String,
    name: String,
    can_chat: bool,
    can_browse: bool,
    install_url: String,
    /// Whether a chat, too, is charged to an API key found on this computer.
    key_for_chats: bool,
    models: Vec<String>,
    efforts: Vec<String>,
    key_variable: String,
    setting: ProviderSetting,
    status: CliStatus,
}

async fn describe(store: &App, chat: &Chat, key: &str) -> Result<Provider, ApiError> {
    let spec = chat.clis().get(key).ok_or_else(|| StoreError::NotFound(format!("assistant {key:?}")))?;
    let setting = store.provider_setting(key).await?;
    let mut status = cli_status(spec, &setting).await;
    let models = std::mem::take(&mut status.models);
    Ok(Provider {
        key: key.into(),
        name: spec.name.clone(),
        can_chat: !spec.chat_args.is_empty(),
        can_browse: !spec.browser_args.is_empty(),
        install_url: spec.install_url.clone(),
        key_for_chats: spec.key_for_chats,
        models: if models.is_empty() { spec.models.clone() } else { models },
        efforts: spec.efforts.clone(),
        key_variable: spec.key_vars.first().cloned().unwrap_or_default(),
        status,
        setting,
    })
}

async fn providers(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>) -> ApiResult<Value> {
    let chat = terminal(&actor, chat)?;
    ok(futures_util::future::try_join_all(chat.clis().keys().map(|key| describe(&store, &chat, key))).await?)
}

async fn set_provider(State(store): State<App>, Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>, Path(key): Path<String>, Json(patch): Json<ProviderPatch>) -> ApiResult<Value> {
    let chat = terminal(&actor, chat)?;
    if !chat.clis().contains_key(&key) {
        return Err(StoreError::NotFound(format!("assistant {key:?}")).into());
    }
    store.update_provider_setting(&actor, &key, patch).await?;
    ok(describe(&store, &chat, &key).await?)
}

async fn chat_status(Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>) -> Result<Json<ChatStatus>, ApiError> {
    Ok(Json(terminal(&actor, chat)?.status()))
}

#[derive(Deserialize)]
struct Start {
    cli: String,
    #[serde(default)]
    resume: bool,
    cols: u16,
    rows: u16,
}

async fn chat_start(Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>, Json(body): Json<Start>) -> Result<Json<ChatStatus>, ApiError> {
    Ok(Json(terminal(&actor, chat)?.start(&body.cli, body.resume, body.cols, body.rows).await.map_err(chat_error)?))
}

#[derive(Deserialize)]
struct From {
    from: u64,
}

async fn chat_output(Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>, Query(q): Query<From>) -> Result<Response, ApiError> {
    let reader = terminal(&actor, chat)?.read(q.from).map_err(chat_error)?;
    let pieces = futures_util::stream::unfold(reader, |mut reader| async move { reader.next().await.map(|piece| (Ok(Bytes::from(piece)), reader)) });
    Ok(stream(pieces, "application/octet-stream"))
}

async fn chat_input(Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>, body: Bytes) -> ApiResult<Value> {
    terminal(&actor, chat)?.write(body.to_vec()).await.map_err(chat_error)?;
    ok(json!({}))
}

#[derive(Deserialize)]
struct Size {
    cols: u16,
    rows: u16,
}

async fn chat_size(Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>, Json(size): Json<Size>) -> ApiResult<Value> {
    terminal(&actor, chat)?.resize(size.cols, size.rows).map_err(chat_error)?;
    ok(json!({}))
}

async fn chat_stop(Extension(actor): Extension<Actor>, Extension(chat): Extension<AppChat>) -> Result<Json<ChatStatus>, ApiError> {
    Ok(Json(terminal(&actor, chat)?.stop().await.map_err(chat_error)?))
}
