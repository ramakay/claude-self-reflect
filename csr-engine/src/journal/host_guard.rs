//! Host-header gate: the journal's DNS-rebinding defence.
//!
//! Binding 127.0.0.1 keeps other machines out. It does not keep a web page
//! out. A page on `evil.example` can re-point its own DNS name at 127.0.0.1
//! after the browser has loaded it, and from then on the browser treats
//! `http://evil.example:7373/` as same-origin with the page that loaded it.
//! The page can read the journal, pull the CSRF token out of it, and post a
//! verdict. The `Origin == Host` write check cannot stop that, because both
//! carry the attacker's name.
//!
//! The one thing the attacker cannot change is the name the browser puts in
//! the `Host` header: it is the attacker's own domain. So every request, GET
//! included, must carry a `Host` that names this server's own loopback
//! address and the port it actually bound:
//!
//! * `127.0.0.1:<port>`, `localhost:<port>`, `[::1]:<port>`, compared
//!   case-insensitively and exactly (no suffix match, no userinfo, no
//!   trailing dot);
//! * the bare names only when the bound port is 80, the one port at which
//!   an HTTP client omits it.
//!
//! A refused request gets **421 Misdirected Request**: the request was
//! aimed at an authority this server does not answer for. 421 also keeps the
//! refusal distinct from the 403 the CSRF and same-origin gates return, so a
//! log line tells the two apart. The body names no request data and carries
//! no token.
//!
//! The port is the one the listener really bound, read by [`super::serve`]
//! from the listener itself, so the ephemeral-port fallback of
//! [`super::bind_loopback`] stays correct.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;

use super::routes;

/// The exact `Host` values this server answers to.
#[derive(Debug)]
pub struct AllowedHosts {
    port: u16,
    exact: Vec<String>,
}

impl AllowedHosts {
    pub fn for_port(port: u16) -> Self {
        let mut exact = vec![
            format!("127.0.0.1:{port}"),
            format!("localhost:{port}"),
            format!("[::1]:{port}"),
        ];
        if port == 80 {
            exact.extend(["127.0.0.1", "localhost", "[::1]"].map(String::from));
        }
        Self { port, exact }
    }

    /// Whether `host` (a `Host` header value or a URI authority) is one of
    /// this server's own names. ASCII case-insensitive, otherwise exact.
    pub fn permits(&self, host: &str) -> bool {
        self.exact.iter().any(|ok| ok.eq_ignore_ascii_case(host))
    }

    /// Whether the whole request names this server and only this server.
    ///
    /// Exactly one `Host` header, or an absolute-form request URI (HTTP/2
    /// `:authority`, or `GET http://… HTTP/1.1`) with no `Host`. When both
    /// are present both must pass: RFC 9112 makes the URI authority win over
    /// `Host`, and honouring only one of them would let the other smuggle a
    /// foreign name through.
    fn permits_request(&self, request: &Request) -> bool {
        let mut hosts = request.headers().get_all(header::HOST).iter();
        let host = hosts.next();
        if hosts.next().is_some() {
            return false;
        }
        let authority = request.uri().authority().map(|a| a.as_str());
        let host_ok = match host {
            Some(value) => value.to_str().is_ok_and(|v| self.permits(v)),
            None => authority.is_some(),
        };
        host_ok && authority.is_none_or(|a| self.permits(a))
    }
}

/// Wrap `router` so every route, the fallback included, answers only a
/// request addressed to `127.0.0.1`/`localhost`/`[::1]` on `port`.
pub fn guard(router: Router, port: u16) -> Router {
    let allowed = Arc::new(AllowedHosts::for_port(port));
    router.layer(middleware::from_fn_with_state(allowed, check))
}

async fn check(State(allowed): State<Arc<AllowedHosts>>, request: Request, next: Next) -> Response {
    if allowed.permits_request(&request) {
        return next.run(request).await;
    }
    routes::html(
        StatusCode::MISDIRECTED_REQUEST,
        format!(
            "<!doctype html><title>421 Misdirected Request</title>\
             <p>421 Misdirected Request. This server answers only at \
             http://127.0.0.1:{port}/ (or localhost:{port}).</p>\n",
            port = allowed.port
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::state::{sample_item, JournalState, StaticDreamFeed};
    use axum::body::Body;
    use axum::http::Request as HttpRequest;

    use tower::ServiceExt;

    const PORT: u16 = 7373;

    fn writable() -> (JournalState, Arc<StaticDreamFeed>) {
        let items = (0..2)
            .map(|i| sample_item(&format!("id{i:02}"), "csr", &format!("open item {i}")))
            .collect();
        let feed = Arc::new(StaticDreamFeed::new(items).writable());
        (JournalState::new(feed.clone()), feed)
    }

    fn guarded(app_state: JournalState, port: u16) -> Router {
        guard(routes::router(app_state), port)
    }

    async fn call(
        router: Router,
        request: HttpRequest<Body>,
    ) -> (StatusCode, Vec<(String, String)>, String) {
        let response = router.oneshot(request).await.expect("router response");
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

    #[tokio::test]
    async fn a_post_with_a_valid_token_but_a_foreign_host_is_refused() {
        // The rebinding shape: Origin and Host agree with each other, both
        // carry the attacker's name, and the token is the real one.
        for (host, origin) in [
            ("evil.example.com:7373", "http://evil.example.com:7373"),
            ("evil.example.com", "http://evil.example.com"),
        ] {
            for action in ["resolve", "dismiss"] {
                let (app_state, feed) = writable();
                let token = app_state.csrf().token("id00");
                let request = HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/dream/id00/{action}"))
                    .header(header::HOST, host)
                    .header(header::ORIGIN, origin)
                    .header("sec-fetch-site", "same-origin")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={token}")))
                    .expect("request");
                let (status, _, body) = call(guarded(app_state, PORT), request).await;
                assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "{action} {host}");
                assert!(!body.contains("Verdict recorded"));
                assert!(
                    feed.writes().is_empty(),
                    "{action} {host}: a refused write must write nothing"
                );
            }
        }

        // Control: the same request addressed to the real host is accepted.
        let (app_state, feed) = writable();
        let token = app_state.csrf().token("id00");
        let request = HttpRequest::builder()
            .method("POST")
            .uri("/dream/id00/resolve")
            .header(header::HOST, "localhost:7373")
            .header(header::ORIGIN, "http://localhost:7373")
            .header("sec-fetch-site", "same-origin")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("csrf={token}")))
            .expect("request");
        let (status, _, _) = call(guarded(app_state, PORT), request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(feed.writes().len(), 1);
    }
}
