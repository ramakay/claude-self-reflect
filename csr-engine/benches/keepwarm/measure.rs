//! Run with cargo test --release --lib measure_large_index -- --ignored --nocapture.
//! The child shares one synthetic corpus across two counterbalanced six-round blocks.
use super::*;
use crate::engine::Engine;
use crate::hooks::{prompt_transport as prompt, HookInput};
use crate::index_gen::{self, DIMS};
use crate::search::vector_ipc::{
    self,
    test_support::{direction, seed, TOPICS},
    VectorClient, VectorProxy,
};
use crate::search::SearchEngine;
use crate::storage::Storage;
use std::path::Path;
use std::process::Command;
use std::time::Instant as Wall;

#[test]
#[ignore]
fn measure_large_index() {
    measure(1_400_000);
}

#[test]
#[ignore]
fn measure_small_index() {
    measure(4096);
}

fn measure(rows: usize) {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "index_gen::keepwarm::measure::large_index_child",
            "--ignored",
            "--nocapture",
        ])
        .env("HOME", tmp.path())
        .env("CSR_MEASURE_HOME", tmp.path())
        .env("CSR_MEASURE_ROWS", rows.to_string())
        .env("CSR_NO_BRIDGE", "1")
        .status()
        .unwrap();
    assert!(status.success());
}

fn prepare(home: &Path) -> (PathBuf, PathBuf) {
    let (db, projects) = seed(home);
    let storage = Storage::open(&db).unwrap();
    let dir = home.join("index-v3");
    let mut refl = SearchEngine::new(20_000);
    for i in 0..16_384 {
        refl.insert_reflection(format!("reflection-{i}"), direction(i + 10_000));
    }
    refl.dump_to_disk(&dir, 0, 16_384).unwrap();
    let n: usize = std::env::var("CSR_MEASURE_ROWS").unwrap().parse().unwrap();
    let ids: Vec<_> = (0..n).map(|i| format!("chunk-{i}")).collect();
    let vectors: Vec<_> = (0..n).flat_map(direction).collect();
    let generation = index_gen::build(&vectors, DIMS, &ids, &dir, 1, 0, 6).unwrap();
    index_gen::write_watermark(&storage, &generation).unwrap();
    println!(
        "fixture rows={n} bytes={}",
        dir.join("chunks-g1.usearch").metadata().unwrap().len()
    );
    (db, projects)
}

// A fresh APFS clone gets its own vnode and page cache. Its contents come
// from the already hashed synthetic generation. Give the byte-identical clone
// the ordinary verified stamp so verification itself cannot warm the vectors.
fn fresh_index(
    dir: &Path,
    storage: &Storage,
    template: &index_gen::GenManifest,
    n: u64,
) -> SearchEngine {
    let mut manifest = template.clone();
    manifest.generation = n;
    manifest.basename = index_gen::basename(n);
    let from = index_gen::usearch_path(dir, &template.basename);
    let to = index_gen::usearch_path(dir, &manifest.basename);
    #[cfg(target_os = "macos")]
    assert!(Command::new("cp")
        .arg("-c")
        .arg(&from)
        .arg(&to)
        .status()
        .unwrap()
        .success());
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::copy(&from, &to).unwrap();
        let code = "import os,sys; f=open(sys.argv[1],'rb'); os.fsync(f.fileno()); os.posix_fadvise(f.fileno(),0,0,os.POSIX_FADV_DONTNEED)";
        assert!(Command::new("python3")
            .args(["-c", code])
            .arg(&to)
            .status()
            .unwrap()
            .success());
    }
    std::fs::hard_link(
        index_gen::ids_path(dir, &template.basename),
        index_gen::ids_path(dir, &manifest.basename),
    )
    .unwrap();
    index_gen::write_verified_stamp(dir, &manifest);
    index_gen::write_watermark(storage, &manifest).unwrap();
    SearchEngine::load_with_generation(dir, storage, 16_384)
        .unwrap()
        .unwrap()
}

fn cold_bytes(files: &[Source]) -> u64 {
    files
        .iter()
        .map(|s| io::scan(&s.open().unwrap(), &AtomicBool::new(false), false).unwrap())
        .sum()
}

fn faults() -> u64 {
    crate::eval::probe::process_usage().unwrap().ru_majflt as u64
}

