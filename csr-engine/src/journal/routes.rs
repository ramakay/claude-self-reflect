//! The journal's route table.
//!
//! Security posture, restated where it is enforced:
//!
//! * Every read route is `GET`. The **only** mutating routes are
//!   `POST /dream/{id}/resolve` and `POST /dream/{id}/dismiss`
//!   (locked decision 4: resolve + dismiss from the UI, loopback only, every
//!   write logged with origin `journal_ui`). `no_other_mutating_route_exists`
//!   probes the whole surface to keep it that way.
//! * **No CORS header is ever set.** Not `Access-Control-Allow-Origin`, not
//!   `-Credentials`, not a preflight handler. A browser on this machine is
//!   the only intended client and it needs none of them.
//! * **Host gate, outside this table.** [`super::serve`] wraps this router in
//!   [`super::host_guard`], so every request, `GET` included, must name this
//!   server's own loopback address and bound port or it gets a 421 before any
//!   handler runs. That is the DNS-rebinding defence; the `Origin` check
//!   below cannot provide it, because a rebound page sends its own name in
//!   both `Origin` and `Host`.
//! * The two write routes enforce, in order and before any write:
//!   1. **same-origin** — `Sec-Fetch-Site` must be absent or `same-origin`,
//!      and `Origin`, when present, must match the request's own `Host`;
//!   2. a bounded body — `Content-Length` over [`MAX_FORM_BYTES`], or a body
//!      that exceeds it while streaming, is a **413**, read no further;
//!   3. a **per-render CSRF token** bound to the target id; a missing or
//!      wrong one is a **403**;
//!   4. the target id **validated against stored rows** — the write is
//!      performed against the row the feed returned, never against the path
//!      parameter.
//! * The `{id}` path parameter is compared against ids that came out of the
//!   feed. It is never interpolated into SQL, a path, or a command — an
//!   unknown id can only produce a 404.
//! * Responses carry `Content-Security-Policy: default-src 'none'` plus
//!   `nosniff`, `frame-ancestors 'none'` and `base-uri 'none'`. The pages
//!   ship no JavaScript and load no external asset. `form-action 'self'` is
//!   the one grant the write forms need; it still forbids posting anywhere
//!   but this origin.
//! * Feed queries run on `spawn_blocking`. The daemon hosts this server;
//!   a SQLite mutex must never be taken on a runtime thread.

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;

use super::render::{self, NoticeView};
use super::state::{self, JournalAction, JournalState, ResolveError};
use crate::storage::dream_items::DreamItem;

/// `default-src 'none'` is accurate, not aspirational: these documents load
/// nothing. `style-src 'unsafe-inline'` covers the single inlined `<style>`
/// block; there is no `script-src` grant because there is no script.
/// `form-action 'self'` is the minimum the resolve/dismiss forms need — it
/// permits posting to this origin and nowhere else.
const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; \
                   form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

/// Hard cap on a write request's body. The forms send two short fields; a
/// kilobyte is already generous, and anything larger is refused with 413
/// before it is parsed.
pub const MAX_FORM_BYTES: usize = 1024;

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    /// Decimal row offset. Anything else is a 400 — a broken link should be
    /// visible, not silently reset to page one.
    cursor: Option<String>,
    /// Page size. Kept as a string so a garbled value degrades to the
    /// default instead of producing an opaque extractor rejection: a page
    /// size is a display preference, not evidence.
    limit: Option<String>,
}

impl PageQuery {
    fn limit(&self) -> usize {
        state::clamp_limit(self.limit.as_deref().and_then(|v| v.trim().parse().ok()))
    }
}

/// Build the route table. Callers that must honour the kill switch use
/// [`super::router_if_enabled`] instead.
pub fn router(app_state: JournalState) -> Router {
    Router::new()
        .route("/", get(dreams_home))
        .route("/board", get(board))
        .route("/corrections", get(corrections))
        // axum 0.8 spells path parameters `{id}`, not `:id` (0.7 syntax).
        // The served URL is `/dream/<id>` either way.
        .route("/dream/{id}", get(detail))
        .route("/dream/{id}/resolve", post(resolve))
        .route("/dream/{id}/dismiss", post(dismiss))
        .route("/api/dreams", get(api_dreams))
        .route("/healthz", get(healthz))
        .fallback(not_found)
        .with_state(app_state)
}

fn secure(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, max-age=0"),
    );
    response
}

pub(super) fn html(status: StatusCode, body: String) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    secure(response)
}

