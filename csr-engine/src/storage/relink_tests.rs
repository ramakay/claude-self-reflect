use crate::storage::Storage;
use rusqlite::{params, Connection};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

fn populate(db: &Connection, n: i64) -> anyhow::Result<()> {
    db.execute(
        "WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<?1)
         INSERT INTO provenance_events
         SELECT 'e'||i, 'root', 'm'||i, i, 'user_message', 3, NULL, 'jsonl', NULL, 'now' FROM seq",
        [n],
    )?;
    db.execute_batch(
        "INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust)
           SELECT event_id,conversation_id,'p','now','body',1,3 FROM provenance_events;
         INSERT INTO chunk_provenance SELECT id,'user','root',NULL FROM chunks;
         INSERT INTO chunk_spans SELECT id,id,0,4,'hash' FROM chunks;",
    )?;
    Ok(())
}

#[test]
fn relink_append_does_not_walk_history() -> anyhow::Result<()> {
    let store = Storage::open_memory()?;
    install(&store)?;
    store.with_connection(|db| {
        populate(db, 4000)?;
        // A bound child needs no spawn lookup, even on the first append
        // after upgrade, before an unresolved receipt has been cached.
        db.execute_batch(
            "UPDATE provenance_events SET conversation_id='child',parent_event_id='e1'
                 WHERE seq>2000;
             UPDATE chunks SET conversation_id='child',is_sidechain=1
                 WHERE id IN (SELECT event_id FROM provenance_events WHERE seq>2000);",
        )?;
        Ok(())
    })?;
    store.relink_conversation("root")?;
    let steps = Arc::new(AtomicUsize::new(0));
    let seen = steps.clone();
    {
        let mut db = store.conn.lock()?;
        db.progress_handler(
            100,
            Some(move || {
                seen.fetch_add(1, Ordering::Relaxed);
                false
            }),
        )?;
        db.execute_batch(
            "INSERT INTO provenance_events VALUES('tail','root','tail',4001,'user_message',1,NULL,'jsonl',NULL,'now');
             INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust)
             VALUES('tail','root','p','now','body',1,3);
             INSERT INTO chunk_spans VALUES('tail','tail',0,4,'hash');"
        )?;
    }
    store.relink_conversation("root")?;
    assert_eq!(store.get_chunk_min_trust("tail")?.as_i64(), 1);
    assert_eq!(store.relink_conversation("root")?, 0);
    let cost = steps.load(Ordering::Relaxed);
    eprintln!("append and idle relink: {cost} hundred VM steps");
    assert!(cost < 250, "single append + idle cost {cost} hundred steps");
    Ok(())
}