fn search(index: &SearchEngine, seed: usize) -> (f64, u64) {
    let q = direction(seed);
    let before = faults();
    let start = Wall::now();
    assert_eq!(index.search_chunks(&q, 50, -1.0).len(), 50);
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    (ms, faults().saturating_sub(before))
}

async fn burst(db: &Path, projects: &Path, proxy: Arc<VectorProxy>, n: usize) -> (Vec<f64>, usize) {
    let load = tokio::task::spawn_blocking(move || {
        for i in 0..n {
            assert_eq!(
                proxy.search_chunks(&direction(20_000 + i), 50, -1.0).len(),
                50
            );
            std::thread::sleep(Duration::from_millis(8));
        }
    });
    let mut wall = Vec::new();
    let mut missed = 0;
    for i in 0..n {
        let input = HookInput {
            prompt: Some(format!(
                "Which previous fix addresses {} in this project?",
                TOPICS[i % TOPICS.len()]
            )),
            cwd: Some(projects.join("alpha").display().to_string()),
            session_id: Some(format!("bench-{i}")),
            prompt_id: Some(format!("perf-probe-{i}")),
            ..Default::default()
        };
        let start = Wall::now();
        let (_, via) = prompt::resolve(db, projects, input, start, |_| true).await;
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        wall.push(ms);
        missed += usize::from(via != prompt::Transport::Socket);
    }
    load.await.unwrap();
    (wall, missed)
}

#[test]
#[ignore]
fn large_index_child() {
    let rt = crate::runtime::build_main_runtime(4, true).unwrap();
    rt.block_on(measure_rounds());
}

