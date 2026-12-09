//! A SessionStart gives the daemon time to warm the index before the first prompt.

use crate::daemon::Daemon;
use crate::engine::Engine;
use crate::search::vector_ipc::{socket_path, VectorClient};

pub(super) fn notify(engine: &Engine) {
    if std::env::var("CSR_NO_INDEX_KEEPWARM").as_deref() == Ok("1") {
        return;
    }
    let Some(data_dir) = engine.index_dir().parent() else {
        return;
    };
    // Serve-only has no vector socket. After a crash, the socket can outlive
    // the daemon but its lock cannot.
    if !socket_path(data_dir).exists() || !Daemon::daemon_lock_live() {
        return;
    }
    if let Some(client) = super::engine_db_path(engine)
        .as_deref()
        .and_then(VectorClient::for_database)
    {
        let _ = client.notify_session_start();
    }
}
