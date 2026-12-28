//! Loaded prompt delivery over the daemon socket on the paired dev corpus.
use super::{dev_lab, seed_dev, verify_baseline_graph, DevRow};
use crate::embeddings::EmbeddingEngine;
use crate::engine::Engine;
use crate::hooks::{prompt_transport, HookInput};
use crate::index_gen::gemma;
use crate::storage::Storage;
use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

#[test]
#[ignore = "requires the staged dev corpus and model files"]
fn w1_loaded_replay() -> Result<()> {
    let model_root = crate::eval::embed_sample::default_model_root();
    let cache = crate::embeddings::cache::cache_dir();
    let mut off_nonempty = None;
    for arm in ["off", "gemma"] {
        let scratch = tempfile::tempdir_in("/tmp")?;
        let models = scratch.path().join(".claude-self-reflect/models");
        std::fs::create_dir_all(&models)?;
        if arm == "gemma" {
            let name = "embeddinggemma-2-onnx";
            for file in [
                "onnx/model_quantized.onnx",
                "onnx/model_quantized.onnx_data",
                "tokenizer.json",
                "config_sentence_transformers.json",
            ] {
                let dest = models.join(name).join(file);
                std::fs::create_dir_all(dest.parent().unwrap())?;
                std::fs::copy(model_root.join(name).join(file), dest)?;
            }
        }
        let cache_dest = scratch.path().join("Library/Caches/csr-engine/fastembed");
        std::fs::create_dir_all(cache_dest.parent().unwrap())?;
        ensure!(Command::new("cp")
            .arg("-R")
            .arg(&cache)
            .arg(cache_dest)
            .status()?
            .success());
        let mut child = Command::new(std::env::current_exe()?);
        child
            .args(["w1_loaded_child", "--ignored", "--nocapture"])
            .env("HOME", scratch.path())
            .env("CSR_W1_LOADED_HOME", scratch.path())
            .env("CSR_GEMMA_DIMS", if arm == "off" { "off" } else { "768" });
        ensure!(child.status()?.success(), "loaded replay {arm} failed");
        let nonempty: usize =
            std::fs::read_to_string(scratch.path().join("nonempty-recalls"))?.parse()?;
        if let Some(floor) = off_nonempty {
            ensure!(
                nonempty >= floor,
                "gemma returned {nonempty} nonempty recalls, off returned {floor}"
            );
        } else {
            ensure!(nonempty > 0, "off arm returned no nonempty recalls");
            off_nonempty = Some(nonempty);
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "launched by w1_loaded_replay in an isolated home"]
async fn w1_loaded_child() -> Result<()> {
    let scratch = std::env::var("CSR_W1_LOADED_HOME")?;
    ensure!(dirs::home_dir().as_deref() == Some(Path::new(&scratch)));
    let data = Path::new(&scratch).join(".claude-self-reflect");
    let db = data.join("csr-engine.db");
    let project = Path::new(&scratch).join("dev");
    std::fs::create_dir(&project)?;
    let lab = dev_lab()?;
    let rows: Vec<DevRow> = serde_json::from_reader(std::fs::File::open(lab.join("rows.json"))?)?;
    let prompts: serde_json::Value =
        serde_json::from_reader(std::fs::File::open(lab.join("queries.json"))?)?;
    let prompts = prompts["queries"].as_array().context("missing queries")?;
    ensure!(prompts.len() == 100);
    let store = Arc::new(Storage::open(&db)?);
    let index = seed_dev(&lab, &store, &rows)?;
    crate::embeddings::run_inference_on_calling_thread();
    let embeddings = EmbeddingEngine::new()?.with_probe_dir(&data);
    embeddings.warm()?;
    let engine = Arc::new(Engine::from_parts_with_index_dir(
        store.clone(),
        Arc::new(embeddings),
        Arc::new(RwLock::new(index)),
        project.clone(),
        data.join("index-v3"),
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let server = prompt_transport::spawn_for_daemon(engine, stop.clone());
    tokio::time::timeout(Duration::from_secs(90), async {
        while !prompt_transport::socket_path(&data).exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    let worker = gemma::spawn(db.clone(), stop.clone());
    let outcome = measure(&db, &project, &store, prompts, worker.is_some()).await;
    stop.store(true, Ordering::Release);
    server.await?;
    if let Some(worker) = worker {
        worker.await?;
    }
    verify_baseline_graph(&lab)?;
    std::fs::write(
        Path::new(&scratch).join("nonempty-recalls"),
        outcome?.to_string(),
    )?;
    Ok(())
}

async fn measure(
    db: &Path,
    project: &Path,
    store: &Storage,
    prompts: &[serde_json::Value],
    backfill: bool,
) -> Result<usize> {
    let progress = || {
        store.with_connection(|conn| {
            Ok(
                conn.query_row("SELECT count(*) FROM gemma_chunks", [], |r| {
                    r.get::<_, i64>(0)
                })?,
            )
        })
    };
    if backfill {
        tokio::time::timeout(Duration::from_secs(180), async {
            while progress().unwrap_or(0) == 0 {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .context("Gemma backfill did not start")?;
    }
    let before = if backfill { progress()? } else { 0 };
    let mut unavailable = 0;
    let mut empty = 0;
    let mut fallback = 0;
    for (i, prompt) in prompts.iter().enumerate() {
        // Ten-prompt bursts with gaps longer than the worker's five-second
        // quiet period let backfill resume repeatedly during the replay.
        if i > 0 && i % 10 == 0 {
            tokio::time::sleep(Duration::from_secs(8)).await;
        }
        let input = HookInput {
            prompt: Some(prompt.as_str().context("invalid query")?.into()),
            prompt_id: Some(format!("dev-{i}")),
            session_id: Some(format!("replay-{i}")),
            cwd: Some(project.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let (answer, transport) =
            prompt_transport::resolve(db, project, input, Instant::now(), |_| true).await;
        unavailable += usize::from(transport == prompt_transport::Transport::Unavailable);
        fallback += usize::from(transport == prompt_transport::Transport::Fallback);
        empty += usize::from(answer.as_deref().is_none_or(|s| s.trim().is_empty()));
    }
    let after = if backfill { progress()? } else { 0 };
    if backfill {
        ensure!(
            after > before && after < 67159,
            "backfill {before} -> {after}"
        );
    }
    println!("W1 loaded dims={:?} prompts=100 unavailable={unavailable} empty={empty} fallback={fallback} backfill={before}->{after}", gemma::dimensions());
    Ok(prompts.len() - empty)
}
