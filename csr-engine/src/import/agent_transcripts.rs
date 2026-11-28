//! Vendor sessions are normalized to the same scrubbed JSONL that transcript
//! views already consume. Only complete snapshots replace the previous frame.
mod agy;
#[cfg(test)]
mod tests;
mod watch;
pub(crate) use watch::watch;

use crate::{engine::Engine, mcp::tools::ConversationLookup, mirror, storage::Storage};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{io::Write, path::Path};

pub(crate) fn lookup(
    data: Option<&Path>,
    session: &str,
    project: Option<&str>,
) -> Option<ConversationLookup> {
    let (provider, id) = session.split_once(':')?;
    if !matches!(provider, "codex" | "agy") {
        return None;
    }
    let folder = format!("agent-{provider}");
    if !crate::companion::paths::valid_id(id) || project.is_some_and(|p| !folder.contains(p)) {
        return Some(ConversationLookup::NotFound);
    }
    let path = mirror::transcripts_dir(data?)
        .join(&folder)
        .join(format!("{id}.jsonl.zst"));
    Some(if path.is_file() {
        ConversationLookup::Found(path, folder)
    } else {
        ConversationLookup::NotFound
    })
}

fn echo(v: &Value) -> bool {
    match v {
        Value::String(s) => {
            super::contamination::is_csr_tool_payload(s)
                || crate::extraction::provenance::is_csr_emission(s)
        }
        Value::Array(parts) => parts.iter().any(echo),
        Value::Object(map) => map.values().any(echo),
        _ => false,
    }
}

fn keep_message(row: &mut Value) -> bool {
    if row.get("_csr_channel").is_some() {
        return false;
    }
    if let Some(obj) = row.as_object_mut() {
        obj.remove("_csr_receipt_ref");
    }
    let content = &mut row["message"]["content"];
    if let Some(parts) = content.as_array_mut() {
        parts.retain(|part| {
            !echo(part)
                && match part["type"].as_str() {
                    Some("text") => part["text"].as_str().is_some_and(|s| !s.trim().is_empty()),
                    Some("tool_use" | "tool_result") => true,
                    _ => false,
                }
        });
        !parts.is_empty()
    } else {
        content.as_str().is_some_and(|s| !s.trim().is_empty()) && !echo(content)
    }
}

fn write_snapshot<F>(
    db: &Storage,
    data: &Path,
    projects: &Path,
    provider: &str,
    read: F,
) -> Result<()>
where
    F: FnOnce(&mut dyn FnMut(Value) -> Result<()>) -> Result<Option<String>>,
{
    if mirror::mirror_disabled() {
        return Ok(());
    }
    let mut frame = tempfile::NamedTempFile::new_in(data)?;
    let mut encoder = zstd::stream::Encoder::new(frame.as_file_mut(), 3)?;
    encoder.include_checksum(true)?;
    let mut hash = blake3::Hasher::new();
    let mut bytes = 0;
    let id = read(&mut |mut row| {
        if keep_message(&mut row) {
            let line = serde_json::to_vec(&row)?;
            let clean = mirror::scrub_line(&line);
            for part in [clean.as_ref(), b"\n"] {
                encoder.write_all(part)?;
                hash.update(part);
                bytes += part.len() as u64;
            }
        }
        Ok(())
    })?;
    encoder.finish()?;
    let Some(id) = id else { return Ok(()) };
    ensure!(
        crate::companion::paths::valid_id(&id),
        "invalid vendor session id"
    );
    let rel = format!("agent-{provider}/{id}.jsonl");
    let digest = hash.finalize().to_hex().to_string();
    if db.mirror_row(&rel)?.is_some_and(|r| {
        r.tail_hash == digest
            && mirror::transcripts_dir(data)
                .join(format!("{rel}.zst"))
                .is_file()
    }) {
        return Ok(());
    }
    mirror::Mirror::new(db, data, projects).install_agent(&rel, frame, bytes, digest)
}

fn capture_codex(db: &Storage, data: &Path, projects: &Path, path: &Path) -> Result<()> {
    write_snapshot(db, data, projects, "codex", |emit| {
        let mut previous = Value::Null;
        let meta = super::codex_rollout::mirror_messages(path, |mut row| {
            if !keep_message(&mut row) {
                return Ok(());
            }
            // Codex writes the same message as an event and a response item.
            let key = serde_json::json!([row["type"], row["message"], row["timestamp"]]);
            if previous != key {
                emit(row)?;
            }
            previous = key;
            Ok(())
        })?;
        Ok(meta.and_then(|(id, _)| id.strip_prefix("codex:").map(str::to_owned)))
    })
}

fn capture(engine: &Engine, path: &Path, provider: &str) -> Result<bool> {
    let storage = engine.storage();
    match provider {
        "agy" => agy::capture(engine, path),
        _ => {
            capture_codex(storage, engine.data_dir(), engine.projects_dir(), path)?;
            Ok(true)
        }
    }
}
