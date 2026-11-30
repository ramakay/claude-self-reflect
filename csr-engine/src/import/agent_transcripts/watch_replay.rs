//! Run this ignored test alone. It measures the real watcher with a synthetic
//! SQLite WAL session and the same embedding engine used by production.
use super::{fixture, wire, Engine};
use anyhow::{ensure, Result};
use std::{
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::Path,
    sync::{atomic::AtomicBool, atomic::Ordering, Arc},
    time::{Duration, Instant},
};

const TICKS: u64 = 180;
const INTERVAL: u64 = 10;
const INITIAL_STEPS: i64 = 48;
const SESSION: &str = "agy:synthetic-watcher";
const MIRROR: &str = "agent-agy/synthetic-watcher.jsonl";

fn step(idx: i64, draft: bool) -> (i64, Vec<u8>) {
    let (kind, field, detail) = if idx % 2 == 0 {
        (
            14,
            19,
            "Inspect the warehouse manifest and check the shipment priority.",
        )
    } else {
        (
            15,
            20,
            "The test warehouse confirmed the shipment and recorded the priority.",
        )
    };
    let status = if draft { "draft" } else { "complete" };
    let body = format!(
        "Synthetic step {idx:05} {status}. {}",
        format!("{detail} ").repeat(6)
    );
    (
        kind,
        wire(
            field,
            &wire(if kind == 14 { 2 } else { 1 }, body.as_bytes()),
        ),
    )
}

fn cpu() -> (u64, u64) {
    // getrusage counts user and kernel time across all threads of this test
    // process, including notify, SQLite, compression and the model workers.
    unsafe {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        let usage = usage.assume_init();
        let micros = |time: libc::timeval| time.tv_sec as u64 * 1_000_000 + time.tv_usec as u64;
        (micros(usage.ru_utime), micros(usage.ru_stime))
    }
}

async fn reach(start: Instant, offset: Duration) {
    tokio::time::sleep(offset.saturating_sub(start.elapsed())).await;
}

