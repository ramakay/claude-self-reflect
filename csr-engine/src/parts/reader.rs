//! Open the message of a recall hit using its saved place.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::OptionalExtension;

use super::store::{folder, PartRow, PartStore};
use super::{build, mirrored};
use crate::import::codex_rollout::message_parts;
use crate::mcp::tools::{find_conversation_file, find_mirrored_conversation, ConversationLookup};
use crate::storage::Storage;

pub(crate) fn local_date(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at).map_or_else(
        |_| at.to_owned(),
        |date| {
            date.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S %Z")
                .to_string()
        },
    )
}

pub(crate) fn agent(session: &str) -> &'static str {
    if session.starts_with("codex:") {
        "Codex"
    } else if session.starts_with("agy:") {
        "agy"
    } else {
        "Claude Code"
    }
}

#[derive(Debug)]
struct Message {
    seq: i64,
    role: super::Role,
    kind: super::Kind,
    at: String,
    text: String,
}

#[derive(Debug)]
struct Opened {
    session: String,
    project: String,
    target: i64,
    source: &'static str,
    messages: Vec<Message>,
}

fn found_path(lookup: ConversationLookup) -> Option<PathBuf> {
    match lookup {
        ConversationLookup::Found(path, _) => Some(path),
        _ => None,
    }
}

fn saved_text(text: &str) -> String {
    crate::import::strip_private_tags(&crate::redact::redact_secrets(text))
}

fn imported_file(storage: &Storage, session: &str) -> Result<Option<PathBuf>> {
    storage.with_connection(|db| {
        Ok(db
            .query_row(
                "SELECT file_path FROM import_state WHERE conversation_id=?1 AND chunks_imported>0
             ORDER BY imported_at DESC, file_path DESC LIMIT 1",
                [session],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(PathBuf::from))
    })
}

fn read_message(
    storage: &Storage,
    store: &PartStore,
    projects_dir: &Path,
    data_dir: &Path,
    id: i64,
    around: usize,
) -> Result<Opened> {
    let piece = store
        .pieces(&[id])?
        .remove(&id)
        .with_context(|| format!("No message with id {id}. Run csr-engine recall again."))?;
    let body = &piece.body;
    let (session, project) = store
        .conversation_of(body.conv)?
        .context("Message has no session")?;
    let place = store.place_of(id)?;
    let indexed_path = place["path"].as_str().map(PathBuf::from);
    let imported_path = imported_file(storage, &session)?;
    let live = imported_path
        .as_ref()
        .filter(|path| path.is_file() && build::is_transcript(&session, path))
        .cloned()
        .or_else(|| {
            indexed_path
                .as_ref()
                .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl"))
                .cloned()
        })
        .or_else(|| found_path(find_conversation_file(projects_dir, &session, None)));
    let lower = body.seq.saturating_sub(around as i64);
    let upper = body.seq.saturating_add(around as i64);
    let mut read = Vec::new();
    let mut matches = false;
    let mut take = |row: PartRow| -> Result<()> {
        let seq = i64::from(row.seq);
        if seq == body.seq
            && i64::from(row.block) == body.block
            && saved_text(&row.text) == saved_text(&body.text)
        {
            matches = true;
        }
        if (lower..=upper).contains(&seq) {
            read.push(Message {
                seq,
                role: row.role,
                kind: row.kind,
                at: row.at,
                text: saved_text(&row.text),
            });
        }
        Ok(())
    };
    let source = if let Some(path) = &live {
        let result = if session.starts_with("codex:") {
            message_parts::codex(path, &mut take)
        } else {
            message_parts::claude(path, &mut take)
        };
        result.is_ok() && matches
    } else {
        false
    };
    let source = if source {
        "live transcript"
    } else {
        read.clear();
        matches = false;
        let mirror = mirrored::mirror_file(data_dir, &session, imported_path.as_deref())
            .filter(|path| path.is_file())
            .or_else(|| {
                indexed_path.filter(|path| {
                    path.extension().is_some_and(|ext| ext == "zst") && path.is_file()
                })
            })
            .or_else(|| found_path(find_mirrored_conversation(data_dir, &session, None)));
        if let Some(mirror) = mirror.and_then(|path| mirrored::MirrorSource::at(path, &session)) {
            let result = mirror.read(storage, &mut |row| {
                let seq = i64::from(row.seq);
                if seq == body.seq && saved_text(&row.text) == saved_text(&body.text) {
                    matches = true;
                }
                if (lower..=upper).contains(&seq) {
                    read.push(Message {
                        seq,
                        role: row.role,
                        kind: row.kind,
                        at: row.at,
                        text: saved_text(&row.text),
                    });
                }
                Ok(())
            });
            if !result.unwrap_or(false) {
                matches = false;
            }
        }
        if !matches {
            read = store
                .message_range(body.conv, body.seq, around as i64)?
                .into_iter()
                .map(|row| Message {
                    seq: row.seq,
                    role: row.role,
                    kind: row.kind,
                    at: row.at,
                    text: saved_text(&row.text),
                })
                .collect();
            "the saved copy (message index)"
        } else {
            "the saved copy (transcript mirror)"
        }
    };
    Ok(Opened {
        session,
        project,
        target: body.seq,
        source,
        messages: read,
    })
}

pub fn show(db_path: &Path, projects_dir: &Path, id: &str, around: usize) -> Result<()> {
    let id: i64 = id
        .parse()
        .context("Invalid message id. Use the number from csr-engine recall.")?;
    let data_dir = db_path.parent().unwrap_or_else(|| Path::new("."));
    let store = PartStore::open_read(&folder(data_dir))?
        .context("Message index is missing. Run csr-engine vindex parts.")?;
    let storage = Storage::open_read_only(db_path)?;
    let opened = read_message(&storage, &store, projects_dir, data_dir, id, around)?;
    write_opened(&mut std::io::stdout().lock(), &opened)
}

fn write_opened(out: &mut impl std::io::Write, opened: &Opened) -> Result<()> {
    use crate::transcript::strip_control_chars as clean;
    writeln!(
        out,
        "Session: {} | {} | {}",
        clean(&opened.session),
        clean(agent(&opened.session)),
        clean(&opened.project)
    )?;
    writeln!(out, "Source: {}", clean(opened.source))?;
    for message in &opened.messages {
        let target = if message.seq == opened.target {
            " (selected)"
        } else {
            ""
        };
        writeln!(
            out,
            "\nMessage {}{} | {} | {} {}",
            message.seq + 1,
            target,
            clean(&local_date(&message.at)),
            message.role.label(),
            message.kind.label()
        )?;
        writeln!(out, "{}", clean(&message.text))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "reader_tests.rs"]
mod tests;
