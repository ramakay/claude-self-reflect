#![cfg(unix)]

use csr_engine::index_gen::{self, regen, GenManifest, DIMS};
use csr_engine::search::SearchEngine;
use csr_engine::storage::Storage;
use hnsw_rs::prelude::{DistCosine, Distance};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

// Exact F16-representable values permit comparing source and served scores
// without conflating changes to row visibility with vector quantization.
fn vector(seed: usize) -> Vec<f32> {
    let mut state = (seed as u64).wrapping_add(1);
    (0..DIMS)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state % 63) as i32 - 31) as f32 / 32.0
        })
        .collect()
}

fn put(conn: &Connection, id: &str, seed: usize) {
    let bytes: Vec<_> = vector(seed)
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    conn.execute(
        "INSERT OR IGNORE INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES(?1,'fixture','fixture','2026-12-25','fixture',1)",
        [id],
    ).unwrap();
    conn.execute("INSERT INTO chunk_embeddings(chunk_id,embedding) VALUES(?1,?2) ON CONFLICT(chunk_id) DO UPDATE SET embedding=excluded.embedding", params![id, bytes]).unwrap();
}

fn change(conn: &Connection, added: &str, replaced: &str, deleted: &str, seed: usize) {
    let tx = conn.unchecked_transaction().unwrap();
    put(&tx, added, seed);
    put(&tx, replaced, seed + 1);
    assert_eq!(
        tx.execute("DELETE FROM chunk_embeddings WHERE chunk_id=?1", [deleted])
            .unwrap(),
        1
    );
    tx.commit().unwrap();
}

struct Builder(Child);

impl Builder {
    fn spawn(home: &Path, db: &Path, expected: u64) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_csr-engine"))
                .args(["--db-path"])
                .arg(db)
                .args(["vindex", "regen", "--threads", "2"])
                .env_clear()
                .env("HOME", home)
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("CSR_NO_AGY", "1")
                .env("CSR_REGEN_PARENT_PID", std::process::id().to_string())
                .env("CSR_REGEN_EXPECTED_GENERATION", expected.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    // Saving the graph begins only after the snapshot and vector build finish.
    // Pause our own child before publication, so the journal writes below
    // are guaranteed to occur strictly between snapshot and watermark.
    fn pause_before_publication(&mut self, index: &Path, storage: &Storage, expected: u64) {
        let output = index_gen::usearch_path(index, &index_gen::basename(expected + 1));
        let mut tmp_name = output.as_os_str().to_os_string();
        tmp_name.push(".tmp");
        let tmp = PathBuf::from(tmp_name);
        let deadline = Instant::now() + Duration::from_secs(180);
        while !tmp.exists() && !output.exists() {
            assert!(
                self.0.try_wait().unwrap().is_none(),
                "builder exited before saving"
            );
            assert!(
                Instant::now() < deadline,
                "builder did not reach publication"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let pid = self.0.id() as libc::pid_t;
        // SAFETY: pid is the still-owned child; no process search is involved.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        let mut status = 0;
        // SAFETY: status is writable and this is the same owned child.
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) },
            pid
        );
        assert!(
            libc::WIFSTOPPED(status),
            "builder exited during publication"
        );
        assert_eq!(
            index_gen::read_watermark(storage)
                .unwrap()
                .unwrap()
                .generation,
            expected
        );
    }

