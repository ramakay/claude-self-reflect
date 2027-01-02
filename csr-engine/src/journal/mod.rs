//! Journal v4 — the live, daemon-hosted dream surface.
//!
//! `dream --report` still writes the certified, offline, portable static
//! export; this server is additive. It exists because before/after AST at
//! two OIDs, full briefs, paginated history and (later) write-back cannot be
//! precomputed into a static file without blowing its size bound.
//!
//! # Security contract (non-negotiable)
//!
//! The corpus behind this server is private conversation data. Therefore:
//!
//! * **The listener binds 127.0.0.1 and nothing else.** [`loopback_addr`] is
//!   the only function in this crate that produces a bind address, it takes
//!   a port and nothing more, and it hardcodes [`Ipv4Addr::LOCALHOST`].
//!   There is deliberately no host/interface/`--bind` argument, no
//!   environment variable, and no config field — an operator cannot expose
//!   this surface by misconfiguration, only by editing and rebuilding the
//!   binary. `bind_addr_is_always_loopback` and
//!   `no_source_line_offers_a_non_loopback_bind` guard that.
//! * **Every request must carry a loopback `Host`** for the port actually
//!   bound (`127.0.0.1`, `localhost` or `[::1]`), or it is refused with 421
//!   before any route runs. A page on another domain that re-points its DNS
//!   name at 127.0.0.1 sends its own name as `Host`, so it cannot read the
//!   pages or the CSRF token. [`serve`] applies [`host_guard::guard`], so
//!   both hosts get it; see `host_guard` for the exact rule.
//! * **No CORS header is ever set** (enforced in `routes`).
//! * Read-only routes only, in this phase.
//! * Kill switch: `CSR_NO_JOURNAL_SERVER=1` disables the server everywhere.
//!   Both hosts — the `journal serve` subcommand and the daemon — build
//!   their router through [`router_if_enabled`] *before* they bind, and it
//!   is the single place the switch is read. [`serve`] itself reads no
//!   environment, so there is no second gate to disagree with the first.
//!
//! # Port
//!
//! [`DEFAULT_PORT`] is a fixed loopback port so the page is bookmarkable
//! across restarts (locked decision 7). `CSR_JOURNAL_PORT` overrides it; `0`
//! explicitly asks for an ephemeral port. If the preferred port is occupied,
//! [`bind_loopback`] falls back to an ephemeral port and the real one is
//! printed/logged — **a busy port never fails the daemon**.

pub mod astdiff;
pub mod composer;
pub mod host_guard;
pub mod render;
pub mod routes;
pub mod state;
pub mod week;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Result;
use tokio::net::TcpListener;

use crate::storage::Storage;
use state::JournalState;

/// Fixed loopback port — bookmarkable across restarts.
pub const DEFAULT_PORT: u16 = 7373;
/// Documented override. `0` means "pick an ephemeral port".
pub const PORT_ENV: &str = "CSR_JOURNAL_PORT";
/// Kill switch. `1`/`true` disables the server in every host.
pub const KILL_SWITCH_ENV: &str = "CSR_NO_JOURNAL_SERVER";

/// How often the graceful-shutdown watcher samples the daemon's flag.
const SHUTDOWN_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// The **only** bind-address constructor. Takes a port; the interface is not
/// a parameter and never will be.
pub fn loopback_addr(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
}

