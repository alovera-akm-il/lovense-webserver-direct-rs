//! The HTTP API (docs/API.md): JSON under `/api/v1`, a live event stream, and the page. The page is just another client.

use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State},
    http::{HeaderValue, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, patch, post, put},
};
use futures_util::{Stream, StreamExt, stream};
use rust_embed::RustEmbed;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio_stream::wrappers::BroadcastStream;

use crate::{
    app::App,
    engine::Jump,
    error::ApiError,
    hold::HoldKind,
    model::{Item, Mode, Model},
    store::Kind,
    upload::MAX_UPLOAD,
};

/// The page. In a debug build these are read from `web/` on every request, so edits show on reload; a release build bakes them in.
#[derive(RustEmbed)]
#[folder = "web/"]
#[exclude = "README.md"]
struct Assets;

type S = State<Arc<App>>;
type R = Result<Json<Value>, ApiError>;

/// A JSON body, with errors in the API's own shape.
struct J<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for J<T> {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        // the content type is not insisted on: scripts using curl -d forget it, and the body is JSON either way
        let bytes = Bytes::from_request(req, state).await.map_err(|e| ApiError::bad_request(e.body_text()))?;
        serde_json::from_slice(&bytes).map(J).map_err(|e| ApiError::bad_request(format!("the body is not the JSON expected here: {e}")))
    }
}

pub fn router(app: Arc<App>) -> Router {
    let api = Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/state", get(state))
        .route("/events", get(events))
        .route("/toys", get(list_toys).post(add_toy))
        .route("/toys/scan", get(scan_get).post(scan_post))
        .route("/toys/{id}", get(get_toy).patch(patch_toy).delete(forget_toy))
        .route("/toys/{id}/connect", post(connect))
        .route("/toys/{id}/disconnect", post(disconnect))
        .route("/toys/{id}/switched-off", post(switched_off))
        .route("/toys/{id}/base", put(set_base))
        .route("/toys/{id}/run", post(run))
        .route("/toys/{id}/stop", post(stop_toy))
        .route("/stop", post(stop_all))
        .route("/placements", get(placements).patch(patch_placements))
        .route("/holds", post(press_holds))
        .route("/holds/end", post(end_holds))
        .route("/holds/settings", get(hold_settings).patch(patch_hold_settings))
        .route("/toys/{id}/holds", post(press_hold))
        .route("/toys/{id}/holds/end", post(end_hold))
        .route("/toys/{id}/playlist", get(get_playlist).put(put_playlist))
        .route("/toys/{id}/playlist/mode", put(set_mode))
        .route("/toys/{id}/playlist/items", post(add_item))
        .route("/toys/{id}/playlist/items/{index}", patch(patch_item).delete(delete_item))
        .route("/toys/{id}/playlist/move", post(move_item))
        .route("/toys/{id}/playlist/play", post(play))
        .route("/toys/{id}/playlist/pause", post(pause))
        .route("/toys/{id}/playlist/next", post(next))
        .route("/toys/{id}/playlist/prev", post(prev))
        .route("/toys/{id}/playlist/jump", post(jump))
        .route("/toys/{id}/playlist/save", post(save_playlist))
        .route("/session", get(get_session).put(put_session))
        .route("/session/start", post(session_start))
        .route("/session/pause", post(session_pause))
        .route("/session/stop", post(stop_all))
        .route("/session/save", post(save_session))
        .route("/library/{kind}", get(lib_list))
        .route("/library/{kind}/import", post(lib_import).layer(DefaultBodyLimit::max(MAX_UPLOAD * 4)))
        .route("/library/{kind}/{slug}", get(lib_get).put(lib_put).delete(lib_delete))
        .route("/library/playlists/{slug}/load", post(load_playlist))
        .route("/library/sessions/{slug}/load", post(load_session))
        .route("/settings", get(get_settings).patch(patch_settings))
        .route("/paths", get(paths))
        .fallback(|| async { ApiError::not_found("no such API route") })
        .method_not_allowed_fallback(|| async { ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", "that method is not allowed here") })
        .layer(middleware::from_fn_with_state(app.clone(), auth));
    Router::new().nest("/api/v1", api).fallback(page).with_state(app)
}

/// With a token set, every API call but `/health` must send it.
async fn auth(State(app): S, req: Request, next: Next) -> Response {
    if let Some(token) = app.token() {
        let ok = req.uri().path().ends_with("/health")
            || req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).is_some_and(|t| same(t.as_bytes(), token.as_bytes()));
        if !ok {
            let mut r = ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", "send the token as 'Authorization: Bearer <token>'").into_response();
            r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            return r;
        }
    }
    next.run(req).await
}

/// Compares in time that does not depend on where the first difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn page(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path) {
        Some(f) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            ([(header::CONTENT_TYPE, mime.to_string()), (header::CACHE_CONTROL, "no-cache".to_string())], f.data.into_owned()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ---- reading ----

async fn root() -> R {
    Ok(Json(json!({"apiVersion": 1, "program": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION")})))
}
async fn health() -> R {
    Ok(Json(json!({"ok": true})))
}
async fn state(State(app): S) -> R {
    Ok(Json(app.state()))
}

/// Server-Sent Events: the whole state first, then `state`, `tick` and `notice` messages.
async fn events(State(app): S) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = app.events.subscribe();
    let first = Event::default().event("state").data(app.state().to_string());
    let a2 = app.clone();
    let live = BroadcastStream::new(rx).map(move |r| {
        Ok(match r {
            Ok(e) => Event::default().event(e.name).data(e.data),
            // fell behind: start again from the whole state
            Err(_) => Event::default().event("state").data(a2.state().to_string()),
        })
    });
    Sse::new(stream::once(async move { Ok(first) }).chain(live)).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("ping"))
}

// ---- toys ----

async fn list_toys(State(app): S) -> R {
    Ok(Json(app.toys_json()))
}
async fn get_toy(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.toy_json(&id)?))
}

#[derive(Deserialize)]
struct ScanReq {
    secs: Option<f32>,
}
async fn scan_post(State(app): S, body: Bytes) -> R {
    let secs = if body.iter().all(u8::is_ascii_whitespace) { None } else { serde_json::from_slice::<ScanReq>(&body).map_err(|e| ApiError::bad_request(e.to_string()))?.secs };
    Ok(Json(app.scan(secs.unwrap_or(8.0)).await?))
}
async fn scan_get(State(app): S) -> R {
    Ok(Json(app.scan_json()))
}

#[derive(Deserialize)]
struct AddToy {
    address: String,
    name: String,
    model: Option<Model>,
}
async fn add_toy(State(app): S, J(b): J<AddToy>) -> R {
    Ok(Json(app.add_toy(&b.address, &b.name, b.model)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchToy {
    name: Option<String>,
    max_level: Option<u8>,
    auto_connect: Option<bool>,
    placement: Option<String>,
    resume: Option<crate::app::ResumePatch>,
}
async fn patch_toy(State(app): S, Path(id): Path<String>, J(b): J<PatchToy>) -> R {
    Ok(Json(app.patch_toy(&id, b.name, b.max_level, b.auto_connect, b.placement, b.resume)?))
}
async fn forget_toy(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.forget_toy(&id)?))
}
async fn connect(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.connect(&id).await?))
}
async fn disconnect(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.disconnect(&id).await?))
}
async fn switched_off(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.switched_off(&id)?))
}

