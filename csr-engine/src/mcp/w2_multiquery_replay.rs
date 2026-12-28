use super::*;
use crate::mcp::{CsrServer, ReflectOnPastParams};
use anyhow::Context;
use rmcp::handler::server::wrapper::Parameters;

#[derive(serde::Deserialize)]
struct SavedCall {
    alternates: Option<Vec<String>>,
    exact: Option<Vec<String>>,
}

#[derive(Default)]
struct Tally {
    recall: [[usize; 2]; 2],
    wins: [[usize; 2]; 2],
    losses: [[usize; 2]; 2],
    elapsed: Vec<f64>,
}

impl Tally {
    fn add(&mut self, row: usize, rank: Option<usize>, control: Option<usize>, ms: f64) {
        let split = row % 2;
        for (cell, cutoff) in [1, 5].into_iter().enumerate() {
            let hit = rank.is_some_and(|r| r < cutoff);
            let baseline = control.is_some_and(|r| r < cutoff);
            self.recall[split][cell] += usize::from(hit);
            self.wins[split][cell] += usize::from(hit && !baseline);
            self.losses[split][cell] += usize::from(!hit && baseline);
        }
        self.elapsed.push(ms);
    }

    fn print(&mut self, source: &str, arm: &str) {
        self.elapsed.sort_by(f64::total_cmp);
        let percentile = |p: usize| self.elapsed[(p * self.elapsed.len()).div_ceil(100) - 1];
        println!(
            "W2MQ {source} {arm} recall={:?} wins={:?} losses={:?} p50={:.2} p95={:.2} within_2s={}/{}",
            self.recall, self.wins, self.losses, percentile(50), percentile(95),
            self.elapsed.iter().filter(|ms| **ms <= 2000.0).count(), self.elapsed.len(),
        );
    }
}

