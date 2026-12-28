use super::{
    agy_index, keep_message,
    mirror_tail::{Boundary, Saved, Writer},
};
use crate::{
    bridge::{scope, store},
    engine::Engine,
    import::RowSanitizer,
    storage::{queries, Storage},
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn varint(bytes: &mut &[u8]) -> Option<u64> {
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

/// Read only response steps from the live Antigravity transcript. The final
/// row can still change, so the caller rereads it on the next pass.
pub(crate) fn loop_steps(
    path: &Path,
    from: Option<i64>,
    mut visit: impl FnMut(i64, &str),
) -> Result<()> {
    // On macOS a temporary or redirected parent can contain a symlink.
    // Resolve the parent but keep SQLite's no-follow check on the database.
    let parent = path.parent().context("agy transcript has no parent")?;
    let name = path.file_name().context("agy transcript has no filename")?;
    let path = parent.canonicalize()?.join(name);
    let db = open(&path, OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.busy_timeout(std::time::Duration::from_millis(50))?;
    let mut stmt = db.prepare(
        "select idx, step_payload from steps where step_type=15
         and idx >= coalesce(?1, (select max(idx) from steps where step_type=15))
         order by idx limit 32",
    )?;
    let mut rows = stmt.query([from])?;
    while let Some(row) = rows.next()? {
        let payload = row.get_ref(1)?.as_blob()?;
        if let Some(response) = text(payload, &[20, 1]).or_else(|| text(payload, &[20, 8])) {
            visit(row.get(0)?, response);
        }
    }
    Ok(())
}

fn step<'a>(kind: i64, payload: &'a [u8], mapped: &mut Vec<&'a str>) -> Option<Value> {
    let mut take = |bytes: &'a [u8], path: &[u64]| {
        let value = text(bytes, path)?;
        mapped.push(value);
        Some(value)
    };
    let (role, block) = match kind {
        14 => (
            "user",
            json!({"type":"text","text":take(payload,&[19,2]).or_else(||take(payload,&[19,3,1]))?}),
        ),
        15 => (
            "assistant",
            json!({"type":"text","text":take(payload,&[20,1]).or_else(||take(payload,&[20,8]))?}),
        ),
        _ => {
            let call = field(payload, &[5, 4])?;
            let name = take(call, &[2])?;
            let input = take(call, &[3]).unwrap_or("{}");
            (
                "assistant",
                json!({"type":"tool_use","name":name,"id":take(call,&[1]),"input":serde_json::from_str::<Value>(input).unwrap_or_else(|_|json!(input))}),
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
    #[cfg(test)]
    note_policy_open();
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

// An agy file can appear before the bridge hook enrolls it. Include
// eligibility in the checkpoint so enrollment alone can trigger indexing.
pub(super) fn policy(engine: &Engine, path: &Path) -> Result<&'static str> {
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context("invalid agy path")?;
    let db = engine.storage();
    let keep = engine.data_dir().join("csr-companion");
    if db.get_meta(&format!("agent_reader:agy:{id}"))?.is_some() || reader_id(&keep, id) {
        return Ok("reader");
    }
    if scope::kill_switched() {
        return Ok("mirror");
    }
    if enrolled(&keep, id) {
        return Ok("index");
    }
    let workspace = db
        .get_meta(&format!("agent_workspace:agy:{id}"))?
        .unwrap_or_default();
    Ok(
        if indexed(db, engine.projects_dir(), Path::new(&workspace))? {
            "index"
        } else {
            "mirror"
        },
    )
}

pub(crate) fn indexed(db: &Storage, projects: &Path, workspace: &Path) -> Result<bool> {
    if !workspace.is_absolute() {
        return Ok(false);
    }
    for path in workspace.ancestors().take_while(|p| p.parent().is_some()) {
        let hit = db.with_connection(|con| indexed_ancestor(con, projects, path))?;
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn indexed_ancestor(con: &Connection, projects: &Path, path: &Path) -> Result<bool> {
    let root = path.to_string_lossy();
    let folder = projects.join(root.replace('/', "-"));
    let prefix = format!("{}/", folder.display());
    Ok(con.prepare_cached(
        "select exists(select 1 from code_nodes where repo_root=?1) or exists(select 1 from import_state where file_path>=?2 and file_path<?3)",
    )?.query_row(rusqlite::params![root,prefix,format!("{}0",folder.display())], |row| row.get::<_,bool>(0))?)
}

struct Session {
    workspace: PathBuf,
    rows: Vec<Value>,
    mutable_from: usize,
    misses: usize,
    unreadable_text: bool,
}

struct Decoded {
    message: Option<Value>,
    other: Option<Value>,
    unmapped: bool,
    unreadable: bool,
}

fn decode(kind: i64, payload: &[u8], sanitizer: &mut RowSanitizer) -> Decoded {
    let mut mapped = Vec::new();
    let message = step(kind, payload, &mut mapped);
    let unmapped = message.is_none();
    let unknown = super::agy_wire::strings(payload, &mapped);
    let unreadable = unmapped && unknown.is_empty();
    let message = message.and_then(|mut row| {
        sanitizer.sanitize(&mut row);
        keep_message(&mut row).then_some(row)
    });
    let other = (unmapped || !unknown.is_empty()).then(|| {
        let mut strings = Vec::new();
        for value in unknown {
            let mut row = json!({"type":"user","message":{"content":value}});
            sanitizer.sanitize(&mut row);
            if keep_message(&mut row) {
                strings.push(row["message"]["content"].take());
            }
        }
        json!({"type":"unrecognized","agy_step_type":kind,"strings":strings})
    });
    Decoded {
        message,
        other,
        unmapped,
        unreadable,
    }
}

/// Even a read-only open makes a `-wal` and a `-shm` beside a closed database. The watcher
/// sees them and reads the session again, without end. A database in WAL mode (bytes 18 and
/// 19 are 2) without a `-wal` is open nowhere, so SQLite can take it as it lies. A write that
/// starts meanwhile is a new event.
fn open(path: &Path, more: OpenFlags) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | more;
    if !path.with_extension("db-wal").exists() {
        let mut head = [0; 20];
        fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))?;
        let url = reqwest::Url::from_file_path(path);
        if let (Ok(mut url), [2, 2]) = (url, &head[18..]) {
            url.set_query(Some("immutable=1"));
            let flags = flags | OpenFlags::SQLITE_OPEN_URI;
            return Ok(Connection::open_with_flags(url.as_str(), flags)?);
        }
    }
    Ok(Connection::open_with_flags(path, flags)?)
}

fn read(path: &Path, allowed: impl FnOnce(&Path) -> Result<bool>) -> Result<Option<Session>> {
    #[cfg(test)]
    POLICY_IO.with(|c| {
        let (opens, reads) = c.get();
        c.set((opens, reads + 1));
    });
    let mut db = open(path, OpenFlags::empty())?;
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
        mutable_from: 0,
        misses: 0,
        unreadable_text: false,
    };
    let mut sanitizer = RowSanitizer::for_derived();
    let mut stmt = tx.prepare("select idx,step_type,step_payload from steps order by idx")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        session.mutable_from = session.rows.len();
        let kind = row.get(1)?;
        let payload = row.get_ref(2)?.as_blob()?;
        let decoded = decode(kind, payload, &mut sanitizer);
        if let Some(mut message) = decoded.message {
            message["uuid"] = json!(format!("step-{}", row.get::<_, i64>(0)?));
            session.rows.push(message);
        }
        if decoded.unmapped && decoded.unreadable {
            session.misses += 1;
            // A complete numeric/binary step has no text to save. Only damage or
            // a missing speaker's text makes replacing the last good snapshot unsafe.
            session.unreadable_text |=
                matches!(kind, 14 | 15) || !super::agy_wire::complete_frame(payload);
        }
        if let Some(other) = decoded.other {
            session.rows.push(other);
        }
    }
    Ok(Some(session))
}

#[cfg(test)]
thread_local! {
    pub(super) static POLICY_IO: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
pub(super) fn note_policy_open() {
    POLICY_IO.with(|c| {
        let (opens, reads) = c.get();
        c.set((opens + 1, reads));
    });
}

pub(super) fn pane_rows(path: &Path, keep: &Path) -> Result<Vec<Value>> {
    let session = read(path, |workspace| {
        Ok(!workspace.starts_with(keep.join("neon/work")))
    })?
    .context("reader workspace")?;
    anyhow::ensure!(!session.unreadable_text, "incomplete agy transcript");
    Ok(session.rows)
}

fn unindex_reader(engine: &Engine, sid: &str) -> Result<()> {
    let storage = engine.storage();
    let _guard = storage.operation_lock()?;
    let fence = storage.change_fence()?;
    let old = storage.with_immediate_transaction(|tx| {
        let ids = queries::get_chunk_ids_for_conversation(tx, sid)?;
        if !ids.is_empty() {
            queries::purge_conversation(tx, sid)?;
        }
        Ok(ids)
    })?;
    if !old.is_empty() {
        let mut index = engine.search().blocking_write();
        if !index.defers_to_sync(false, fence) {
            for id in old {
                index.remove_chunk(&id);
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Snapshot {
    stable: Boundary,
    saved: Saved,
}

pub(super) struct Cursor {
    session: Session,
    mirror: Option<Snapshot>,
    index: Option<agy_index::Cursor>,
}

fn mirror(
    engine: &Engine,
    rel: &str,
    session: &Session,
    prior: Option<&Cursor>,
    reusable: usize,
) -> Result<Option<Snapshot>> {
    if crate::mirror::mirror_disabled() {
        return Ok(None);
    }
    let mut start = 0;
    let mut prefix = None;
    if let Some(cursor) = prior {
        if let Some(snapshot) = cursor.mirror.as_ref() {
            if let Some(file) = snapshot
                .saved
                .open(engine.storage(), engine.data_dir(), rel)?
            {
                let previous = &cursor.session;
                if reusable == previous.rows.len()
                    && reusable == session.rows.len()
                    && previous.mutable_from == session.mutable_from
                {
                    return Ok(Some(snapshot.clone()));
                }
                // The most recent vendor step can be amended in place. Once it
                // matches and falls before the new tail, its frame can be kept.
                if previous.rows.len() <= reusable && previous.rows.len() <= session.mutable_from {
                    start = previous.rows.len();
                    prefix = Some((file, &snapshot.saved.end, &snapshot.saved.end));
                } else if previous.mutable_from <= reusable
                    && previous.mutable_from <= session.mutable_from
                {
                    start = previous.mutable_from;
                    prefix = Some((file, &snapshot.stable, &snapshot.saved.end));
                }
            }
        }
    }
    let rebuilt = prefix.is_none();
    let mut writer = Writer::new(engine.data_dir(), prefix)?;
    let mut write = |rows: &[Value]| {
        writer.encode(|emit| {
            for row in rows {
                emit(row.clone())?;
            }
            Ok(())
        })
    };
    let stable = write(&session.rows[start..session.mutable_from])?;
    write(&session.rows[session.mutable_from..])?;
    if rebuilt && writer.matches_installed(engine, rel)? {
        // Recover the checkpoint without replacing the durable mirror. Its
        // zstd frame boundaries may differ from the rebuilt snapshot's.
        return Ok(None);
    }
    Ok(Some(Snapshot {
        stable,
        saved: writer.install(engine, rel)?,
    }))
}

pub(super) fn capture(engine: &Engine, path: &Path, prior: &mut Option<Cursor>) -> Result<bool> {
    let id = path
        .file_stem()
        .and_then(|p| p.to_str())
        .context("invalid agy path")?;
    let storage = engine.storage();
    let keep = engine.data_dir().join("csr-companion");
    // The reader's own conversation belongs to agy, not to CSR's session library. Refuse it from
    // the workspace envelope before decoding any of its session text or writing a mirror.
    let result = read(path, |workspace| {
        Ok(!scope::is_neon_workspace(&keep, workspace))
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
    let tag = format!("agent_reader:agy:{id}");
    storage.set_meta(
        &format!("agent_workspace:agy:{id}"),
        &session.workspace.to_string_lossy(),
    )?;
    let reader = session.workspace.starts_with(keep.join("neon/work"))
        || reader_id(&keep, id)
        || storage.get_meta(&tag)?.is_some();
    let sid = format!("agy:{id}");
    if reader {
        storage.set_meta(&tag, "neon-dreamer")?;
        unindex_reader(engine, &sid)?;
    }
    // Preserve the last good transcript when a vendor text field moves. On
    // first capture the available rows still become a scrubbed mirror.
    let rel = format!("agent-agy/{id}.jsonl");
    if session.unreadable_text && storage.mirror_row(&rel)?.is_some() {
        return Ok(true);
    }
    anyhow::ensure!(
        crate::companion::paths::valid_id(id),
        "invalid vendor session id"
    );
    let reusable = prior.as_ref().map_or(0, |old| {
        old.session
            .rows
            .iter()
            .zip(&session.rows)
            .take_while(|(a, b)| a == b)
            .count()
    });
    let mirror = mirror(engine, &rel, &session, prior.as_ref(), reusable)?;
    let index = if !reader
        && !scope::kill_switched()
        && (enrolled(&keep, id) || indexed(storage, engine.projects_dir(), &session.workspace)?)
    {
        let project = session
            .workspace
            .to_str()
            .and_then(crate::search::cross_project::resolve_project_from_cwd)
            .unwrap_or_else(|| "_unscoped".to_string());
        let previous = prior
            .as_ref()
            .filter(|old| old.session.workspace == session.workspace)
            .and_then(|old| old.index.as_ref())
            .map(|index| (index, reusable));
        Some(agy_index::update(
            engine,
            path,
            &sid,
            &project,
            &session.rows,
            session.mutable_from,
            previous,
        )?)
    } else {
        None
    };
    *prior = Some(Cursor {
        session,
        mirror,
        index,
    });
    Ok(true)
}

/// Corpus audit prints counts and byte totals only. Run against consistent, read-only vendor copies.
#[cfg(test)]
#[test]
#[ignore = "requires CSR_AGY_AUDIT_DIR containing vendor DB copies"]
fn measure_vendor_wire_text() -> Result<()> {
    let directory = std::env::var_os("CSR_AGY_AUDIT_DIR").context("missing corpus path")?;
    let mut counts = std::collections::BTreeMap::<i64, [u64; 5]>::new();
    let mut databases = 0;
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if !path.extension().is_some_and(|s| s == "db") {
            continue;
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut stmt = conn.prepare("select step_type,step_payload from steps order by idx")?;
        let mut rows = stmt.query([])?;
        let mut sanitizer = RowSanitizer::for_derived();
        while let Some(row) = rows.next()? {
            let kind = row.get(0)?;
            let payload = row.get_ref(1)?.as_blob()?;
            let d = decode(kind, payload, &mut sanitizer);
            let stats = counts.entry(kind).or_default();
            stats[0] += 1;
            stats[1] += u64::from(d.unmapped);
            stats[2] += u64::from(d.unreadable);
            stats[3] += payload.len() as u64;
            for row in d.message.iter().chain(d.other.iter()) {
                let bytes = serde_json::to_vec(row)?;
                let clean: Value = serde_json::from_slice(&crate::mirror::scrub_line(&bytes))?;
                if let Some(strings) = clean["strings"].as_array() {
                    stats[4] += strings
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.len() as u64)
                        .sum::<u64>();
                } else {
                    let block = &clean["message"]["content"][0];
                    for key in ["text", "name", "id", "input"] {
                        if let Some(value) = block.get(key).filter(|v| !v.is_null()) {
                            stats[4] += value
                                .as_str()
                                .map_or_else(|| value.to_string().len(), str::len)
                                as u64;
                        }
                    }
                }
            }
        }
        databases += 1;
    }
    println!("AGY_CORPUS databases={databases} by_type={counts:?}");
    Ok(())
}