// ---- levels ----

/// One number for every motor, or one for each.
#[derive(Deserialize)]
#[serde(untagged)]
enum Levels {
    One(u32),
    Many(Vec<u32>),
}
impl Levels {
    fn vec(&self) -> Vec<u8> {
        match self {
            Levels::One(n) => vec![(*n).min(255) as u8],
            Levels::Many(v) => v.iter().map(|n| (*n).min(255) as u8).collect(),
        }
    }
}
#[derive(Deserialize)]
struct BaseReq {
    levels: Levels,
}
async fn set_base(State(app): S, Path(id): Path<String>, J(b): J<BaseReq>) -> R {
    Ok(Json(app.set_base(&id, &b.levels.vec())?))
}
#[derive(Deserialize)]
struct RunReq {
    levels: Levels,
    secs: u32,
}
async fn run(State(app): S, Path(id): Path<String>, J(b): J<RunReq>) -> R {
    Ok(Json(app.run_toy(&id, &b.levels.vec(), b.secs)?))
}
async fn stop_toy(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.stop_toy(&id).await?))
}
async fn stop_all(State(app): S) -> R {
    Ok(Json(app.stop_all().await))
}

// ---- placements ----

async fn placements(State(app): S) -> R {
    Ok(Json(app.placements_json()))
}
async fn patch_placements(State(app): S, J(b): J<Value>) -> R {
    Ok(Json(app.patch_placements(b)?))
}

// ---- Backoff, Defer and Cooldown ----

#[derive(Deserialize)]
struct HoldReq {
    kind: HoldKind,
}
async fn press_holds(State(app): S, J(b): J<HoldReq>) -> R {
    Ok(Json(app.press_hold(b.kind, None)?))
}
async fn press_hold(State(app): S, Path(id): Path<String>, J(b): J<HoldReq>) -> R {
    Ok(Json(app.press_hold(b.kind, Some(&id))?))
}
async fn end_holds(State(app): S) -> R {
    Ok(Json(app.end_holds(None)?))
}
async fn end_hold(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.end_holds(Some(&id))?))
}
async fn hold_settings(State(app): S) -> R {
    Ok(Json(app.hold_settings_json()))
}
async fn patch_hold_settings(State(app): S, J(b): J<Value>) -> R {
    Ok(Json(app.patch_hold_settings(b)?))
}

// ---- playlists ----