/// Render a notice page. If even the notice template fails, fall back to a
/// plain-text body rather than panicking inside a daemon-hosted task.
fn notice(status: StatusCode, view: NoticeView) -> Response {
    match render::notice(&view) {
        Ok(body) => html(status, body),
        Err(error) => {
            tracing::warn!(%error, "journal notice template failed");
            let mut response = Response::new(Body::from(format!(
                "{}\n{}\n(notice template failed: {error})\n",
                view.heading, view.detail
            )));
            *response.status_mut() = status;
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            secure(response)
        }
    }
}

fn render_or_500(rendered: anyhow::Result<String>) -> Response {
    match rendered {
        Ok(body) => html(StatusCode::OK, body),
        Err(error) => {
            tracing::warn!(%error, "journal render failed");
            notice(
                StatusCode::INTERNAL_SERVER_ERROR,
                NoticeView::feed_error(&error.to_string()),
            )
        }
    }
}

type LoadedItems = (Vec<DreamItem>, Option<(String, String)>);

/// Load the per-item feed off the runtime. Errors are surfaced as strings so
/// both the HTML and JSON routes can report the real reason instead of an
/// empty page that would read as "nothing on record".
async fn load_items(app_state: &JournalState) -> Result<LoadedItems, String> {
    let feed = app_state.feed();
    let joined = tokio::task::spawn_blocking(move || (feed.load(), feed.last_pass())).await;
    match joined {
        Err(error) => Err(format!("feed task failed: {error}")),
        Ok((Err(error), _)) => Err(error.to_string()),
        Ok((Ok(items), last_pass)) => Ok((items, last_pass)),
    }
}

type LoadedBoard = (state::BoardFeed, Option<(String, String)>);

/// Load the cluster feed off the runtime.
async fn load_board(app_state: &JournalState) -> Result<LoadedBoard, String> {
    let feed = app_state.feed();
    let joined = tokio::task::spawn_blocking(move || (feed.load_board(), feed.last_pass())).await;
    match joined {
        Err(error) => Err(format!("feed task failed: {error}")),
        Ok((Err(error), _)) => Err(error.to_string()),
        Ok((Ok(board), last_pass)) => Ok((board, last_pass)),
    }
}

async fn dreams_home(State(app_state): State<JournalState>) -> Response {
    let now = Utc::now();
    let loaded = tokio::task::spawn_blocking(move || app_state.feed().load_week_dreams(now)).await;
    match loaded {
        Ok(Ok(dreams)) => render_or_500(render::dreams_home(&render::DreamsHomeView::from_week(
            dreams,
        ))),
        Ok(Err(error)) => notice(
            StatusCode::INTERNAL_SERVER_ERROR,
            NoticeView::feed_error(&error.to_string()),
        ),
        Err(error) => notice(
            StatusCode::INTERNAL_SERVER_ERROR,
            NoticeView::feed_error(&format!("week-dream task failed: {error}")),
        ),
    }
}

async fn board(State(app_state): State<JournalState>) -> Response {
    let (feed, last_pass) = match load_board(&app_state).await {
        Ok(loaded) => loaded,
        Err(reason) => {
            return notice(
                StatusCode::INTERNAL_SERVER_ERROR,
                NoticeView::feed_error(&reason),
            )
        }
    };
    let now = Utc::now();
    let built =
        tokio::task::spawn_blocking(move || state::build_board(&feed, last_pass, now)).await;
    match built {
        Ok(view) => render_or_500(render::board(&view)),
        Err(error) => notice(
            StatusCode::INTERNAL_SERVER_ERROR,
            NoticeView::feed_error(&format!("board projection failed: {error}")),
        ),
    }
}

async fn corrections(State(app_state): State<JournalState>) -> Response {
    let loaded = tokio::task::spawn_blocking(move || app_state.feed().load_corrections()).await;
    match loaded {
        Ok(Ok(events)) => render_or_500(render::corrections(&state::CorrectionsView::from_events(
            events,
        ))),
        Ok(Err(error)) => notice(
            StatusCode::INTERNAL_SERVER_ERROR,
            NoticeView::feed_error(&error.to_string()),
        ),
        Err(error) => notice(
            StatusCode::INTERNAL_SERVER_ERROR,
            NoticeView::feed_error(&format!("corrections task failed: {error}")),
        ),
    }
}