async fn measure_rounds() {
    let home =
        PathBuf::from(std::env::var_os("CSR_MEASURE_HOME").expect("use measure_large_index"));
    assert_eq!(Some(home.as_os_str()), std::env::var_os("HOME").as_deref());
    let embed = Arc::new(
        crate::embeddings::EmbeddingEngine::new()
            .unwrap()
            .with_probe_dir(&home),
    );
    embed.warm().unwrap();
    let (db, projects) = prepare(&home);
    std::fs::create_dir_all(projects.join("alpha")).unwrap();
    let dir = home.join("index-v3");
    let storage = Arc::new(Storage::open(&db).unwrap());
    let template = index_gen::read_watermark(&storage).unwrap().unwrap();
    index_gen::verify_files(&dir, &template).unwrap();
    let mut pooled = [Vec::new(), Vec::new()];
    let mut misses = [0; 2];
    let mut socket_misses = [0; 2];
    for round in 0..12 {
        let on = (round % 2 != 0) != (round >= 6);
        let up = Command::new("uptime").output().unwrap();
        println!(
            "round={} on={on} {}",
            round + 1,
            String::from_utf8_lossy(&up.stdout).trim()
        );
        let index = SearchEngine::load_with_generation(&dir, &storage, 16_384)
            .unwrap()
            .unwrap();
        let files = index.serving_sources();
        assert_eq!(files.len(), 2);
        let search_lock = Arc::new(tokio::sync::RwLock::new(index));
        let eng = Arc::new(Engine::from_parts_with_index_dir(
            storage.clone(),
            embed.clone(),
            search_lock.clone(),
            projects.clone(),
            dir.clone(),
        ));
        let (tx, mut done) = mpsc::unbounded_channel();
        let worker = on.then(|| {
            Worker::with_pass(Duration::from_secs(ACTIVE_FOR), move |files, stop| {
                let start = Wall::now();
                let bytes = pass(files, stop);
                tx.send((start.elapsed().as_secs_f64() * 1000.0, bytes))
                    .unwrap();
            })
        });
        if let Some(w) = &worker {
            search_lock
                .write()
                .await
                .attach_keepwarm(w.activity.clone());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let ps = prompt::spawn_for_daemon(eng, stop.clone());
        let vs = vector_ipc::spawn_for_daemon(
            embed.clone(),
            search_lock.clone(),
            &db,
            stop.clone(),
            Arc::default(),
        );
        vector_ipc::test_support::wait_accepting(&home, &vs).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !prompt::socket_path(&home).exists() {
                assert!(!ps.is_finished(), "prompt listener exited");
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        if on {
            done.recv().await.unwrap();
        }
        let proxy = Arc::new(VectorProxy::new(
            VectorClient::for_database(&db).unwrap(),
            storage.clone(),
        ));
        burst(&db, &projects, proxy.clone(), 4).await;
        let generation = 2 + round * 3;
        let probe = fresh_index(&dir, &storage, &template, generation);
        let initial_cold = cold_bytes(&probe.serving_sources());
        let cold = search(&probe, 9823);
        drop(probe);
        // Isolate the first lookup after publication from concurrent traffic,
        // which can fault most of the graph in before a post-traffic probe.
        let idle = fresh_index(&dir, &storage, &template, generation + 1);
        let idle_files = idle.serving_sources();
        let idle_before = cold_bytes(&idle_files);
        drop(search_lock.write().await.replace_serving(idle));
        let idle_pass = if on { done.recv().await } else { None };
        let idle_after = cold_bytes(&idle_files);
        let first_k50 = search(&*search_lock.read().await, 9823);
        println!("first_k50_ms_faults={first_k50:?} activation_ms_bytes={idle_pass:?} cold_before={idle_before} cold_after={idle_after}");
        let fresh = fresh_index(&dir, &storage, &template, generation + 2);
        let files = fresh.serving_sources();
        let pre_swap_cold = cold_bytes(&files);
        let previous = search_lock.write().await.replace_serving(fresh);
        drop(previous);
        let first = burst(&db, &projects, proxy.clone(), 24).await;
        let cold_pass = if on { done.recv().await } else { None };
        let post_cold = cold_bytes(&files);
        let post = search(&*search_lock.read().await, 9823);
        println!("pre_search_cold_bytes={initial_cold} pre_swap_cold_bytes={pre_swap_cold} post_search_cold_bytes={post_cold}");
        // Equalize warm-cache starting conditions before measuring the warm tail.
        for file in &files {
            std::io::copy(&mut file.open().unwrap(), &mut std::io::sink()).unwrap();
        }
        if let Some(w) = &worker {
            w.activity.activate(files.clone());
        }
        let (mut warm, missed) = burst(&db, &projects, proxy, 120).await;
        let hot_pass = if on { done.recv().await } else { None };
        let over = warm
            .iter()
            .chain(&first.0)
            .filter(|&&ms| ms > 520.0)
            .count();
        let mut all = first.0;
        all.extend_from_slice(&warm);
        all.sort_by(f64::total_cmp);
        println!(
            "all_prompt_ms p50={:.3} p95={:.3} p99={:.3}",
            all[(all.len() * 50).div_ceil(100) - 1],
            all[(all.len() * 95).div_ceil(100) - 1],
            all[(all.len() * 99).div_ceil(100) - 1]
        );
        pooled[usize::from(on)].extend_from_slice(&warm);
        misses[usize::from(on)] += over;
        socket_misses[usize::from(on)] += missed + first.1;
        warm.sort_by(f64::total_cmp);
        let pct = |p: usize| warm[(p * warm.len()).div_ceil(100) - 1];
        println!("round={} on={on} cold_ms_faults={cold:?} post_ms_faults={post:?} cold_pass_ms_bytes={cold_pass:?} resident_pass_ms_bytes={hot_pass:?} warm_p50={:.3} warm_p95={:.3} warm_p99={:.3} over520={over}/144 no_socket={}", round + 1, pct(50), pct(95), pct(99), missed + first.1);
        stop.store(true, Ordering::Release);
        ps.await.unwrap();
        vs.await.unwrap();
        if let Some(w) = worker {
            w.finish().await;
        }
        index_gen::write_watermark(&storage, &template).unwrap();
        for n in generation..=generation + 2 {
            let base = index_gen::basename(n);
            for path in [
                index_gen::usearch_path(&dir, &base),
                index_gen::ids_path(&dir, &base),
                index_gen::stamp_path(&dir, &base),
            ] {
                std::fs::remove_file(path).unwrap();
            }
        }
    }
    for (i, times) in pooled.iter_mut().enumerate() {
        times.sort_by(f64::total_cmp);
        println!(
            "pooled on={} warm_p99={:.3} over520={}/864 no_socket={}/864",
            i == 1,
            times[(99 * times.len()).div_ceil(100) - 1],
            misses[i],
            socket_misses[i]
        );
    }
}