/// Pure kill-switch predicate, split out so it can be tested without
/// mutating process environment.
pub fn kill_switch_engaged(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some(v) if v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Whether `CSR_NO_JOURNAL_SERVER` disables the server.
pub fn server_disabled() -> bool {
    kill_switch_engaged(std::env::var(KILL_SWITCH_ENV).ok().as_deref())
}

/// Resolve the preferred port from the environment, falling back to
/// [`DEFAULT_PORT`]. A non-numeric value is ignored rather than fatal.
pub fn configured_port() -> u16 {
    std::env::var(PORT_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// The route table, or `None` when the kill switch is engaged. Every host
/// goes through this rather than calling [`routes::router`] directly.
pub fn router_if_enabled(app_state: JournalState) -> Option<axum::Router> {
    if server_disabled() {
        return None;
    }
    Some(routes::router(app_state))
}

/// Bind loopback on `preferred`, falling back to an ephemeral loopback port
/// when it is occupied. Both branches go through [`loopback_addr`].
pub async fn bind_loopback(preferred: u16) -> std::io::Result<TcpListener> {
    match TcpListener::bind(loopback_addr(preferred)).await {
        Ok(listener) => Ok(listener),
        Err(error) if preferred != 0 => {
            tracing::warn!(
                port = preferred,
                %error,
                "journal port unavailable, falling back to an ephemeral loopback port"
            );
            TcpListener::bind(loopback_addr(0)).await
        }
        Err(error) => Err(error),
    }
}

/// The URL to print/bookmark for a bound listener. Always literal
/// `127.0.0.1` — never a resolved hostname.
pub fn url_for(addr: SocketAddr) -> String {
    format!("http://127.0.0.1:{}/", addr.port())
}

/// Resolves once `flag` flips, so the server can share the daemon's
/// existing `Arc<AtomicBool>` without any new signalling machinery.
async fn shutdown_when(flag: Arc<AtomicBool>) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(SHUTDOWN_POLL).await;
    }
}

/// Serve `router` until `shutdown` flips.
///
/// It takes an already-built router rather than the state, and reads no
/// environment of its own, so the kill switch is enforced in exactly one
/// place ([`router_if_enabled`]) instead of two that could disagree. Both
/// hosts below build their router through that gate before they bind.
///
/// This is also the one place the `Host` gate is applied
/// ([`host_guard::guard`]), using the port the listener really bound, so a
/// busy-port fallback to an ephemeral port is covered and no host can serve
/// the routes without it.
pub async fn serve(
    router: axum::Router,
    listener: TcpListener,
    shutdown: Arc<AtomicBool>,
) -> std::io::Result<()> {
    let router = host_guard::guard(router, listener.local_addr()?.port());
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_when(shutdown))
        .await
}

/// `csr-engine journal serve`. Binds loopback, prints the URL, serves until
/// Ctrl-C.
pub async fn run_cli(storage: Arc<Storage>, port: Option<u16>, open: bool) -> Result<()> {
    let Some(app) = router_if_enabled(JournalState::from_storage(storage)) else {
        println!("CSR journal server disabled by {KILL_SWITCH_ENV}; nothing started.");
        return Ok(());
    };
    let listener = bind_loopback(port.unwrap_or_else(configured_port)).await?;
    let addr = listener.local_addr()?;
    let url = url_for(addr);
    println!("CSR dream journal serving at {url}");
    println!("Loopback only (127.0.0.1). Read-only. Ctrl-C to stop.");
    if open {
        let _ = std::process::Command::new("open").arg(&url).status();
    }

    let shutdown = Arc::new(AtomicBool::new(false));
    let signal = shutdown.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        signal.store(true, Ordering::SeqCst);
    });

    serve(app, listener, shutdown).await?;
    println!("CSR dream journal stopped.");
    Ok(())
}

/// Daemon host (locked decision 7: always on, stable port, bookmarkable).
///
/// Returns `None` when the kill switch is engaged. The spawned task never
/// propagates a failure: a busy port, a bind error, or a serve error is
/// logged and the task returns, leaving every other daemon loop untouched.
/// Nothing in the task blocks — the SQLite work each request does runs on
/// `spawn_blocking` inside the handlers.
pub fn spawn_for_daemon(
    storage: Arc<Storage>,
    shutdown: Arc<AtomicBool>,
) -> Option<tokio::task::JoinHandle<()>> {
    let app = router_if_enabled(JournalState::from_storage(storage))?;
    Some(tokio::spawn(async move {
        let preferred = configured_port();
        let listener = match bind_loopback(preferred).await {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(%error, "journal server could not bind loopback; not serving");
                return;
            }
        };
        match listener.local_addr() {
            Ok(addr) => tracing::info!("journal server listening at {}", url_for(addr)),
            Err(error) => tracing::warn!(%error, "journal server bound but local_addr failed"),
        }
        if let Err(error) = serve(app, listener, shutdown).await {
            tracing::warn!(%error, "journal server stopped with an error");
        } else {
            tracing::info!("journal server stopped");
        }
    }))
}