async fn detail(State(app_state): State<JournalState>, Path(id): Path<String>) -> Response {
    let (items, _) = match load_items(&app_state).await {
        Ok(loaded) => loaded,
        Err(reason) => {
            return notice(
                StatusCode::INTERNAL_SERVER_ERROR,
                NoticeView::feed_error(&reason),
            )
        }
    };
    // Validation against stored rows, not against a pattern: the id has to
    // BE one of the ids the feed just produced.
    let Some(item) = state::find_item(&items, &id).cloned() else {
        return notice(StatusCode::NOT_FOUND, NoticeView::unknown_dream(&id));
    };
    // The composer reads git blobs and SQLite; both are blocking, and the
    // daemon hosts this server. Nothing here invokes a model — the plan is
    // read from `dream_plans`, never proposed on a GET.
    let feed = app_state.feed();
    let composed = item.clone();
    let context = match tokio::task::spawn_blocking(move || feed.detail_context(&composed)).await {
        // A read FAILURE is a degraded page, never an empty one: rendering
        // "no request, no completion, no night thread on record" off a locked
        // database would be evidence manufactured from an error
        // (codex X4 finding 9).
        Ok(Ok(context)) => context,
        Ok(Err(error)) => {
            return notice(
                StatusCode::INTERNAL_SERVER_ERROR,
                NoticeView::detail_error(&item.item, &error.to_string()),
            )
        }
        Err(error) => {
            return notice(
                StatusCode::INTERNAL_SERVER_ERROR,
                NoticeView::detail_error(&item.item, &format!("detail task failed: {error}")),
            )
        }
    };
    let token = app_state.csrf().token(&item.id);
    render_or_500(render::detail(&state::build_detail(&item, &context, token)))
}

async fn api_dreams(
    State(app_state): State<JournalState>,
    Query(query): Query<PageQuery>,
) -> Response {
    let offset = match state::parse_cursor(query.cursor.as_deref()) {
        Ok(offset) => offset,
        Err(bad) => {
            let body = Json(serde_json::json!({ "error": bad.to_string() }));
            return secure((StatusCode::BAD_REQUEST, body).into_response());
        }
    };
    let (feed, _) = match load_board(&app_state).await {
        Ok(loaded) => loaded,
        Err(reason) => {
            let body = Json(serde_json::json!({ "error": reason }));
            return secure((StatusCode::INTERNAL_SERVER_ERROR, body).into_response());
        }
    };
    let limit = query.limit();
    let now = Utc::now();
    let built = tokio::task::spawn_blocking(move || {
        state::build_page(&state::ranked_active_cards(&feed, now), offset, limit)
    })
    .await;
    match built {
        Ok(page) => secure(Json(page).into_response()),
        Err(error) => {
            let body =
                Json(serde_json::json!({ "error": format!("page projection failed: {error}") }));
            secure((StatusCode::INTERNAL_SERVER_ERROR, body).into_response())
        }
    }
}

async fn healthz() -> Response {
    let mut response = Response::new(Body::from("ok\n"));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    secure(response)
}

async fn not_found(uri: Uri) -> Response {
    notice(StatusCode::NOT_FOUND, NoticeView::not_found(uri.path()))
}

// --- write path ---------------------------------------------------------------

/// Same-origin gate. Returns the reason when the request must be refused.
///
/// `Sec-Fetch-Site` is the modern signal and is sent by every current
/// browser; `Origin` is the fallback and is always present on a cross-origin
/// form POST. Either one disagreeing is fatal. Both absent is accepted only
/// because the CSRF token — which a cross-origin document cannot read — is
/// still required below.
fn same_origin_violation(headers: &HeaderMap) -> Option<String> {
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        if site != "same-origin" && site != "none" {
            return Some(format!(
                "the request declared Sec-Fetch-Site: {site}. This surface accepts same-origin \
                 writes only."
            ));
        }
    }
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())?;
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    // `Origin: http://127.0.0.1:7373` must match `Host: 127.0.0.1:7373`.
    let origin_authority = origin
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(origin);
    if origin_authority.eq_ignore_ascii_case(host) && !host.is_empty() {
        return None;
    }
    Some(format!(
        "the request came from origin {origin}, which is not this server. Cross-origin writes \
         are refused."
    ))
}

/// Read at most [`MAX_FORM_BYTES`]. A declared or actual overrun is a 413 and
/// the body is not parsed.
async fn bounded_body(headers: &HeaderMap, body: Body) -> Result<Bytes, Box<Response>> {
    if let Some(declared) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        if declared > MAX_FORM_BYTES {
            return Err(Box::new(notice(
                StatusCode::PAYLOAD_TOO_LARGE,
                NoticeView::too_large(MAX_FORM_BYTES),
            )));
        }
    }
    axum::body::to_bytes(body, MAX_FORM_BYTES)
        .await
        .map_err(|_| {
            Box::new(notice(
                StatusCode::PAYLOAD_TOO_LARGE,
                NoticeView::too_large(MAX_FORM_BYTES),
            ))
        })
}

