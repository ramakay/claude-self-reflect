use super::{NarrativeStatus, Storage};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

pub(super) fn gather_narratives(storage: &Storage) -> NarrativeStatus {
    let summary = storage.narrative_usage_summary().unwrap_or_default();
    NarrativeStatus {
        calls_today: summary.calls_today,
        tokens_today: summary.tokens_today,
        calls_total: summary.calls_total,
        tokens_total: summary.tokens_total,
        cache_tokens_today: summary.cache_tokens_today,
        cache_tokens_total: summary.cache_tokens_total,
        last_model: summary.last_model,
        disabled: crate::narrative::narratives_disabled(),
    }
}

pub(super) fn story(db_path: &Path) -> Value {
    let spend = crate::companion::db::Db::open_path(db_path)
        .and_then(|db| crate::companion::story::story_spend(&db, crate::companion::paths::now()))
        .ok();
    let latest = db_path
        .parent()
        .and_then(|dir| {
            let db = Connection::open_with_flags(
                dir.join("csr-companion/companion.db"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .ok()?;
            db.query_row(
                "SELECT sid,value FROM kv WHERE key='storyWhy' ORDER BY at DESC LIMIT 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        })
        .and_then(|(sid, raw)| {
            let mut reason = serde_json::from_str::<Value>(&raw).ok()?;
            reason.as_object_mut()?.insert("session".into(), json!(sid));
            Some(reason)
        });
    json!({"list_usd_24h":spend.and_then(|s|s.usd_24h),"storyWhy":latest})
}

#[cfg(test)]
#[test]
fn story_status_counts_only_the_last_day_and_names_the_latest_session_decision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("csr-engine.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE narrative_usage(id INTEGER,ts TEXT,model TEXT,call_site TEXT,input_tokens INTEGER,output_tokens INTEGER,cache_read_tokens INTEGER,cache_creation_tokens INTEGER);
        INSERT INTO narrative_usage VALUES(1,'2000-01-01T00:00:00Z','unknown','story',100,0,0,0);
        INSERT INTO narrative_usage VALUES(2,strftime('%Y-%m-%dT%H:%M:%SZ','now'),'claude-haiku-4-5','story',1000,100,0,0);").unwrap();
    let keep = dir.path().join("csr-companion");
    std::fs::create_dir(&keep).unwrap();
    let kv = Connection::open(keep.join("companion.db")).unwrap();
    kv.execute_batch(
        r#"CREATE TABLE kv(sid TEXT,key TEXT,value TEXT,at REAL);
        INSERT INTO kv VALUES('s','storyWhy','{"why":"Why(DayCap)","at":123}',123);"#,
    )
    .unwrap();
    let status = story(&path);
    assert!(status["list_usd_24h"].as_f64().unwrap() > 0.);
    assert_eq!(status["storyWhy"]["why"], "Why(DayCap)");
    assert_eq!(status["storyWhy"]["session"], "s");
}