fn snapshot(db: &Connection) -> anyhow::Result<Vec<String>> {
    let mut statement = db.prepare(
        "SELECT json_array('e',event_id,trust_tier,parent_event_id) FROM provenance_events
         UNION ALL SELECT json_array('c',id,min_trust) FROM chunks
         UNION ALL SELECT json_array('r',id,min_trust) FROM reflections ORDER BY 1",
    )?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[test]
fn relink_matches_full_after_each_import() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("child.jsonl");
    std::fs::write(&file, r#"{"parentUuid":"spawn"}"#)?;
    let receipt = format!("{}#byte=0", file.display());
    let storage = Storage::open_memory()?;
    install(&storage)?;
    storage.relink_conversation("initial")?;
    let mut rng = 0x51a2_f034_7811_9901u64;
    let mut pick = |limit: usize| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng as usize % limit
    };
    storage.with_connection(|db| {
        for case in 0..4096 {
            let prefix = if case < 2048 { "" } else { "codex:" };
            db.execute_batch("SAVEPOINT family")?;
            let n = 3 + pick(5);
            let mut parents = vec![0, 0, 0];
            parents.extend((3..n).map(&mut pick));
            let mut order: Vec<_> = (0..n).collect();
            for i in (1..n).rev() {
                order.swap(i, pick(i + 1));
            }
            order.extend((0..n + 3).map(|_| pick(n)));
            let mut present = vec![false; n];
            for (step, &i) in order.iter().enumerate() {
                let conv = format!("{prefix}s{i}");
                let p = parents[i];
                let parent = format!("{prefix}s{p}");
                let ordinal = if present[i] { pick(3) } else { 0 };
                let event = format!("e{i}-{ordinal}");
                let chunk = format!("c{i}-{}", pick(2));
                let linked = (i > 0 && present[p] && pick(2) == 0).then(|| format!("e{p}-0"));
                let key = if pick(3) == 0 { "spawn" } else { "other" };
                let path = (pick(2) == 0).then_some(&receipt);
                db.execute(
                    "INSERT INTO provenance_events VALUES(?1,?2,?3,0,'assistant_message',?4,?5,'jsonl',?6,'now')
                     ON CONFLICT(event_id) DO UPDATE SET trust_tier=min(trust_tier,excluded.trust_tier),
                     parent_event_id=coalesce(parent_event_id,excluded.parent_event_id),
                     receipt_ref=coalesce(receipt_ref,excluded.receipt_ref)",
                    params![event,conv,key,pick(6) as i64,linked,path],
                )?;
                db.execute(
                    "INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust,is_sidechain)
                     VALUES(?1,?2,'p','now',?3,1,5,?4)
                     ON CONFLICT(id) DO UPDATE SET content=excluded.content,min_trust=5,is_sidechain=excluded.is_sidechain",
                    params![chunk,conv,format!("body{step}"),i!=0 && pick(5)!=0],
                )?;
                db.execute("INSERT OR REPLACE INTO chunk_provenance VALUES(?1,'assistant',?2,NULL)",
                    params![chunk, parent])?;
                db.execute("DELETE FROM chunk_spans WHERE chunk_id=?1", [&chunk])?;
                db.execute("INSERT INTO chunk_spans VALUES(?1,?2,0,4,'hash')",params![chunk,event])?;
                if !present[i] {
                    let hash = crate::provenance::content_hash(&format!("body{step}"));
                    db.execute("INSERT INTO reflections(id,content,timestamp,min_trust)
                                VALUES(?1,'derived','now',5)", [&chunk])?;
                    db.execute(
                        "INSERT INTO provenance_events VALUES('snap'||?1,'artifact-input','snapshot',0,
                         'mixed_chunk',5,NULL,'artifact_input',
                         json_object('kind','chunk','id',?1,'content_hash',?2),'now')",
                        params![chunk, hash],
                    )?;
                    db.execute("INSERT INTO artifact_derivations
                                VALUES('reflection',?1,0,7,'snap'||?1,?1,0,4)", [&chunk])?;
                }
                present[i] = true;
                db.execute_batch("SAVEPOINT old_pass")?;
                super::relink_conversations(db, std::slice::from_ref(&conv))?;
                let expected = snapshot(db)?;
                db.execute_batch("ROLLBACK TO old_pass; RELEASE old_pass")?;
                super::advance(db, std::slice::from_ref(&conv))?;
                assert_eq!(snapshot(db)?, expected, "case {case}, step {step}, parents {parents:?}, order {order:?}");
            }
            db.execute_batch("ROLLBACK TO family; RELEASE family")?;
        }
        Ok(())
    })
}

#[test]
fn relink_checks_a_late_snapshot_even_when_no_chunk_changed() -> anyhow::Result<()> {
    let store = Storage::open_memory()?;
    install(&store)?;
    store.with_connection(|db| populate(db, 2))?;
    store.relink_conversation("root")?;
    store.with_connection(|db| {
        db.execute_batch(
            "INSERT INTO provenance_events VALUES('late','artifact-input','snapshot',0,
               'mixed_chunk',5,NULL,'artifact_input',
               json_object('kind','chunk','id','e1','content_hash','previous-body'),'now');
             SAVEPOINT reference;",
        )?;
        super::relink_conversations(db, &["root".into()])?;
        let expected = snapshot(db)?;
        db.execute_batch("ROLLBACK TO reference; RELEASE reference")?;
        super::advance(db, &["root".into()])?;
        assert_eq!(snapshot(db)?, expected);
        Ok(())
    })
}

