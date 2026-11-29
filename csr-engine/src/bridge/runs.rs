//! Durable run membership survives pruning the short-lived delivery inbox.
use super::{item::BridgeItem, store};
use anyhow::Result;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS bridge_runs(run TEXT PRIMARY KEY,room TEXT NOT NULL,first_ask TEXT);
CREATE TABLE IF NOT EXISTS bridge_run_items(item TEXT PRIMARY KEY,run TEXT NOT NULL,seq INTEGER NOT NULL,kind TEXT NOT NULL,sender TEXT NOT NULL,recipient TEXT,at REAL NOT NULL,summary TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS run_items_order ON bridge_run_items(run,seq);
CREATE TABLE IF NOT EXISTS bridge_run_questions(run TEXT NOT NULL,number INTEGER NOT NULL,item TEXT NOT NULL UNIQUE,answered_at REAL,PRIMARY KEY(run,number));
CREATE TABLE IF NOT EXISTS bridge_participants(run TEXT NOT NULL,provider TEXT NOT NULL,session TEXT NOT NULL,role TEXT NOT NULL,first_seen REAL NOT NULL,last_seen REAL NOT NULL,PRIMARY KEY(run,session,role));
CREATE INDEX IF NOT EXISTS run_sessions ON bridge_participants(session,run);
CREATE TABLE IF NOT EXISTS bridge_run_migrations(version INTEGER PRIMARY KEY);";

struct Event<'a> {
    id: &'a str,
    seq: i64,
    room: &'a str,
    kind: &'a str,
    sender: &'a str,
    provider: &'a str,
    to: Option<&'a str>,
    parent: Option<&'a str>,
    at: f64,
    summary: &'a str,
    handoff: bool,
}