    fn resume(&mut self) {
        // SAFETY: only this test's stopped child is resumed.
        assert_eq!(
            unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGCONT) },
            0
        );
    }

    fn finish(&mut self) {
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Builder {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn compare(index: &Path, storage: &Storage, conn: &Connection, allowed: &HashSet<String>) {
    let search = SearchEngine::load_with_generation(index, storage, 0)
        .unwrap()
        .unwrap();
    assert_eq!(
        search.chunk_count(),
        storage.count_chunk_embeddings().unwrap()
    );
    let mut stmt = conn
        .prepare("SELECT chunk_id,embedding FROM chunk_embeddings WHERE chunk_id=?1")
        .unwrap();
    let vectors: Vec<_> = allowed
        .iter()
        .filter_map(|id| {
            stmt.query_row([id], |row| {
                let bytes: Vec<u8> = row.get(1)?;
                Ok((
                    row.get::<_, String>(0)?,
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b))
                        .collect::<Vec<_>>(),
                ))
            })
            .optional()
            .unwrap()
        })
        .collect();
    for id in allowed {
        assert_eq!(
            search.has_chunk(id),
            vectors.iter().any(|(live, _)| live == id),
            "{id}"
        );
    }
    for seed in [5, 17, 101, 201, 301, 401] {
        let query = vector(seed);
        let mut expected: Vec<_> = vectors
            .iter()
            .map(|(id, v)| (id.clone(), 1.0 - DistCosine {}.eval(v, &query)))
            .collect();
        expected.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let actual: Vec<_> = search
            .search_chunks_filtered(&query, allowed.len(), -1.0, allowed)
            .into_iter()
            .map(|hit| (hit.id, hit.score))
            .collect();
        assert_eq!(actual, expected, "seed {seed}");
    }
}

fn watermark(storage: &Storage) -> GenManifest {
    index_gen::read_watermark(storage).unwrap().unwrap()
}

#[test]
fn rebuilt_packed_generation_replays_changes_and_recovers_from_interrupted_child() {
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("csr-engine.db");
    let index = home.path().join("index-v3");
    let storage = Storage::open(&db).unwrap();
    let conn = Connection::open(&db).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    let ids = [
        "before-delete",
        "before-replace",
        "during-delete",
        "during-replace",
        "after-delete",
        "after-replace",
        "abort-delete",
        "abort-replace",
        "control-é",
    ];
    let mut allowed: HashSet<_> = ids.iter().map(|id| id.to_string()).collect();
    allowed.extend(["before-add", "during-add", "after-add", "abort-add"].map(String::from));
    for (seed, id) in ids.iter().enumerate() {
        put(&conn, id, seed + 1);
    }
    Builder::spawn(home.path(), &db, 0).finish();
    compare(&index, &storage, &conn, &allowed);

    // Force the memory-child disk-mapped matrix path (>64 MiB) with
    // independent, exactly representable vectors.
    let tx = conn.unchecked_transaction().unwrap();
    for seed in 0..44_000 {
        put(&tx, &format!("filler-{seed}"), seed + 10_000);
    }
    tx.commit().unwrap();
    change(&conn, "before-add", "before-replace", "before-delete", 100);
    let snapshot_seq = storage.latest_embedding_change_seq().unwrap();
    compare(&index, &storage, &conn, &allowed);
    let mut builder = Builder::spawn(home.path(), &db, 1);
    builder.pause_before_publication(&index, &storage, 1);
    change(&conn, "during-add", "during-replace", "during-delete", 200);
    compare(&index, &storage, &conn, &allowed);
    builder.resume();
    builder.finish();
    assert_eq!(watermark(&storage).seq, snapshot_seq);
    compare(&index, &storage, &conn, &allowed);
    change(&conn, "after-add", "after-replace", "after-delete", 300);
    compare(&index, &storage, &conn, &allowed);

    let mut interrupted = Builder::spawn(home.path(), &db, 2);
    interrupted.pause_before_publication(&index, &storage, 2);
    change(&conn, "abort-add", "abort-replace", "abort-delete", 400);
    interrupted.0.kill().unwrap();
    assert!(!interrupted.0.wait().unwrap().success());
    assert_eq!(watermark(&storage).generation, 2);
    compare(&index, &storage, &conn, &allowed);
    assert!(regen::try_build_lock(&index).is_ok());
    Builder::spawn(home.path(), &db, 2).finish();
    assert_eq!(
        watermark(&storage).seq,
        storage.latest_embedding_change_seq().unwrap()
    );
    compare(&index, &storage, &conn, &allowed);
    let search = SearchEngine::load_with_generation(&index, &storage, 0)
        .unwrap()
        .unwrap();
    for seed in 0..44_000 {
        assert!(search.has_chunk(&format!("filler-{seed}")));
    }
}