#[test]
fn relink_retries_after_rollback_on_a_different_connection() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("import.db");
    let storage = Storage::open(&path)?;
    install(&storage)?;
    storage.with_connection(|db| {
        populate(db, 2)?;
        db.execute_batch(
            "UPDATE provenance_events SET conversation_id='child',parent_event_id='e1' WHERE event_id='e2';
             UPDATE chunks SET conversation_id='child' WHERE id='e2';"
        )?;
        Ok(())
    })?;
    storage.relink_conversation("root")?;
    let writer = Storage::open(&path)?;
    writer.with_connection(|db| {
        db.execute(
            "UPDATE provenance_events SET trust_tier=1 WHERE event_id='e1'",
            [],
        )?;
        Ok(())
    })?;
    drop(writer);
    storage.with_connection(|db| {
        db.execute_batch(
            "CREATE TEMP TRIGGER abort_tail BEFORE UPDATE OF min_trust ON chunks WHEN OLD.id='e2'
             BEGIN SELECT RAISE(ABORT,'retry'); END;",
        )?;
        Ok(())
    })?;
    assert!(storage.relink_conversation("root").is_err());
    assert_eq!(storage.get_chunk_min_trust("e2")?.as_i64(), 3);
    drop(storage);
    let retry = Storage::open(&path)?;
    retry.relink_conversation("root")?;
    assert_eq!(retry.get_chunk_min_trust("e2")?.as_i64(), 1);
    assert_eq!(retry.relink_conversation("root")?, 0);
    Ok(())
}

fn install(store: &Storage) -> anyhow::Result<()> {
    while store.import_index_step()? {}
    Ok(())
}

#[test]
fn next_open_and_hook_import_do_not_build_indexes() -> anyhow::Result<()> {
    let s = Storage::open_memory()?;
    s.with_connection(|db| populate(db, 10))?;
    s.relink_conversation("root")?;
    s.with_connection(|db| {
        let names:String=db.query_row("SELECT coalesce(group_concat(name),'') FROM sqlite_schema WHERE name GLOB 'relink_*' OR name IN ('idx_import_stamp','idx_nodes_session','idx_dreams_session','idx_corrections_session','idx_confirmed_event')",[],|r|r.get(0))?;
        assert_eq!(names,"");
        Ok(())
    })
}

#[test]
fn next_bulk_unread_and_deleted_sessions() -> anyhow::Result<()> {
    let s = Storage::open_memory()?;
    install(&s)?;
    s.with_connection(|db|{
        db.execute_batch("WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<2000)
        INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,source)
        SELECT 'c'||i,'s'||i,'p','now','text',1,CASE i%5 WHEN 0 THEN 'plan' WHEN 1 THEN 'codex_rollout' WHEN 2 THEN 'sidechain' WHEN 3 THEN 'task' ELSE 'conversation' END FROM seq;
        INSERT INTO provenance_events SELECT id,conversation_id,id,0,'assistant_message',2,NULL,'jsonl',NULL,'now' FROM chunks;
        INSERT INTO chunk_provenance SELECT id,'assistant',conversation_id,NULL FROM chunks;
        INSERT INTO chunk_spans SELECT id,id,0,1,'hash' FROM chunks;
        INSERT INTO reflections(id,content,timestamp) SELECT id,'text','now' FROM chunks;
        INSERT INTO provenance_events SELECT 'ref'||id,'artifact-input',id,0,'mixed_chunk',1,NULL,'artifact_input',json_object('kind','chunk','id',id),'now' FROM chunks;
        UPDATE chunks SET min_trust=2;")?;
        let count=|| db.query_row("SELECT count(*) FROM relink_dirty",[],|r|r.get::<_,i64>(0));
        let peak=count()?;
        super::advance(db,&["s1".into()])?;
        db.execute_batch("UPDATE chunks SET content='new';DELETE FROM chunk_provenance;DELETE FROM chunks;")?;
        let left:i64=db.query_row("SELECT (SELECT count(*) FROM relink_dirty)+(SELECT count(*) FROM relink_ready WHERE conv LIKE 's%')+(SELECT count(*) FROM relink_path)+(SELECT count(*) FROM relink_receipt)",[],|r|r.get(0))?;
        eprintln!("bulk peak {peak} after delete {left}");
        assert_eq!((peak,left),(0,0));
        Ok(())
    })
}

