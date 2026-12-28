//! Vendor sessions are normalized to the same scrubbed JSONL that transcript
//! views already consume. Only complete snapshots replace the previous frame.
mod agy;
mod agy_index;
pub(crate) use agy::{indexed, loop_steps};
mod agy_wire;
mod codex_tail;
mod mirror_tail;
pub(crate) mod pane_source;
#[cfg(test)]
mod tests;
mod watch;
mod watch_facts;
pub(crate) use watch::watch;

pub(crate) fn source_note(path: &Path, home: Option<&Path>) -> Option<&'static str> {
    let folder = path.parent()?.file_name()?.to_str()?;
    let id = path.file_name()?.to_str()?.strip_suffix(".jsonl.zst")?;
    let live = match folder {
        "agent-agy" => home.and_then(|h| {
            h.join(".gemini/antigravity-cli/conversations")
                .join(format!("{id}.db"))
                .try_exists()
                .ok()
        }),
        "agent-codex" => home.and_then(|h| {
            let suffix = format!("-{id}");
            let sessions = crate::hooks::install_codex::codex_home(h).join("sessions");
            super::codex_rollout::discover_rollouts(&sessions, |_| Ok(None))
                .ok()
                .map(|files| {
                    files.iter().any(|f| {
                        super::codex_rollout::rollout_stem(&f.path)
                            .is_some_and(|stem| stem.ends_with(&suffix))
                    })
                })
        }),
        _ => return None,
    };
    Some(match live {
        Some(true) => "source: transcript mirror (scrubbed copy; vendor file still present)",
        Some(false) => "source: transcript mirror (scrubbed copy; original vendor file is gone)",
        None => "source: transcript mirror (scrubbed vendor copy)",
    })
}
pub fn backfill(db: &Path, projects: &Path) -> Result<usize> {
    let engine = Engine::new(db, projects)?;
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
    let path = crate::bridge::store::default_path(&engine.data_dir().join("csr-companion"));
    if path.is_file() {
        crate::bridge::store::BridgeStore::open(&path)?;
    }
    watch::sweep(&engine, &home)
}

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

pub(crate) fn write_mirror_row(
    mut row: Value,
    mut write: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    if row["type"] == "unrecognized" || keep_message(&mut row) {
        let line = serde_json::to_vec(&row)?;
        let stripped = crate::mirror_images::strip_line(&line);
        write(mirror::scrub_line(&stripped).as_ref())?;
        write(b"\n")?;
    }
    Ok(())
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
    let mut frame = mirror::agent_temp(data)?;
    let mut encoder = zstd::stream::Encoder::new(frame.as_file_mut(), 3)?;
    encoder.include_checksum(true)?;
    let mut hash = blake3::Hasher::new();
    let mut bytes = 0;
    let id = read(&mut |row| {
        write_mirror_row(row, |part| {
            encoder.write_all(part)?;
            hash.update(part);
            bytes += part.len() as u64;
            Ok(())
        })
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
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() == r.zst_bytes)
    }) {
        return Ok(());
    }
    mirror::Mirror::new(db, data, projects).install_agent(&rel, frame, bytes, digest)
}

fn capture_codex(db: &Storage, data: &Path, projects: &Path, path: &Path) -> Result<()> {
    write_snapshot(db, data, projects, "codex", |emit| codex_rows(path, emit))
}

fn codex_rows(path: &Path, emit: &mut dyn FnMut(Value) -> Result<()>) -> Result<Option<String>> {
    let mut previous = Value::Null;
    let meta = super::codex_rollout::mirror_messages(path, |row| {
        emit_codex_row(&mut previous, row, emit)
    })?;
    Ok(meta.and_then(|(id, _)| id.strip_prefix("codex:").map(str::to_owned)))
}

fn emit_codex_row(
    previous: &mut Value,
    mut row: Value,
    emit: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<()> {
    if keep_message(&mut row) {
        // Codex writes the same message as an event and a response item.
        let key = serde_json::json!([row["type"], row["message"], row["timestamp"]]);
        if *previous != key {
            emit(row)?;
        }
        *previous = key;
    }
    Ok(())
}

fn capture(engine: &Engine, path: &Path, provider: &str) -> Result<bool> {
    let storage = engine.storage();
    match provider {
        "agy" => agy::capture(engine, path, &mut None),
        _ => {
            capture_codex(storage, engine.data_dir(), engine.projects_dir(), path)?;
            Ok(true)
        }
    }
}

pub(crate) fn reader_tag(db: Option<&Storage>, id: &str, body: String, as_json: bool) -> String {
    let Some(id) = id
        .strip_prefix("agy:")
        .or_else(|| (!id.contains(':')).then_some(id))
    else {
        return body;
    };
    if !db.is_some_and(|s| {
        s.get_meta(&format!("agent_reader:agy:{id}"))
            .ok()
            .flatten()
            .is_some()
    }) {
        return body;
    }
    if as_json {
        if let Ok(mut value) = serde_json::from_str::<Value>(&body) {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("reader".into(), serde_json::json!("neon-dreamer"));
                return value.to_string();
            }
        }
    }
    format!("{body}\nreader=neon-dreamer")
}