/// Pull one field out of an `application/x-www-form-urlencoded` body without
/// pulling in a parser: the forms have two short fields and the value set is
/// hex.
fn form_field(body: &str, name: &str) -> Option<String> {
    for pair in body.split('&') {
        let (key, value) = pair.split_once('=')?;
        if key == name {
            return Some(value.replace('+', " "));
        }
    }
    None
}

async fn resolve(
    state_: State<JournalState>,
    path: Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    write_verdict(state_, path, headers, body, JournalAction::Resolve).await
}

async fn dismiss(
    state_: State<JournalState>,
    path: Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    write_verdict(state_, path, headers, body, JournalAction::Dismiss).await
}

/// The single mutating handler both write routes share, so the four checks
/// cannot drift apart between them.
async fn write_verdict(
    State(app_state): State<JournalState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
    action: JournalAction,
) -> Response {
    // 1. Same-origin, before anything is read.
    if let Some(reason) = same_origin_violation(&headers) {
        return notice(StatusCode::FORBIDDEN, NoticeView::forbidden(&reason));
    }
    // 2. Bounded body.
    let bytes = match bounded_body(&headers, body).await {
        Ok(bytes) => bytes,
        Err(response) => return *response,
    };
    // 3. CSRF token, bound to this exact id.
    let form = String::from_utf8_lossy(&bytes);
    let presented = form_field(&form, "csrf").unwrap_or_default();
    if !app_state.csrf().verify(&id, &presented) {
        return notice(
            StatusCode::FORBIDDEN,
            NoticeView::forbidden(
                "the form did not carry a valid CSRF token for this dream. Reload the dream page \
                 and submit the form on it.",
            ),
        );
    }
    // 4. Target validated against stored rows — the write uses the row the
    //    feed returned, never the path parameter.
    let (items, _) = match load_items(&app_state).await {
        Ok(loaded) => loaded,
        Err(reason) => {
            return notice(
                StatusCode::INTERNAL_SERVER_ERROR,
                NoticeView::feed_error(&reason),
            )
        }
    };
    let Some(item) = state::find_item(&items, &id).cloned() else {
        return notice(StatusCode::NOT_FOUND, NoticeView::unknown_dream(&id));
    };

    let feed = app_state.feed();
    let written = tokio::task::spawn_blocking(move || feed.record_verdict(&item, action)).await;
    match written {
        Ok(Ok(receipt)) => notice(StatusCode::OK, NoticeView::recorded(&receipt)),
        Ok(Err(ResolveError::NoChunks { session })) => notice(
            StatusCode::CONFLICT,
            NoticeView::write_refused(&ResolveError::NoChunks { session }.to_string()),
        ),
        Ok(Err(error)) => notice(
            StatusCode::INTERNAL_SERVER_ERROR,
            NoticeView::write_refused(&error.to_string()),
        ),
        Err(error) => notice(
            StatusCode::INTERNAL_SERVER_ERROR,
            NoticeView::write_refused(&format!("the verdict task failed: {error}")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::state::{sample_item, StaticDreamFeed};

    use axum::http::Request;

    use std::sync::Arc;
    use tower::ServiceExt;

    fn items(n: usize) -> Vec<DreamItem> {
        (0..n)
            .map(|i| sample_item(&format!("id{i:02}"), "csr", &format!("open item {i}")))
            .collect()
    }

    async fn send(
        app_state: JournalState,
        request: Request<Body>,
    ) -> (StatusCode, Vec<(String, String)>, String) {
        let response = router(app_state)
            .oneshot(request)
            .await
            .expect("router response");
        let status = response.status();
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body");
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    // --- write surface: positive path ---------------------------------------

    fn writable_state() -> (JournalState, Arc<StaticDreamFeed>) {
        let feed = Arc::new(StaticDreamFeed::new(items(2)).writable());
        (JournalState::new(feed.clone()), feed)
    }

    fn form(token: &str) -> Body {
        Body::from(format!("csrf={token}"))
    }

    // --- write surface: negative security tests ------------------------------

    #[tokio::test]
    async fn a_cross_origin_write_is_refused_and_writes_nothing() {
        for (name, value) in [
            (header::ORIGIN.as_str(), "http://evil.example"),
            ("sec-fetch-site", "cross-site"),
        ] {
            let (app_state, feed) = writable_state();
            let token = app_state.csrf().token("id00");
            let request = Request::builder()
                .method("POST")
                .uri("/dream/id00/resolve")
                .header(header::HOST, "127.0.0.1:7373")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(name, value)
                .body(form(&token))
                .expect("request");
            let (status, _, body) = send(app_state, request).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{name}: {value}");
            assert!(body.contains("refused") || body.contains("same-origin"));
            assert!(
                feed.writes().is_empty(),
                "{name}: a refused write must write nothing"
            );
        }
    }
}
