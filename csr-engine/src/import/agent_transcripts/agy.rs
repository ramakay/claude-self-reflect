use super::{keep_message, write_snapshot};
use crate::{
    bridge::{scope, store},
    engine::Engine,
    import::{codex_rollout, RowSanitizer},
    provenance::ChunkProvenance,
    storage::{queries, Storage},
};
use anyhow::{anyhow, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&b, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift == 63 && b > 1 {
            return None;
        }
        value |= u64::from(b & 127) << shift;
        if b < 128 {
            return Some(value);
        }
    }
    None
}

/// Follow only the vendor's known length-delimited fields. In particular
/// model reasoning, system instructions and tool render buffers are opaque.
fn field<'a>(mut bytes: &'a [u8], path: &[u64]) -> Option<&'a [u8]> {
    let Some((&wanted, tail)) = path.split_first() else {
        return Some(bytes);
    };
    while !bytes.is_empty() {
        let tag = varint(&mut bytes)?;
        let len = match tag & 7 {
            0 => {
                varint(&mut bytes)?;
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut bytes)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let (payload, rest) = bytes.split_at_checked(len)?;
        if tag >> 3 == wanted && tag & 7 == 2 {
            if let Some(hit) = field(payload, tail) {
                return Some(hit);
            }
        }
        bytes = rest;
    }
    None
}
fn text<'a>(bytes: &'a [u8], path: &[u64]) -> Option<&'a str> {
    std::str::from_utf8(field(bytes, path)?)
        .ok()
        .filter(|s| !s.is_empty())
}

fn step(kind: i64, payload: &[u8]) -> Option<Value> {
    let (role, block) = match kind {
        14 => (
            "user",
            json!({"type":"text","text":text(payload,&[19,2]).or_else(||text(payload,&[19,3,1]))?}),
        ),
        15 => (
            "assistant",
            json!({"type":"text","text":text(payload,&[20,1]).or_else(||text(payload,&[20,8]))?}),
        ),
        _ => {
            let call = field(payload, &[5, 4])?;
            let input = text(call, &[3]).unwrap_or("{}");
            (
                "assistant",
                json!({"type":"tool_use","name":text(call,&[2])?,"id":text(call,&[1]),"input":serde_json::from_str::<Value>(input).unwrap_or_else(|_|json!(input))}),
            )
        }
    };
    Some(json!({"type":role,"message":{"role":role,"content":[block]}}))
}