#[test]
fn round3_auxiliary_sessions_drain_changes() -> anyhow::Result<()> {
    let s = Storage::open_memory()?;
    install(&s)?;
    s.with_connection(|db| {
        for id in ["plan:one", "codex:two"] {
            db.execute(
                "INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count)
                 VALUES(?1,?1,'p','now','body',1)",
                [id],
            )?;
            compare(db, id)?;
            db.execute("UPDATE chunks SET content='again' WHERE id=?1", [id])?;
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM relink_dirty WHERE conv=?1",
                    [id],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            compare(db, id)?;
        }
        let n: i64 = db.query_row("SELECT count(*) FROM relink_dirty", [], |r| r.get(0))?;
        assert_eq!(n, 0);
        Ok(())
    })
}

#[test]
fn next_first_child_leaves_ready_root_alone() -> anyhow::Result<()> {
    let s = Storage::open_memory()?;
    s.with_connection(|db| populate(db, 4000))?;
    install(&s)?;
    s.relink_conversation("root")?;
    let steps = Arc::new(AtomicUsize::new(0));
    let ticks = steps.clone();
    let mut db = s.conn.lock()?;
    db.progress_handler(
        100,
        Some(move || {
            ticks.fetch_add(1, Ordering::Relaxed);
            false
        }),
    )?;
    db.execute_batch("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust,is_sidechain)
                    VALUES('c','child','p','now','text',1,5,1);
                    INSERT INTO chunk_provenance VALUES('c','assistant','root',NULL);
                    INSERT INTO provenance_events VALUES('child','child','child',0,'assistant_message',5,'e1','jsonl',NULL,'now');
                    INSERT INTO chunk_spans VALUES('c','child',0,4,'hash');")?;
    super::advance(&db, &["root".into()])?;
    let cost = steps.load(Ordering::Relaxed);
    assert_eq!(
        db.query_row("SELECT min_trust FROM chunks WHERE id='c'", [], |r| r
            .get::<_, i64>(0))?,
        3
    );
    assert!(cost < 250, "new child cost {cost} hundred steps");
    Ok(())
}

#[test]
fn next_defensive_copy_and_no_shadow_schema() -> anyhow::Result<()> {
    let s = Storage::open_memory()?;
    install(&s)?;
    let dir = tempfile::tempdir()?;
    s.with_connection(|db|{
        db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE,true)?;
        let n:i64=db.query_row("SELECT count(*) FROM sqlite_schema WHERE type IN ('index','trigger') AND (tbl_name GLOB 'chunks_fts_*' OR tbl_name GLOB 'reflections_fts_*') AND sql IS NOT NULL",[],|r|r.get(0))?;
        assert_eq!(n,0);
        db.execute("VACUUM INTO ?1",[dir.path().join("copy.db").to_string_lossy().as_ref()])?;
        Ok(())
    })
}

pub(crate) fn compare(db: &Connection, seed: &str) -> anyhow::Result<()> {
    let seeds = [seed.to_string()];
    db.execute_batch("SAVEPOINT oracle")?;
    super::relink_conversations(db, &seeds)?;
    let expected = snapshot(db)?;
    db.execute_batch("ROLLBACK TO oracle; RELEASE oracle")?;
    super::advance(db, &seeds)?;
    assert_eq!(expected, snapshot(db)?);
    Ok(())
}

#[test]
fn round3_always_active_install_resumes_and_yields_to_imports() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("busy.db");
    let mut s = Storage::open(&path)?;
    let baseline = s.with_connection(|db| {
        Ok(db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='index'",
            [],
            |r| r.get::<_, i64>(0),
        )?)
    })?;
    let first = 1_800_000_000;
    let mut commits = Vec::new();
    let mut done = false;
    for sec in (0..86400).step_by(20) {
        if sec == 10800 || sec == 21720 {
            drop(s);
            s = Storage::open(&path)?;
        }
        if sec == 21600 {
            let writer = Storage::open(&path)?;
            let _import = writer.operation_lock()?;
            assert!(!s.service_step(first + sec, false)?);
        } else if sec == 21620 {
            let writer = Connection::open(&path)?;
            writer.execute_batch("BEGIN IMMEDIATE")?;
            assert!(!s.service_step(first + sec, false)?);
        } else if !done {
            done = s.service_step(first + sec, false)?;
        }
        if !done || sec % 3600 == 0 {
            let count = s.with_connection(|db| {
                Ok(db.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE type='index'",
                    [],
                    |r| r.get::<_, i64>(0),
                )?)
            })?;
            if !done && count > baseline + commits.len() as i64 {
                assert_eq!(count, baseline + commits.len() as i64 + 1);
                assert!(sec > 21620 && commits.last().is_none_or(|last| sec - last >= 60));
                commits.push(sec);
            }
        }
    }
    eprintln!("busy install commits {commits:?}");
    assert!(done);
    assert_eq!(commits.len(), super::delta::INDEXES.len());
    s.with_connection(|db| {
        for &(name, _) in super::delta::INDEXES {
            assert!(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name=?1)",
                [name],
                |r| r.get::<_, bool>(0)
            )?);
        }
        assert_eq!(
            crate::storage::queries::get_meta(db, "relink_delta_v1")?.as_deref(),
            Some("1")
        );
        Ok(())
    })
}

