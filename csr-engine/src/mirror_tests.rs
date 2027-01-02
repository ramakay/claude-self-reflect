use super::*;

struct Rig {
    _dir: tempfile::TempDir,
    storage: Storage,
    data_dir: PathBuf,
    projects: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let projects = dir.path().join("projects");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(projects.join("-tmp-proj")).unwrap();
        Self {
            storage: Storage::open_memory().unwrap(),
            data_dir,
            projects,
            _dir: dir,
        }
    }

    fn mirror(&self) -> Mirror<'_> {
        let mut mirror = Mirror::new(&self.storage, &self.data_dir, &self.projects);
        mirror.disabled = false;
        mirror.seal_after = Duration::from_secs(3600);
        mirror
    }

    fn source(&self, name: &str) -> PathBuf {
        self.projects.join("-tmp-proj").join(name)
    }
}

async fn engine_for(rig: &Rig) -> crate::engine::Engine {
    use crate::embeddings::EmbeddingEngine;
    use crate::search::SearchEngine;
    use std::sync::Arc;
    use tokio::sync::RwLock;
    let storage = Arc::new(Storage::open(&rig.data_dir.join("csr-engine.db")).unwrap());
    crate::engine::Engine::from_parts_with_index_dir(
        storage,
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        rig.projects.clone(),
        rig.data_dir.join("index-v3"),
    )
}

fn chunks_like(engine: &crate::engine::Engine, needle: &str) -> i64 {
    engine
        .storage()
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM chunks WHERE content LIKE ?1",
                [format!("%{needle}%")],
                |row| row.get(0),
            )?)
        })
        .unwrap()
}

/// A conversation stored by a build without the scrubber: its first four
/// messages each hold a private key block. Returns the conversation id.
async fn legacy_conversation(engine: &crate::engine::Engine, src: &Path) -> String {
    let pem = format!(
        "{}{}\n{}\n{}{}",
        "-----BEGIN RSA PRIV",
        "ATE KEY-----",
        "Zm9vYmFy".repeat(200),
        "-----END RSA PRIV",
        "ATE KEY-----"
    );
    let texts: Vec<String> = (0..4)
        .map(|n| format!("dump {n}\n{pem}\nend {n}"))
        .collect();
    let conv = legacy_conversation_of(engine, src, &texts).await;
    assert!(chunks_like(engine, "Zm9vYmFy") >= 4);
    conv
}

/// A conversation stored by a build without the scrubber, one user message
/// per entry of `texts`.
async fn legacy_conversation_of(
    engine: &crate::engine::Engine,
    src: &Path,
    texts: &[String],
) -> String {
    let _off = crate::redact::DisabledForTest::set(true);
    let mut body = String::new();
    for (n, text) in texts.iter().enumerate() {
        body.push_str(&session_message(n, text));
    }
    fs::write(src, body).unwrap();
    assert!(engine.import_file(src, "proj").await.unwrap() >= texts.len());
    src.file_stem().unwrap().to_string_lossy().to_string()
}

fn session_message(n: usize, text: &str) -> String {
    serde_json::json!({
        "type": "user", "uuid": format!("r-{n}"),
        "timestamp": format!("2026-10-14T10:00:{n:02}Z"),
        "message": {"content": text}
    })
    .to_string()
        + "\n"
}

/// Every column of every chunk row of `conv`, and its embedding, as text.
fn stored_rows(engine: &crate::engine::Engine, conv: &str) -> Vec<String> {
    engine
        .storage()
        .with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT c.id, c.project_name, c.timestamp, c.content, c.message_count,
                            c.summary, c.seq, c.is_sidechain, c.source, e.embedding
                     FROM chunks c LEFT JOIN chunk_embeddings e ON e.chunk_id = c.id
                     WHERE c.conversation_id = ?1 ORDER BY c.id",
            )?;
            let rows = stmt
                .query_map([conv], |row| {
                    let mut cells = Vec::new();
                    for i in 0..10 {
                        cells.push(format!("{:?}", row.get::<_, rusqlite::types::Value>(i)?));
                    }
                    Ok(cells.join("|"))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap()
}

#[derive(Clone, Copy)]
enum Via {
    /// `Engine::import_file`.
    Engine,
    /// The watcher's content-diff import.
    Watcher,
}

async fn import_via(engine: &crate::engine::Engine, rig: &Rig, src: &Path, via: Via) {
    try_import_via(engine, rig, src, via).await.unwrap();
}

async fn try_import_via(
    engine: &crate::engine::Engine,
    rig: &Rig,
    src: &Path,
    via: Via,
) -> anyhow::Result<()> {
    match via {
        Via::Engine => engine.import_file(src, "proj").await.map(|_| ()),
        Via::Watcher => {
            crate::import::watcher::import_file_content_diff(
                engine.storage(),
                engine.embeddings(),
                engine.search(),
                &rig.projects,
                src,
            )
            .await
        }
    }
}

fn frontier_rows(engine: &crate::engine::Engine) -> i64 {
    engine
        .storage()
        .with_connection(|conn| {
            Ok(
                conn.query_row("SELECT COUNT(*) FROM legacy_import_frontier", [], |r| {
                    r.get(0)
                })?,
            )
        })
        .unwrap()
}

fn stamp_of(engine: &crate::engine::Engine, src: &Path) -> Option<String> {
    engine
        .storage()
        .with_connection(|conn| {
            Ok(conn.query_row(
                "SELECT secrets_redacted FROM import_state WHERE file_path = ?1",
                [src.to_string_lossy().to_string()],
                |r| r.get(0),
            )?)
        })
        .unwrap()
}

use crate::import::legacy_resume::{resolve, Resume};
use crate::storage::legacy_frontier::LegacyState;

/// The import-state check compares mtimes; make sure an append inside the
/// same clock tick still reads as changed.
fn filetime_touch(path: &Path) {
    let later = SystemTime::now() + Duration::from_secs(5);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(later)
        .unwrap();
}

#[path = "mirror_tests/mixed_tests.rs"]
mod mixed_tests;

#[path = "mirror_tests/recovery_tests.rs"]
mod recovery_tests;

#[path = "mirror_tests/legacy_conversation_tests.rs"]
mod legacy_conversation_tests;
