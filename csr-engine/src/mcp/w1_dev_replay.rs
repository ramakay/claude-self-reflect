use super::*;
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

#[path = "w2_multiquery_replay.rs"]
mod multiquery;

#[cfg(target_os = "macos")]
#[path = "w1_loaded_replay.rs"]
mod loaded;

const DEV_BANK_SHA256: &str = "6a428fd07171f67d96b50e970d893ede85493f2191ba91ef4bfd36b54dce4e4e";
const BASELINE_COMMIT: &str = "69fa69163447998bbb75b96f8c616f10df6832d6";
const BASELINE_FIXTURE_SHA256: &str =
    "1a86f3b9ac6ae219c58902cd63358f536f2771ebfcf68917664b0e9d1ae89bbd";
const BASELINE_GRAPH_FILES: &[(&str, &str)] = &[
    (
        "chunks-46396-0.hnsw.data",
        "55c2f56dab1ffbeee5c4c47f5abff458814d9f1290f983253dbfc3360247d071",
    ),
    (
        "chunks-46396-0.hnsw.graph",
        "607912d378a359756022222dd404d8763ffdb856d884c7299ae16073092f417a",
    ),
    (
        "manifest.json",
        "6f21e2bbe85073527c4eea645760627913dba480b6f6dcf16f15c1bd788fe9b7",
    ),
];

#[derive(serde::Deserialize)]
struct BaselinePages {
    header: BaselineHeader,
    pages: Vec<Vec<String>>,
}

#[derive(serde::Deserialize)]
struct BaselineHeader {
    commit: String,
    bank_sha256: String,
    query_input_sha256: String,
}

fn dev_lab() -> Result<PathBuf> {
    let lab = std::env::var_os("CSR_W1_DEV_LAB")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Volumes/Build/csr-scratch/w1-retrieval-lab"));
    if !lab.join("bank-dev.json").is_file() {
        println!("CSR_NO_DEV_BANK");
        anyhow::bail!("dev bank not staged");
    }
    ensure!(
        crate::eval::embed_sample::sha256_file(&lab.join("bank-dev.json"))? == DEV_BANK_SHA256,
        "unexpected dev bank"
    );
    Ok(lab)
}

type DevRow = (String, String, Option<String>);

fn verify_baseline_graph(lab: &Path) -> Result<PathBuf> {
    let dir = lab.join("baseline-hnsw-69fa6916");
    for &(file, digest) in BASELINE_GRAPH_FILES {
        ensure!(
            crate::eval::embed_sample::sha256_file(&dir.join(file))? == digest,
            "10.1.5 MiniLM graph artifact changed: {file}"
        );
    }
    Ok(dir)
}

fn seed_dev(lab: &std::path::Path, storage: &Storage, rows: &[DevRow]) -> Result<SearchEngine> {
    ensure!(rows.len() == 67159);
    let mut lines = BufReader::new(File::open(lab.join("chunks.jsonl"))?).lines();
    storage.with_connection(|conn| {
        let tx = conn.unchecked_transaction()?;
        let mut insert = tx.prepare(
            "INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count)
            VALUES (?1,?2,'dev','2026-12-01T00:00:00Z',?3,1)",
        )?;
        for (id, session, _) in rows {
            let doc: serde_json::Value = serde_json::from_str(&lines.next().unwrap()?)?;
            ensure!(
                doc["chunk_id"].as_str() == Some(id.as_str()),
                "dev lab chunk ID mismatch"
            );
            insert.execute(rusqlite::params![
                id,
                session,
                doc["text"].as_str().unwrap()
            ])?;
        }
        drop(insert);
        tx.commit()?;
        Ok(())
    })?;
    SearchEngine::load_from_disk(&verify_baseline_graph(lab)?, rows.len(), 0)?
        .ok_or_else(|| anyhow::anyhow!("10.1.5 MiniLM graph could not be loaded"))
}