async fn get_playlist(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.playlist_json(&id)?))
}
#[derive(Deserialize)]
struct PlaylistReq {
    #[serde(default)]
    mode: Mode,
    items: Vec<Item>,
}
async fn put_playlist(State(app): S, Path(id): Path<String>, J(b): J<PlaylistReq>) -> R {
    Ok(Json(app.put_playlist(&id, b.mode, b.items)?))
}
#[derive(Deserialize)]
struct ModeReq {
    mode: Mode,
}
async fn set_mode(State(app): S, Path(id): Path<String>, J(b): J<ModeReq>) -> R {
    Ok(Json(app.set_mode(&id, b.mode)?))
}
async fn add_item(State(app): S, Path(id): Path<String>, J(b): J<Item>) -> R {
    Ok(Json(app.add_item(&id, b)?))
}
#[derive(Deserialize)]
struct PatchItem {
    dur: Option<u32>,
    level: Option<i32>,
}
async fn patch_item(State(app): S, Path((id, i)): Path<(String, usize)>, J(b): J<PatchItem>) -> R {
    Ok(Json(app.patch_item(&id, i, b.dur, b.level)?))
}
async fn delete_item(State(app): S, Path((id, i)): Path<(String, usize)>) -> R {
    Ok(Json(app.delete_item(&id, i)?))
}
#[derive(Deserialize)]
struct MoveReq {
    from: usize,
    to: usize,
}
async fn move_item(State(app): S, Path(id): Path<String>, J(b): J<MoveReq>) -> R {
    Ok(Json(app.move_item(&id, b.from, b.to)?))
}
async fn play(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.play(&id)?))
}
async fn pause(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.pause(&id)?))
}
async fn next(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.jump(&id, Jump::Next)?))
}
async fn prev(State(app): S, Path(id): Path<String>) -> R {
    Ok(Json(app.jump(&id, Jump::Prev)?))
}
#[derive(Deserialize)]
struct JumpReq {
    index: usize,
}
async fn jump(State(app): S, Path(id): Path<String>, J(b): J<JumpReq>) -> R {
    Ok(Json(app.jump(&id, Jump::To(b.index))?))
}
#[derive(Deserialize)]
struct SaveReq {
    name: String,
    #[serde(default)]
    replace: bool,
}
async fn save_playlist(State(app): S, Path(id): Path<String>, J(b): J<SaveReq>) -> R {
    Ok(Json(app.save_playlist(&id, &b.name, b.replace)?))
}

// ---- session ----

async fn get_session(State(app): S) -> R {
    Ok(Json(app.session_json()))
}
#[derive(Deserialize)]
struct LengthReq {
    length: u32,
}
async fn put_session(State(app): S, J(b): J<LengthReq>) -> R {
    Ok(Json(app.set_length(b.length)?))
}
async fn session_start(State(app): S) -> R {
    Ok(Json(app.start_session()?))
}
async fn session_pause(State(app): S) -> R {
    Ok(Json(app.pause_session()))
}
async fn save_session(State(app): S, J(b): J<SaveReq>) -> R {
    Ok(Json(app.save_session(&b.name, b.replace)?))
}

// ---- library ----

fn kind(s: &str) -> Result<Kind, ApiError> {
    Kind::parse(s).ok_or_else(|| ApiError::not_found(format!("there is no '{s}' in the library (waveforms, patterns, playlists, sessions)")))
}
async fn lib_list(State(app): S, Path(k): Path<String>) -> R {
    Ok(Json(app.list_library(kind(&k)?)))
}
async fn lib_get(State(app): S, Path((k, slug)): Path<(String, String)>) -> R {
    Ok(Json(app.get_library(kind(&k)?, &slug)?))
}
async fn lib_put(State(app): S, Path((k, slug)): Path<(String, String)>, J(b): J<Value>) -> R {
    Ok(Json(app.put_library(kind(&k)?, &slug, b)?))
}
async fn lib_delete(State(app): S, Path((k, slug)): Path<(String, String)>) -> R {
    Ok(Json(app.delete_library(kind(&k)?, &slug)?))
}
#[derive(Deserialize)]
struct ImportQ {
    format: String,
    name: Option<String>,
    #[serde(default)]
    replace: Option<String>,
}
async fn lib_import(State(app): S, Path(k): Path<String>, Query(q): Query<ImportQ>, body: Bytes) -> R {
    let replace = matches!(q.replace.as_deref(), Some("1" | "true"));
    Ok(Json(app.import(kind(&k)?, &q.format, q.name.as_deref(), replace, &body)?))
}
#[derive(Deserialize)]
struct LoadQ {
    toy: String,
}
async fn load_playlist(State(app): S, Path(slug): Path<String>, Query(q): Query<LoadQ>) -> R {
    Ok(Json(app.load_playlist(&slug, &q.toy)?))
}
async fn load_session(State(app): S, Path(slug): Path<String>) -> R {
    Ok(Json(app.load_session(&slug)?))
}

// ---- settings ----

async fn get_settings(State(app): S) -> R {
    Ok(Json(app.settings_json()))
}
async fn patch_settings(State(app): S, J(b): J<Value>) -> R {
    Ok(Json(app.patch_settings(b)?))
}
async fn paths(State(app): S) -> R {
    Ok(Json(app.paths_json()))
}