fn reader_id(keep: &Path, id: &str) -> bool {
    fs::read_dir(keep.join("neon/sessions"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| crate::companion::paths::read_json(&e.path())["thread"]["id"].as_str() == Some(id))
}

fn enrolled(keep: &Path, id: &str) -> bool {
    if !scope::is_enabled(keep) {
        return false;
    }
    Connection::open_with_flags(store::default_path(keep), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .ok()
        .and_then(|db| {
            db.query_row(
                "select 1 from bridge_sessions where session=?1 and provider='agy'",
                [id],
                |r| r.get::<_, i32>(0),
            )
            .ok()
        })
        .is_some()
}

fn indexed(db: &Storage, projects: &Path, workspace: &Path) -> Result<bool> {
    if !workspace.is_absolute() {
        return Ok(false);
    }
    for path in workspace.ancestors().take_while(|p| p.parent().is_some()) {
        let root = path.to_string_lossy();
        let folder = projects.join(root.replace('/', "-"));
        let prefix = format!("{}/", folder.display());
        let hit=db.with_connection(|con|Ok(con.query_row(
            "select exists(select 1 from code_nodes where repo_root=?1) or exists(select 1 from import_state where file_path>=?2 and file_path<?3)",
            rusqlite::params![root,prefix,format!("{}0",folder.display())],|row|row.get::<_,bool>(0))?))?;
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Session {
    workspace: PathBuf,
    rows: Vec<Value>,
    misses: usize,
}

fn read(path: &Path, allowed: impl FnOnce(&Path) -> Result<bool>) -> Result<Option<Session>> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(150))?;
    let tx = db.transaction()?;
    let meta: Vec<u8> = tx.query_row(
        "select data from trajectory_metadata_blob where id='main'",
        [],
        |r| r.get(0),
    )?;
    let workspace = text(&meta, &[7])
        .or_else(|| text(&meta, &[1, 1]))
        .and_then(|s| reqwest::Url::parse(s).ok())
        .and_then(|u| u.to_file_path().ok())
        .unwrap_or_default();
    if !allowed(&workspace)? {
        return Ok(None);
    }
    let mut session = Session {
        workspace,
        rows: Vec::new(),
        misses: 0,
    };
    let mut sanitizer = RowSanitizer::for_derived();
    let mut stmt = tx.prepare("select idx,step_type,step_payload from steps order by idx")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let kind = row.get(1)?;
        let payload = row.get_ref(2)?.as_blob()?;
        let Some(mut message) = step(kind, payload) else {
            if matches!(kind, 14 | 15) || !matches!(kind, 17 | 23 | 101) {
                session.misses += 1
            }
            continue;
        };
        message["uuid"] = json!(format!("step-{}", row.get::<_, i64>(0)?));
        sanitizer.sanitize(&mut message);
        if keep_message(&mut message) {
            session.rows.push(message)
        }
    }
    Ok(Some(session))
}

pub(super) fn capture(engine: &Engine, path: &Path) -> Result<bool> {
    let id = path
        .file_stem()
        .and_then(|p| p.to_str())
        .context("invalid agy path")?;
    let storage = engine.storage();
    let keep = engine.data_dir().join("csr-companion");
    let result = read(path, |workspace| {
        if scope::kill_switched()
            || workspace.starts_with(keep.join("neon/work"))
            || reader_id(&keep, id)
        {
            return Ok(false);
        }
        Ok(enrolled(&keep, id) || indexed(storage, engine.projects_dir(), workspace)?)
    });
    let session = match result {
        Ok(Some(session)) => session,
        Ok(None) => return Ok(false),
        Err(e)
            if e.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
                matches!(
                    e.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                )
            }) =>
        {
            return Err(e)
        }
        Err(e) => {
            storage.bump_aux_counter("agy")?;
            return Err(e);
        }
    };
    storage.bump_aux_counter_by("agy", session.misses)?;
    write_snapshot(
        storage,
        engine.data_dir(),
        engine.projects_dir(),
        "agy",
        |emit| {
            for row in &session.rows {
                emit(row.clone())?
            }
            Ok(Some(id.into()))
        },
    )?;
    let stamp = chrono::DateTime::<chrono::Utc>::from(path.metadata()?.modified()?).to_rfc3339();
    let project = session
        .workspace
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("_unscoped");
    let sid = format!("agy:{id}");
    let chunks = codex_rollout::agent_chunks(&sid, project, &stamp, &session.rows)?;
    let mut vectors = Vec::new();
    for batch in chunks.chunks(32) {
        vectors.extend(
            engine.embeddings().embed(
                &batch
                    .iter()
                    .map(|(c, _)| c.content.as_str())
                    .collect::<Vec<_>>(),
            )?,
        );
    }
    if vectors.len() != chunks.len() {
        return Err(anyhow!("embedding batch incomplete"));
    }
    let _operation = storage.operation_lock()?;
    let fence = storage.change_fence()?;
    let old = storage.with_transaction(|tx| {
        let old = queries::get_chunk_ids_for_conversation(tx, &sid)?;
        queries::delete_chunks_for_conversation(tx, &sid)?;
        for ((c, e), v) in chunks.iter().zip(&vectors) {
            queries::insert_chunk_with_source(tx, c, v, "agy_conversation")?;
            queries::insert_chunk_provenance(
                tx,
                &c.id,
                &ChunkProvenance {
                    author: c.author,
                    source_conv_id: sid.clone(),
                    supersedes: None,
                },
            )?;
            queries::replace_chunk_evidence_in(tx, e)?;
        }
        queries::upsert_import_state_explicit(
            tx,
            &path.to_string_lossy(),
            &sid,
            chunks.len(),
            &stamp,
        )?;
        Ok(old)
    })?;
    let mut index = engine.search().blocking_write();
    if !index.defers_to_sync(false, fence) {
        for id in old {
            index.remove_chunk(&id);
        }
        for ((chunk, _), v) in chunks.into_iter().zip(vectors) {
            index.insert_chunk(chunk.id, v);
        }
    }
    Ok(true)
}