fn link(db: &Connection, e: Event<'_>, recipients: &[String]) -> Result<Option<String>> {
    let run = if let Some(parent) = e.parent {
        db.query_row("select i.run from bridge_run_items i join bridge_runs r using(run) where i.item=? and r.room=?",params![parent,e.room],|r|r.get(0)).optional()?
    } else {
        None
    };
    let new_task = e.kind == "task" && (e.handoff || e.to.is_some());
    let mut run: Option<String> = run;
    if run.is_none()
        && !new_task
        && matches!(
            e.kind,
            "answer" | "decision" | "turn" | "blocker" | "waiting_on"
        )
    {
        // Explicitly addressed replies follow the latest exchange in that room.
        if let Some(to) = e.to {
            run=db.query_row("select i.run from bridge_run_items i join bridge_runs r using(run) where r.room=?1 and ((i.sender=?2 and i.recipient=?3) or (i.sender=?3 and i.recipient=?2)) order by i.seq desc limit 1",params![e.room,e.sender,to],|r|r.get(0)).optional()?;
        } else if !recipients.is_empty() {
            // The hook observes final replies as broadcasts. Associate one
            // only when a single outstanding task's sender receives it.
            let mut stmt=db.prepare("select t.run,t.sender from bridge_run_items t join bridge_runs r using(run)
                where r.room=?1 and t.recipient=?2 and t.kind in ('task','ask') and t.at between ?3 and ?4
                and not exists(select 1 from bridge_run_items done where done.run=t.run and done.sender=?2 and done.kind in ('answer','turn') and done.seq>t.seq)")?;
            let candidates = stmt
                .query_map(
                    params![e.room, e.sender, e.at - super::DEFAULT_TTL_SECS, e.at],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut matching = candidates
                .into_iter()
                .filter(|(_, sender)| recipients.contains(sender));
            if let Some((candidate, _)) = matching.next() {
                if matching.next().is_none() {
                    run = Some(candidate);
                }
            }
        }
    }
    if run.is_none()
        && (new_task || (e.to.is_some() && matches!(e.kind, "ask" | "answer" | "decision")))
    {
        // Older codex exec runs often first appeared when reporting their
        // result. Preserve that observed link without inventing a first ask.
        let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, e.id.as_bytes()).to_string();
        db.execute(
            "insert or ignore into bridge_runs values(?,?,?)",
            params![
                id,
                e.room,
                matches!(e.kind, "ask" | "task").then_some(e.summary)
            ],
        )?;
        run = Some(id);
    }
    let Some(run) = run else { return Ok(None) };
    db.execute(
        "insert or ignore into bridge_run_items values(?,?,?,?,?,?,?,?)",
        params![e.id, run, e.seq, e.kind, e.sender, e.to, e.at, e.summary],
    )?;
    let participant = |session: &str, provider: &str, role: &str| -> Result<()> {
        db.execute("insert into bridge_participants values(?1,?2,?3,?4,?5,?5) on conflict(run,session,role) do update set last_seen=max(last_seen,excluded.last_seen), first_seen=min(first_seen,excluded.first_seen),provider=excluded.provider",params![run,provider,session,role,e.at])?;
        Ok(())
    };
    participant(e.sender, e.provider, "sender")?;
    for sid in
        e.to.into_iter()
            .chain(recipients.iter().map(String::as_str))
    {
        if sid == e.sender {
            continue;
        }
        let provider = db
            .query_row(
                "select provider from bridge_sessions where session=?",
                [sid],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_else(|| "unknown".into());
        participant(sid, &provider, "receiver")?;
    }
    Ok(Some(run))
}

pub(super) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    if db.query_row(
        "select exists(select 1 from bridge_run_migrations where version=1)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    {
        let mut stmt=tx.prepare("select id,seq,room,kind,origin_session,origin_provider,to_session,caused_by,observed_at,summary,data from bridge_items order by seq")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let data: Value = serde_json::from_str(r.get_ref(10)?.as_str()?).unwrap_or_default();
            let event = Event {
                id: r.get_ref(0)?.as_str()?,
                seq: r.get(1)?,
                room: r.get_ref(2)?.as_str()?,
                kind: r.get_ref(3)?.as_str()?,
                sender: r.get_ref(4)?.as_str()?,
                provider: r.get_ref(5)?.as_str()?,
                to: r.get_ref(6)?.as_str().ok(),
                parent: r.get_ref(7)?.as_str().ok(),
                at: r.get(8)?,
                summary: r.get_ref(9)?.as_str()?,
                handoff: data["handoff"] == true,
            };
            let mut select =
                tx.prepare_cached("select recipient from bridge_inbox where item_id=?")?;
            let recipients = select
                .query_map([event.id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            link(&tx, event, &recipients)?;
        }
    }
    tx.execute("insert or ignore into bridge_run_migrations values(1)", [])?;
    tx.commit()?;
    Ok(())
}

pub(super) fn record(db: &Connection, item: &mut BridgeItem, recipients: &[String]) -> Result<()> {
    let e = Event {
        id: &item.id,
        seq: item.seq,
        room: &item.room,
        kind: item.kind.as_str(),
        sender: &item.origin.session,
        provider: item.origin.provider.as_str(),
        to: item.to.as_deref(),
        parent: item.caused_by.as_deref(),
        at: item.observed_at,
        summary: &item.summary,
        handoff: item.data["handoff"] == true,
    };
    let run = link(db, e, recipients)?;
    if let Some(data) = item.data.as_object_mut() {
        let supplied = data.remove("bridge_run").is_some();
        if let Some(run) = run {
            if let Some(number) = data
                .get("question")
                .and_then(Value::as_i64)
                .filter(|n| (1..=999).contains(n))
            {
                match item.kind {
                    super::item::ItemKind::Ask => {
                        db.execute("INSERT OR IGNORE INTO bridge_run_questions(run,number,item) VALUES (?,?,?)",
                            params![run,number,item.id])?;
                    }
                    super::item::ItemKind::Answer => {
                        // A worker's numbered reply file and the durable receipt
                        // refer to the same ask, including across lead changes.
                        db.execute("UPDATE bridge_run_questions SET answered_at=?3 WHERE run=?1 AND number=?2
                            AND EXISTS(SELECT 1 FROM bridge_participants p WHERE p.run=?1 AND p.session=?4 AND p.role='lead')",
                            params![run,number,item.observed_at,item.origin.session])?;
                        db.execute("UPDATE bridge_inbox SET state='acked',acked_at=?3 WHERE item_id IN
                            (SELECT item FROM bridge_run_questions WHERE run=?1 AND number=?2 AND answered_at=?3)",
                            params![run,number,item.observed_at])?;
                    }
                    _ => {}
                }
            }
            data.insert("bridge_run".into(), json!(run));
        } else if !supplied {
            return Ok(());
        }
        db.execute(
            "update bridge_items set data=? where id=?",
            params![item.data.to_string(), item.id],
        )?;
    }
    Ok(())
}

fn opened(data: &Path) -> Option<Connection> {
    Connection::open_with_flags(
        store::default_path(&data.join("csr-companion")),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()
}

pub(super) fn set_roles(
    db: &store::BridgeStore,
    run: &str,
    lead: &super::item::Origin,
    worker: super::item::Provider,
    sid: &str,
) -> Result<()> {
    db.with_conn(|c|{
        let tx=c.transaction()?;
        for (role,provider,session) in [("lead",lead.provider,lead.session.as_str()),("worker",worker,sid)]{
            tx.execute("insert into bridge_participants values(?1,?2,?3,?4,?5,?5) on conflict(run,session,role) do update set last_seen=excluded.last_seen",params![run,provider.as_str(),session,role,store::now_secs()])?;
        }
        tx.commit()?;Ok(())
    })
}
fn bare(id: &str) -> &str {
    id.strip_prefix("agy:")
        .or_else(|| id.strip_prefix("codex:"))
        .unwrap_or(id)
}

fn related(db: &Connection, id: &str) -> Result<Vec<String>> {
    let id = bare(id);
    let mut exact = id.to_owned();
    if id.len() >= 8 && id.len() < 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        let ids=db.prepare("select distinct session from bridge_participants where substr(session,1,length(?1))=?1 limit 2")?.query_map([id],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.len() == 1 {
            exact.clone_from(&ids[0]);
        }
    }
    Ok(db
        .prepare("select distinct run from bridge_participants where session=? order by run")?
        .query_map([exact], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
fn data_dir(storage: &crate::storage::Storage) -> Option<std::path::PathBuf> {
    storage
        .with_connection(|c| {
            Ok(c.query_row(
                "select file from pragma_database_list where name='main'",
                [],
                |r| r.get::<_, String>(0),
            )?)
        })
        .ok()
        .and_then(|s| Path::new(&s).parent().map(Path::to_owned))
}

pub(crate) fn search_links(
    storage: Option<&crate::storage::Storage>,
    rows: &[crate::format::EnrichedResult],
) -> std::collections::HashMap<String, Vec<String>> {
    let mut out = std::collections::HashMap::new();
    if let Some(db) = storage.and_then(data_dir).as_deref().and_then(opened) {
        for r in rows {
            let id = &r.chunk.conversation_id;
            out.entry(id.clone())
                .or_insert_with(|| related(&db, id).unwrap_or_default());
        }
    }
    out
}

pub(crate) fn counts(storage: &crate::storage::Storage) -> Value {
    let counts=storage.with_connection(|c|Ok(c.query_row("select count(*) filter(where rel_path like 'agent-codex/%'),count(*) filter(where rel_path like 'agent-agy/%'),max(updated_at) from transcript_mirror where rel_path like 'agent-%'",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<String>>(2)?)))?)).unwrap_or_default();
    let runs = data_dir(storage)
        .as_deref()
        .and_then(opened)
        .and_then(|c| {
            c.query_row("select count(*) from bridge_runs", [], |r| {
                r.get::<_, i64>(0)
            })
            .ok()
        })
        .unwrap_or(0);
    json!({"codex_mirrored":counts.0,"agy_mirrored":counts.1,"last_capture":counts.2,"linked_runs":runs,"failures":storage.get_meta_counter("agent_capture_failures").ok().flatten().unwrap_or(0)})
}
fn detail(db: &Connection, id: &str, items: bool) -> Result<Value> {
    let first: Option<String> =
        db.query_row("select first_ask from bridge_runs where run=?", [id], |r| {
            r.get(0)
        })?;
    let parts=db.prepare("select provider,session,role,first_seen,last_seen from bridge_participants where run=? order by first_seen,session,role")?.query_map([id],|r|Ok(json!({"provider":r.get::<_,String>(0)?,"session":r.get::<_,String>(1)?,"role":r.get::<_,String>(2)?,"first_seen":r.get::<_,f64>(3)?,"last_seen":r.get::<_,f64>(4)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut run = json!({"bridge_run":id,"first_ask":first,"sessions":parts});
    if items {
        run["items"]=json!(db.prepare("select item,kind,sender,recipient,at,summary from bridge_run_items where run=? order by seq")?.query_map([id],|r|Ok(json!({"id":r.get::<_,String>(0)?,"kind":r.get::<_,String>(1)?,"from":r.get::<_,String>(2)?,"to":r.get::<_,Option<String>>(3)?,"at":r.get::<_,f64>(4)?,"summary":r.get::<_,String>(5)?})))?.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(run)
}

pub(crate) fn run(data: Option<&Path>, id: &str, offset: usize, budget: usize) -> Option<Value> {
    let id = uuid::Uuid::parse_str(id).ok()?.to_string();
    let mut value = detail(&opened(data?)?, &id, true).ok()?;
    if offset == 0 && value.to_string().chars().count() <= budget {
        return Some(value);
    }
    let mut page = json!({"bridge_run":id,"first_ask":value["first_ask"],"sessions":[],"items":[]});
    let mut cursor = 0;
    let mut remaining = budget.saturating_sub(page.to_string().chars().count() + 50);
    for key in ["sessions", "items"] {
        for row in value[key].as_array_mut()?.drain(..) {
            if cursor >= offset {
                let len = row.to_string().chars().count() + 1;
                if len > remaining {
                    if cursor == offset {
                        return Some(
                            json!({"truncated":true,"hint":"Increase budget_chars for this bridge entry"}),
                        );
                    }
                    page["next_offset"] = json!(cursor);
                    return Some(page);
                }
                remaining -= len;
                page[key].as_array_mut()?.push(row);
            }
            cursor += 1;
        }
    }
    Some(page)
}

pub(crate) fn annotate(data: Option<&Path>, id: &str, body: String, as_json: bool) -> String {
    let Some(db) = data.and_then(opened) else {
        return body;
    };
    let runs: Vec<_> = related(&db, id)
        .unwrap_or_default()
        .iter()
        .filter_map(|r| detail(&db, r, false).ok())
        .collect();
    if runs.is_empty() {
        return body;
    }
    if as_json {
        if let Ok(mut value) = serde_json::from_str::<Value>(&body) {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("bridge_runs".into(), json!(runs));
                return value.to_string();
            }
            return json!({"transcript":value,"bridge_runs":runs}).to_string();
        }
    }
    format!("{body}\nLinked agent sessions\n{}", json!(runs))
}