#[test]
#[ignore = "run alone on Studio for the 30-minute real-cadence CPU receipt"]
fn agy_real_cadence() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    let data = tmp.path().join("data");
    let projects = home.join(".claude/projects");
    let workspace = Path::new("/synthetic-watcher-repo");
    let vendor = home.join(".gemini/antigravity-cli/conversations");
    fs::create_dir_all(&vendor)?;
    fs::create_dir_all(&data)?;
    let source = vendor.join("synthetic-watcher.db");
    let writer = fixture(&source, workspace, "Synthetic fixture starts here.");
    for idx in 2..INITIAL_STEPS {
        let (kind, payload) = step(idx, false);
        writer.execute(
            "insert into steps values(?1,?2,?3)",
            rusqlite::params![idx, kind, payload],
        )?;
    }
    let engine = Arc::new(Engine::new(&data.join("csr-engine.db"), &projects)?);
    let project_log = projects.join("-synthetic-watcher-repo/eligibility.jsonl");
    engine.storage().with_transaction(|tx| {
        crate::storage::queries::upsert_import_state_explicit(
            tx,
            &project_log.to_string_lossy(),
            "synthetic-eligibility",
            0,
            "2026-01-01T00:00:00Z",
        )
    })?;
    ensure!(!engine
        .embeddings()
        .embed(&["Synthetic replay warm-up"])?
        .is_empty());
    let receipt_dir = std::env::current_dir()?.join("target/watcher-receipts");
    fs::create_dir_all(&receipt_dir)?;
    let receipt = receipt_dir.join(format!(
        "agy-replay-{}-{}.csv",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
        std::process::id()
    ));
    let mut out = BufWriter::new(File::create(&receipt)?);
    let write_header =
        "elapsed_ms,event,tick,step_idx,user_us,system_us,index_seq,mirror_bytes,mirror_hash";
    writeln!(out, "{write_header}")?;
    out.flush()?;
    println!("AGY_REPLAY_RECEIPT {}", receipt.display());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    // This ignored test runs with an exact filter and before starting the
    // watcher. Model loading above uses the established Studio cache.
    let prior_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    let shutdown = Arc::new(AtomicBool::new(false));
    let result = runtime.block_on(async {
        let handle = crate::import::agent_transcripts::watch(engine.clone(), shutdown.clone());
        let result = async {
            let warmup = Instant::now();
            while engine.storage().get_chunk_ids_for_conversation(SESSION)?.is_empty() {
                ensure!(warmup.elapsed() < Duration::from_secs(60), "watcher never indexed fixture");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let start = Instant::now();
            let origin = cpu();
            let mut record = |event, tick, idx, elapsed: Duration| -> Result<()> {
                let usage = cpu();
                let seq = engine.storage().latest_embedding_change_seq()?;
                let row = engine.storage().mirror_row(MIRROR)?.unwrap_or_else(|| {
                    panic!("watcher did not capture the synthetic session")
                });
                writeln!(
                    out, "{},{event},{tick},{idx},{},{},{seq},{},{}",
                    elapsed.as_millis(), usage.0 - origin.0, usage.1 - origin.1,
                    row.source_bytes, row.tail_hash
                )?;
                out.flush()?;
                Ok(())
            };
            record("start", 0, INITIAL_STEPS - 1, start.elapsed())?;
            for tick in 0..TICKS {
                let offset = Duration::from_secs(tick * INTERVAL);
                reach(start, offset).await;
                let idx = INITIAL_STEPS + (tick as i64 * 2);
                let (kind, payload) = step(idx, false);
                writer.execute("insert into steps values(?1,?2,?3)", rusqlite::params![idx, kind, payload])?;
                record("append", tick, idx, start.elapsed())?;
                reach(start, offset + Duration::from_millis(200)).await;
                let (kind, payload) = step(idx + 1, true);
                writer.execute("insert into steps values(?1,?2,?3)", rusqlite::params![idx + 1, kind, payload])?;
                record("draft", tick, idx + 1, start.elapsed())?;
                reach(start, offset + Duration::from_millis(400)).await;
                let (_, payload) = step(idx + 1, false);
                writer.execute("update steps set step_payload=?1 where idx=?2", rusqlite::params![payload, idx + 1])?;
                record("finalize", tick, idx + 1, start.elapsed())?;
                reach(start, offset + Duration::from_secs(9)).await;
                record("sample", tick, idx + 1, start.elapsed())?;
                if (tick + 1) % 6 == 0 {
                    println!("AGY_REPLAY_PROGRESS {}/{}s", (tick + 1) * INTERVAL, TICKS * INTERVAL);
                }
            }
            let last = INITIAL_STEPS + (TICKS * 2) as i64 - 1;
            reach(start, Duration::from_secs(TICKS * INTERVAL)).await;
            record("window_end", TICKS, last, start.elapsed())?;
            let usage = cpu();
            let mut mirror = String::new();
            let mirror_path = crate::mirror::transcripts_dir(&data).join(format!("{MIRROR}.zst"));
            let mut correct = false;
            while start.elapsed() <= Duration::from_secs(TICKS * INTERVAL + 65) {
                mirror.clear();
                crate::mirror::open_transcript(&mirror_path)?.read_to_string(&mut mirror)?;
                let ids = engine.storage().get_chunk_ids_for_conversation(SESSION)?;
                let indexed = engine.storage().get_chunks_by_ids(&ids)?;
                correct = mirror.lines().count() == last as usize + 1
                    && !mirror.contains(" draft.")
                    && mirror.contains(&format!("Synthetic step {last:05} complete."))
                    && indexed.iter().any(|chunk| chunk.content.contains(&format!("Synthetic step {last:05} complete.")));
                if correct {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            record("verified", TICKS, last, start.elapsed())?;
            ensure!(correct, "missing or stale final mirror/index data");
            println!(
                "AGY_REPLAY_FINAL window_s={} user_us={} system_us={} final_rows={} final_elapsed_ms={}",
                TICKS * INTERVAL, usage.0 - origin.0, usage.1 - origin.1,
                mirror.lines().count(), start.elapsed().as_millis()
            );
            Ok(())
        }
        .await;
        shutdown.store(true, Ordering::Relaxed);
        handle.await?;
        result
    });
    match prior_home {
        Some(value) => std::env::set_var("HOME", value),
        None => std::env::remove_var("HOME"),
    }
    result
}
