//! Codex runs its own auto-compactor. Read only this window's usage, including
//! below the Bridge warning threshold. Never echo transcript text or send keys.
use rusqlite::{Connection, OpenFlags};
use std::{
    cell::RefCell,
    io::{Read, Seek, SeekFrom},
    time::{Duration, Instant},
};

struct Sample {
    session: String,
    at: Instant,
    percent: Option<u8>,
}
thread_local! {
    static LAST: RefCell<Option<Sample>> = const {RefCell::new(None)};
}

pub(super) fn percent(session: &str) -> Option<u8> {
    if std::env::var_os("CSR_RUNE_SNAPSHOT").is_some() || uuid::Uuid::parse_str(session).is_err() {
        return None;
    }
    LAST.with(|slot| {
        let mut saved = slot.borrow_mut();
        if let Some(v) = saved
            .as_ref()
            .filter(|v| v.session == session && v.at.elapsed() < Duration::from_secs(12))
        {
            return v.percent;
        }
        let percent = sample(session);
        *saved = Some(Sample {
            session: session.into(),
            at: Instant::now(),
            percent,
        });
        percent
    })
}

fn sample(session: &str) -> Option<u8> {
    let paths = csr_engine::companion::paths::Paths::from_env();
    let db = Connection::open_with_flags(
        csr_engine::bridge::store::default_path(&paths.keep),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    let name: String = db
        .query_row(
            "SELECT path FROM bridge_offsets WHERE path LIKE ?1 LIMIT 1",
            [format!("%/rollout-%-{session}.jsonl")],
            |r| r.get(0),
        )
        .ok()?;
    let root = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| paths.home.join(".codex"))
        .join("sessions")
        .canonicalize()
        .ok()?;
    let path = std::fs::canonicalize(name).ok()?;
    if !path.starts_with(&root)
        || !path
            .file_name()?
            .to_str()?
            .ends_with(&format!("-{session}.jsonl"))
    {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.modified().ok()?.elapsed().ok()? > Duration::from_secs(21600) {
        return None;
    }
    // The file can be hundreds of MB. Skip the first partial and last unflushed row.
    let start = meta.len().saturating_sub(128 * 1024);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    f.take(128 * 1024).read_to_end(&mut bytes).ok()?;
    let from = if start == 0 {
        0
    } else {
        bytes.iter().position(|b| *b == b'\n')? + 1
    };
    latest(bytes.get(from..)?)
}
fn latest(data: &[u8]) -> Option<u8> {
    for row in data.rsplit(|b| *b == b'\n').skip(1) {
        if row.len() > 16384 {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(row) else {
            continue;
        };
        if v["type"] == "compacted" {
            return None;
        }
        let p = &v["payload"];
        if v["type"] != "event_msg" || p["type"] != "token_count" {
            continue;
        }
        let used = p["info"]["last_token_usage"]["total_tokens"].as_f64()?;
        let window = p["info"]["model_context_window"].as_f64()?;
        return (window > 0. && used >= 0.)
            .then(|| (100. * used / window).round().clamp(0., 100.) as u8);
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_context_uses_latest_complete_window_and_resets_at_compact() {
        let sample = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":350},"model_context_window":1000}}}"#;
        assert_eq!(latest(format!("{sample}\n{{").as_bytes()), Some(35));
        assert_eq!(
            latest(format!("{sample}\n{{\"type\":\"compacted\"}}\n").as_bytes()),
            None
        );
        assert_eq!(
            latest(format!("{sample}\n{}\n", sample.replace("350", "70")).as_bytes()),
            Some(7)
        );
    }
}