#[tokio::test]
#[ignore = "requires the Studio development bank, Gemma shards and saved calls"]
async fn w2_multiquery_production_dev_replay() -> Result<()> {
    let spec = std::env::var("CSR_W1_MULTIQUERY").unwrap_or_else(|_| {
        "/Volumes/Build/csr-scratch/multiquery/calls-haiku.json,/Volumes/Build/csr-scratch/multiquery/calls-sonnet.norm.json".to_owned()
    });
    let calls = spec
        .split(',')
        .filter(|path| !path.is_empty())
        .map(|path| {
            let name = Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("saved");
            let data = std::fs::read(path).with_context(|| format!("read staged calls {path}"))?;
            let rows: Vec<SavedCall> = serde_json::from_slice(&data)
                .with_context(|| format!("parse staged calls {name}"))?;
            ensure!(rows.len() == 100, "expected 100 dev calls in {name}");
            Ok((name, rows))
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(!calls.is_empty(), "no saved development call sets");
    let lab = dev_lab()?;
    let read = |name| std::fs::read(lab.join(name));
    let rows: Vec<DevRow> = serde_json::from_slice(&read("rows.json")?)?;
    let parents: HashMap<_, _> = rows
        .iter()
        .map(|(_, id, parent)| (id.as_str(), parent.as_deref()))
        .collect();
    let labels: Vec<Vec<String>> = serde_json::from_slice(&read("expected.json")?)?;
    let queries: serde_json::Value = serde_json::from_slice(&read("queries.json")?)?;
    let prompts = queries["queries"].as_array().expect("dev queries");
    ensure!(labels.len() == 100 && prompts.len() == 100);
    // Gemma is opt-in: ask for it before the store is opened.
    crate::index_gen::gemma::DEV_DIMS.set(Some(Some(768)));
    let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let db = temp.path().join("recall.db");
    let storage = Arc::new(Storage::open(&db)?);
    let engine = seed_dev(&lab, &storage, &rows)?;
    let keys: Vec<_> = rows.iter().map(|r| r.0.clone()).collect();
    crate::index_gen::gemma::stage_dev(&db, &lab, &keys)?;
    ensure!(crate::index_gen::gemma::dimensions() == Some(768));
    POLICY_OVERRIDE.set(Some(RetrievalPolicy::CrossEncoder));
    ensure!(cross_encoder::global().is_some());
    let embeddings = Arc::new(EmbeddingEngine::new()?);
    let server = CsrServer::new(
        storage,
        embeddings,
        Arc::new(RwLock::new(engine)),
        temp.path().to_owned(),
        temp.path().join("index"),
        None,
        None,
    );
    let mut control = Tally::default();
    let mut arms: Vec<_> = calls
        .iter()
        .map(|_| [Tally::default(), Tally::default()])
        .collect();
    for (i, prompt) in prompts.iter().enumerate() {
        let query = prompt.as_str().expect("dev prompt");
        let run = |alternates, exact| {
            production_rank(&server, query, alternates, exact, &labels[i], &parents)
        };
        let (rank, ms) = run(None, None).await?;
        control.add(i, rank, rank, ms);
        for ((_, calls), [e, ex]) in calls.iter().zip(&mut arms) {
            let call = &calls[i];
            let (e_rank, e_ms) = run(call.alternates.clone(), None).await?;
            e.add(i, e_rank, rank, e_ms);
            let (ex_rank, ex_ms) = if call.exact.as_ref().is_none_or(Vec::is_empty) {
                (e_rank, e_ms)
            } else {
                run(call.alternates.clone(), call.exact.clone()).await?
            };
            ex.add(i, ex_rank, rank, ex_ms);
        }
        if (i + 1).is_multiple_of(25) {
            println!("W2MQ completed {}/100 dev prompts", i + 1);
        }
    }
    control.print("development", "A-query-only");
    ensure!(
        control.recall == [[14, 33], [46, 49]],
        "query-only recall did not reproduce the frozen control"
    );
    for ((name, _), [e, ex]) in calls.iter().zip(&mut arms) {
        e.print(name, "E-original");
        ex.print(name, "E+X-original");
    }
    Ok(())
}

async fn production_rank(
    server: &CsrServer,
    query: &str,
    alternates: Option<Vec<String>>,
    exact: Option<Vec<String>>,
    labels: &[String],
    parents: &HashMap<&str, Option<&str>>,
) -> Result<(Option<usize>, f64)> {
    let before = crate::index_gen::gemma::DEV_LOOKUPS.get();
    let hints = crate::mcp::multiquery::Hints::new(query, alternates.clone(), exact.clone(), None);
    let before_ce = cross_encoder::ce_stats();
    let started = Instant::now();
    let result = server
        .reflect_on_past(Parameters(ReflectOnPastParams {
            query: query.to_owned(),
            project: Some("all".into()),
            alternates,
            exact,
            ..Default::default()
        }))
        .await
        .map_err(|_| anyhow::anyhow!("dev reflect call failed"))?;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    ensure!(
        crate::index_gen::gemma::DEV_LOOKUPS.get() > before,
        "dev query fell back to MiniLM"
    );
    let ce_calls = cross_encoder::ce_stats().calls - before_ce.calls;
    ensure!(ce_calls > 0, "dev query skipped Ettin");
    ensure!(
        hints.phrases.is_empty() || ce_calls == 1,
        "multi-query recall ran Ettin more than once"
    );
    let output = result
        .content
        .first()
        .and_then(|block| block.as_text())
        .ok_or_else(|| anyhow::anyhow!("dev reflect response omitted text"))?;
    ensure!(
        result.is_error != Some(true) && output.text.contains("<search>"),
        "dev reflect returned no search page"
    );
    let rank = output
        .text
        .split("<cid>")
        .skip(1)
        .filter_map(|row| row.split_once("</cid>").map(|(id, _)| id))
        .position(|id| {
            labels.iter().any(|label| label == id)
                || parents
                    .get(id)
                    .copied()
                    .flatten()
                    .is_some_and(|p| labels.iter().any(|label| label == p))
        });
    Ok((rank, ms))
}