#[tokio::test]
#[ignore = "requires the staged frozen dev bank"]
async fn w1_dev_replay() -> Result<()> {
    replay(&[("minilm", 384), ("gemma-q8", 256), ("gemma-q8", 768)]).await
}

#[tokio::test]
#[ignore = "requires the staged frozen dev bank and 10.1.5 MiniLM graph"]
async fn w1_off_parity() -> Result<()> {
    replay(&[("minilm", 384)]).await
}

async fn replay(arms: &[(&str, usize)]) -> Result<()> {
    let lab = dev_lab()?;
    let read = |name: &str| std::fs::read(lab.join(name));
    let rows: Vec<DevRow> = serde_json::from_slice(&read("rows.json")?)?;
    let parents: HashMap<_, _> = rows
        .iter()
        .map(|(_, sid, parent)| (sid.as_str(), parent.as_deref()))
        .collect();
    let labels: Vec<Vec<String>> = serde_json::from_slice(&read("expected.json")?)?;
    let prompts: serde_json::Value = serde_json::from_slice(&read("queries.json")?)?;
    let prompts = prompts["queries"].as_array().unwrap();
    ensure!(labels.len() == 100 && prompts.len() == 100);
    let fixture = read("baseline-pages-69fa6916.json")
        .context("could not read baseline-pages-69fa6916.json from dev lab")?;
    ensure!(crate::eval::embed_sample::hex(&Sha256::digest(&fixture)) == BASELINE_FIXTURE_SHA256);
    let control: BaselinePages = serde_json::from_slice(&fixture)?;
    ensure!(
        control.header.commit == BASELINE_COMMIT && control.header.bank_sha256 == DEV_BANK_SHA256
    );
    ensure!(
        control.header.query_input_sha256
            == crate::eval::embed_sample::sha256_file(&lab.join("minilm-queries.d384.f32"))?
    );
    ensure!(control.pages.len() == prompts.len());
    let temp = tempfile::tempdir_in(&lab)?;
    let db = temp.path().join("recall.db");
    let storage = Arc::new(Storage::open(&db)?);
    let engine = seed_dev(&lab, &storage, &rows)?;
    POLICY_OVERRIDE.set(Some(RetrievalPolicy::CrossEncoder));
    ensure!(cross_encoder::global().is_some());
    let questions =
        crate::eval::embed_sample::read_vectors(&lab.join("minilm-queries.d384.f32"), 384)?;
    ensure!(questions.len() == prompts.len());
    let search = Arc::new(RwLock::new(engine));
    if arms.iter().any(|(_, dims)| *dims != 384) {
        let keys: Vec<_> = rows.iter().map(|r| r.0.clone()).collect();
        crate::index_gen::gemma::stage_dev(&db, &lab, &keys)?;
    }
    let trace = std::env::var_os("CSR_W1_STAGE_TRACE").is_some();
    let mut baseline = 0;
    let mut recall = std::collections::BTreeMap::new();
    let mut parity_misses = Vec::new();
    let mut off_bytes_match = true;
    for &(model, dims) in arms {
        let setting = match dims {
            384 => Some(crate::index_gen::gemma::configured_dimensions(Some(
                "off".as_ref(),
            ))),
            256 => Some(Some(256)),
            _ => Some(Some(768)), // Gemma is opt-in: ask for it.
        };
        crate::index_gen::gemma::DEV_DIMS.set(setting);
        assert_eq!(
            crate::index_gen::gemma::dimensions(),
            (dims != 384).then_some(dims)
        );
        let mut counts = [[0; 2]; 2];
        let mut ms = Vec::new();
        let mut gemma_queries = 0;
        let mut off_pages = Vec::new();
        let mut stage_hits = std::collections::BTreeMap::new();
        for (i, vector) in questions.iter().enumerate() {
            let matches = |sid: &String| {
                labels[i].contains(sid)
                    || parents
                        .get(sid.as_str())
                        .copied()
                        .flatten()
                        .is_some_and(|p| labels[i].iter().any(|s| s == p))
            };
            let before = crate::index_gen::gemma::DEV_LOOKUPS.get();
            let start = Instant::now();
            let call = reflect_for_health_probe_with_vec(
                &storage,
                &search,
                vector,
                prompts[i].as_str().unwrap(),
                "other",
            );
            let hits = if trace {
                let (result, samples) = crate::mcp::stage_probe::scope("", || call).await;
                let mut visited = std::collections::HashSet::new();
                for sample in samples
                    .into_iter()
                    .rev()
                    .filter(|s| visited.insert(s.stage))
                {
                    let mut seen = std::collections::HashSet::new();
                    let rank = sample
                        .ranked_conversations
                        .iter()
                        .filter(|id| seen.insert(*id))
                        .take(5)
                        .position(matches);
                    let counts = stage_hits.entry(sample.stage).or_insert([0; 2]);
                    counts[i % 2] += usize::from(rank.is_some());
                }
                result?
            } else {
                call.await?
            };
            ms.push(start.elapsed().as_secs_f64() * 1000.0);
            gemma_queries += usize::from(crate::index_gen::gemma::DEV_LOOKUPS.get() > before);
            let rank = hits.iter().position(matches);
            if model == "minilm" {
                if i % 2 == 0 && control.pages[i].iter().take(5).any(matches) {
                    baseline += 1;
                }
                if hits != control.pages[i] {
                    parity_misses.push(i);
                }
                off_pages.push(hits);
            }
            counts[i % 2][0] += usize::from(rank == Some(0));
            counts[i % 2][1] += usize::from(rank.is_some());
        }
        ms.sort_by(f64::total_cmp);
        if model == "minilm" {
            let mut replayed: serde_json::Value = serde_json::from_slice(&fixture)?;
            replayed["pages"] = serde_json::json!(off_pages);
            let mut actual = serde_json::to_vec_pretty(&replayed)?;
            if fixture.ends_with(b"\n") {
                actual.push(b'\n');
            }
            off_bytes_match = actual == fixture;
            println!(
                "W1 ordered page fixture SHA-256 baseline={BASELINE_FIXTURE_SHA256} off={}",
                crate::eval::embed_sample::hex(&Sha256::digest(&actual))
            );
            println!(
                "W1 off parity {}/{}; differing query indices (zero-based): {parity_misses:?}",
                prompts.len() - parity_misses.len(),
                prompts.len()
            );
        }
        if trace {
            println!("W1 stages {model} d={dims} {stage_hits:?}");
        }
        ensure!(
            gemma_queries == if dims == 384 { 0 } else { prompts.len() },
            "Gemma served only {gemma_queries}/{} queries",
            prompts.len()
        );
        println!(
            "W1 {model} d={dims} counts={counts:?} gemma_queries={gemma_queries} p50={:.2} p95={:.2}",
            ms[49], ms[94]
        );
        recall.insert(dims, counts[0][1]);
        if dims == 768 {
            let r5 = [14, 33, 46, 49];
            ensure!(
                counts
                    .into_iter()
                    .flatten()
                    .zip(r5)
                    .all(|(new, old)| new >= old),
                "default Gemma recall fell below R5: {counts:?}"
            );
        }
    }
    verify_baseline_graph(&lab)?;
    ensure!(
        off_bytes_match && parity_misses.is_empty(),
        "off page fixture differs from {BASELINE_COMMIT}"
    );
    if let (Some(_), Some(gemma256), Some(gemma768)) =
        (recall.get(&384), recall.get(&256), recall.get(&768))
    {
        let receipt = serde_json::json!({
            "bank": DEV_BANK_SHA256, "baseline_tip": BASELINE_COMMIT,
            "default_config": "gemma-q8-768", "opt_in_config": "gemma-q8-256",
            "metric": "paraphrase recall at 5", "total": prompts.len() / 2,
            "baseline": baseline, "default": gemma768, "gemma256": gemma256, "gemma768": gemma768,
        });
        println!("CSR_W1_AGGREGATE {receipt}");
    }
    Ok(())
}
