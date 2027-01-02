use crate::storage::Storage;
use rusqlite::{params, Connection};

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

fn install(store: &Storage) -> anyhow::Result<()> {
    while store.import_index_step()? {}
    Ok(())
}