#[test]
fn next_install_restores_after_each_commit_and_preserves_pre_marker_data() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("resume.db");
    let s = Storage::open(&path)?;
    s.with_connection(|db| populate(db, 3))?;
    drop(s);
    let mut steps = 0;
    loop {
        let writer = Storage::open(&path)?;
        let more = writer.import_index_step()?;
        drop(writer);
        let importer = Storage::open(&path)?;
        importer.with_connection(|db| {
            let marked: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM meta WHERE key='relink_delta_v1')",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(marked, !more);
            let active: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='relink_new_event')",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(active, marked);
            db.execute(
                "UPDATE provenance_events SET trust_tier=1 WHERE event_id='e1'",
                [],
            )?;
            db.execute("UPDATE chunks SET min_trust=3 WHERE id='e1'", [])?;
            compare(db, "root")?;
            Ok(())
        })?;
        if !more {
            break;
        }
        steps += 1;
        assert!(steps <= 9);
    }
    assert!(steps >= 4);
    Ok(())
}

#[test]
fn next_legacy_writer_overflow_and_replace() -> anyhow::Result<()> {
    let s = Storage::open_memory()?;
    install(&s)?;
    s.with_connection(|db| {
        populate(db, 4100)?;
        compare(db, "root")?;
        db.execute_batch(
            "UPDATE chunks SET min_trust=5;
             UPDATE chunks SET is_sidechain=1 WHERE id='e1';
             INSERT OR REPLACE INTO chunk_provenance VALUES('e1','assistant','old',NULL);
             INSERT OR REPLACE INTO chunk_provenance VALUES('e1','assistant','new',NULL);",
        )?;
        let n: i64 = db.query_row("SELECT count(*) FROM relink_dirty", [], |r| r.get(0))?;
        assert!(n <= 4096);
        compare(db, "root")?;
        let edge: (String, i64) = db.query_row(
            "SELECT parent,n FROM relink_path WHERE child='root'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(edge, ("new".into(), 1));
        Ok(())
    })
}

#[test]
fn next_concurrent_imports_match_full() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("parallel.db");
    let storage = Storage::open(&path)?;
    storage.with_connection(|db| populate(db, 3))?;
    install(&storage)?;
    storage.relink_conversation("root")?;
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let mut joins = vec![];
    for branch in 0..2 {
        let writer = Storage::open(&path)?;
        let start = barrier.clone();
        joins.push(std::thread::spawn(move|| ->anyhow::Result<()> {
            start.wait();
            for i in 0..12{
                let key=format!("b{branch}-{i}");
                writer.with_connection(|db|{
                    db.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust,is_sidechain)
                         VALUES(?1,?1,'p','now','text',1,5,1)",[&key])?;
                    db.execute("INSERT INTO chunk_provenance VALUES(?1,'assistant','root',NULL)",[&key])?;
                    let tx=super::begin_immediate(db)?;
                    tx.execute("INSERT INTO provenance_events VALUES(?1,?1,?1,0,'assistant_message',5,'e1','jsonl',NULL,'now')",[&key])?;
                    tx.execute("INSERT INTO chunk_spans VALUES(?1,?1,0,4,'hash')",[&key])?;
                    if i==5 {tx.execute("UPDATE provenance_events SET trust_tier=1 WHERE event_id='e1'",[])?;}
                    compare(&tx,"root")?;
                    tx.commit()?;
                    Ok(())
                })?;
            }
            Ok(())
        }));
    }
    for j in joins {
        j.join().unwrap()?;
    }
    storage.with_connection(|db| compare(db, "root"))
}
