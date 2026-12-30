//! The models the message-part index reads with: one that turns text into a
//! vector and one that scores a piece against a question.
//!
//! They run in this engine's own ONNX runtime. The files are pinned by revision
//! and digest. Only the builder fetches them; a question never starts a
//! download. The two traits keep the rest of the module free of any model, so
//! its tests load none.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue};
use ort::value::Tensor;
use sha2::{Digest, Sha256};
use tokenizers::{
    EncodeInput, Encoding, Tokenizer, TruncationDirection, TruncationParams, TruncationStrategy,
};

use super::vectors::DIMS;
use super::PartSettings;
use crate::embeddings::onnx_embed::{cls_pool, l2_normalize, masked_mean_pool};

/// Turns text into vectors of [`DIMS`] numbers and length 1.
pub trait Embedder: Send + Sync {
    fn passages(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
    fn questions(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
}

/// Scores texts against a question. A higher score answers better.
pub trait Reranker: Send + Sync {
    fn score(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>>;
}

/// The longest input the encoders have places for.
const MAX_TOKENS: usize = 512;
/// Texts of one run. Similar lengths run together, so little of it is padding.
const EMBED_RUN: usize = 8;
const RERANK_RUN: usize = 4;

pub struct ModelFile {
    /// `owner/name/resolve/<revision>/<path>` on huggingface.co.
    from: &'static str,
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pool {
    First,
    Mean,
}

pub struct ModelSpec {
    pub key: &'static str,
    files: &'static [ModelFile],
    pool: Pool,
    question_prefix: &'static str,
    passage_prefix: &'static str,
}

const GRAPH: &str = "model.onnx";
const TOKENIZER: &str = "tokenizer.json";

const BERT_TOKENIZER: ModelFile = ModelFile {
    from: "BAAI/bge-small-en-v1.5/resolve/5c38ec7c405ec4b44b94cc5a9bb96e735b38267a/tokenizer.json",
    name: TOKENIZER,
    bytes: 711_396,
    sha256: "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
};
const GTE_TOKENIZER: ModelFile = ModelFile {
    from: "Alibaba-NLP/gte-reranker-modernbert-base/resolve/f7481e6055501a30fb19d090657df9ec1f79ab2c/tokenizer.json",
    name: TOKENIZER,
    bytes: 3_583_499,
    sha256: "2aea6ff4701d063e7e029b6be695a1659f2caaa2ae4fb0e8b18285818271becd",
};

pub const EMBEDDERS: &[ModelSpec] = &[
    ModelSpec {
        key: "bge-small-en-v1.5",
        files: &[
            ModelFile {
                from: "BAAI/bge-small-en-v1.5/resolve/5c38ec7c405ec4b44b94cc5a9bb96e735b38267a/onnx/model.onnx",
                name: GRAPH,
                bytes: 133_093_490,
                sha256: "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
            },
            BERT_TOKENIZER,
        ],
        pool: Pool::First,
        question_prefix: "",
        passage_prefix: "",
    },
    ModelSpec {
        key: "multilingual-e5-small",
        files: &[
            ModelFile {
                from: "intfloat/multilingual-e5-small/resolve/614241f622f53c4eeff9890bdc4f31cfecc418b3/onnx/model.onnx",
                name: GRAPH,
                bytes: 470_268_510,
                sha256: "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665",
            },
            ModelFile {
                from: "intfloat/multilingual-e5-small/resolve/614241f622f53c4eeff9890bdc4f31cfecc418b3/tokenizer.json",
                name: TOKENIZER,
                bytes: 17_082_730,
                sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
            },
        ],
        pool: Pool::Mean,
        question_prefix: "query: ",
        passage_prefix: "passage: ",
    },
    ModelSpec {
        key: "all-MiniLM-L6-v2",
        files: &[
            ModelFile {
                from: "sentence-transformers/all-MiniLM-L6-v2/resolve/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/onnx/model.onnx",
                name: GRAPH,
                bytes: 90_405_214,
                sha256: "6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452",
            },
            ModelFile {
                from: "sentence-transformers/all-MiniLM-L6-v2/resolve/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/tokenizer.json",
                name: TOKENIZER,
                bytes: 466_247,
                sha256: "be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037",
            },
        ],
        pool: Pool::Mean,
        question_prefix: "",
        passage_prefix: "",
    },
];

pub const RERANKERS: &[ModelSpec] = &[
    ModelSpec {
        key: "gte-reranker-modernbert-base",
        files: &[
            ModelFile {
                from: "Alibaba-NLP/gte-reranker-modernbert-base/resolve/f7481e6055501a30fb19d090657df9ec1f79ab2c/onnx/model.onnx",
                name: GRAPH,
                bytes: 598_803_940,
                sha256: "c6d3226502addbcd4d2cf273802957ebf8a2a6bf94037dcb9b1d95bfc01e5d93",
            },
            GTE_TOKENIZER,
        ],
        pool: Pool::First,
        question_prefix: "",
        passage_prefix: "",
    },
    ModelSpec {
        key: "gte-reranker-modernbert-base-int8",
        files: &[
            ModelFile {
                from: "Alibaba-NLP/gte-reranker-modernbert-base/resolve/f7481e6055501a30fb19d090657df9ec1f79ab2c/onnx/model_int8.onnx",
                name: GRAPH,
                bytes: 150_871_837,
                sha256: "ecc6a0ae67cee3d898167802383112d9185ca9250e07bd5d1fa65019b050179d",
            },
            GTE_TOKENIZER,
        ],
        pool: Pool::First,
        question_prefix: "",
        passage_prefix: "",
    },
    ModelSpec {
        key: "mmarco-mMiniLMv2-L12-H384-v1",
        files: &[
            ModelFile {
                from: "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1/resolve/1427fd652930e4ba29e8149678df786c240d8825/onnx/model.onnx",
                name: GRAPH,
                bytes: 470_883_696,
                sha256: "3e9a03ed1e966f7c5288dd4230e3d6a9bf5e3a170a06f1f4241c5bca12c6487c",
            },
            ModelFile {
                from: "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1/resolve/1427fd652930e4ba29e8149678df786c240d8825/tokenizer.json",
                name: TOKENIZER,
                bytes: 17_082_660,
                sha256: "62c24cdc13d4c9952d63718d6c9fa4c287974249e16b7ade6d5a85e7bbb75626",
            },
        ],
        pool: Pool::First,
        question_prefix: "",
        passage_prefix: "",
    },
    ModelSpec {
        key: "ms-marco-MiniLM-L6-v2",
        files: &[
            ModelFile {
                from: "cross-encoder/ms-marco-MiniLM-L6-v2/resolve/233902d25c440f23af6f7d6e94d2946bac0bee0a/onnx/model.onnx",
                name: GRAPH,
                bytes: 91_011_230,
                sha256: "5d3e70fd0c9ff14b9b5169a51e957b7a9c74897afd0a35ce4bd318150c1d4d4a",
            },
            BERT_TOKENIZER,
        ],
        pool: Pool::First,
        question_prefix: "",
        passage_prefix: "",
    },
    // Its head stands outside the graph, laid out as the engine's own
    // cross-encoder reads it; that reader runs it.
    ModelSpec {
        key: ETTIN,
        files: &[
            ModelFile {
                from: "cross-encoder/ettin-reranker-32m-v1/resolve/b33e5ceb5110773ea9cf5e00c9bedc83a8c2afdd/onnx/model.onnx",
                name: "model_qint8_arm64.onnx",
                bytes: 127_737_036,
                sha256: "31061d9f54e8303f5d95cf3433dcf99f50d5f6de283c3b8357452be8c824142f",
            },
            ModelFile {
                from: "cross-encoder/ettin-reranker-32m-v1/resolve/b33e5ceb5110773ea9cf5e00c9bedc83a8c2afdd/tokenizer.json",
                name: TOKENIZER,
                bytes: 3_583_327,
                sha256: "28c5e078e4c52aa37cf0e6de1a212878f3dbd58dd1c70466298efe0b6b86db35",
            },
            ModelFile {
                from: "cross-encoder/ettin-reranker-32m-v1/resolve/b33e5ceb5110773ea9cf5e00c9bedc83a8c2afdd/2_Dense/model.safetensors",
                name: "2_Dense/model.safetensors",
                bytes: 589_912,
                sha256: "ae4d8431b8ed8afeda16dd51608c4cb7e0f810724a91423dbbb867c047285000",
            },
            ModelFile {
                from: "cross-encoder/ettin-reranker-32m-v1/resolve/b33e5ceb5110773ea9cf5e00c9bedc83a8c2afdd/3_LayerNorm/model.safetensors",
                name: "3_LayerNorm/model.safetensors",
                bytes: 3_224,
                sha256: "3e8b5ae0d2716b538d0cdd8664bef438f20a09a1b79654fc09f19560197d3274",
            },
            ModelFile {
                from: "cross-encoder/ettin-reranker-32m-v1/resolve/b33e5ceb5110773ea9cf5e00c9bedc83a8c2afdd/4_Dense/model.safetensors",
                name: "4_Dense/model.safetensors",
                bytes: 1_684,
                sha256: "03aa39279659756a52fb02cd569b97f2d1fb0d8036ab74d45c4736f358389e01",
            },
        ],
        pool: Pool::First,
        question_prefix: "",
        passage_prefix: "",
    },
];

/// The small re-ranker of the quick ranking.
pub(crate) const ETTIN: &str = "ettin-reranker-32m-v1";

fn spec(list: &'static [ModelSpec], key: &str) -> Result<&'static ModelSpec> {
    list.iter().find(|spec| spec.key == key).ok_or_else(|| {
        let known: Vec<_> = list.iter().map(|spec| spec.key).collect();
        anyhow!("no model is called {key:?}; known: {}", known.join(", "))
    })
}

// ---------------------------------------------------------------- files

/// Where the model files are kept: `CSR_PARTS_MODEL_DIR`, else beside the
/// embedding model the engine already keeps.
fn root() -> PathBuf {
    match std::env::var_os("CSR_PARTS_MODEL_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => crate::embeddings::cache::cache_dir()
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
            .join("parts-models"),
    }
}

/// The re-ranker a Mac runs on its GPU, and the files it reads there in place
/// of the graph.
pub(crate) const GTE: &str = "gte-reranker-modernbert-base";
const WEIGHTS: &str = "model.safetensors";
const GPU_FILES: &[ModelFile] = &[
    ModelFile {
        from: "Alibaba-NLP/gte-reranker-modernbert-base/resolve/f7481e6055501a30fb19d090657df9ec1f79ab2c/model.safetensors",
        name: WEIGHTS,
        bytes: 598_436_708,
        sha256: "13c533d902d6a48fa97375c6856c3e60854f9228ea760e3fc18ebde057e0cf31",
    },
    GTE_TOKENIZER,
];

/// Whether the GPU runs the re-ranker in this process, or why it does not.
/// Asked of the system once; a call that failed on it settles it for good.
static GPU: Mutex<Option<std::result::Result<(), String>>> = Mutex::new(None);

pub fn gpu() -> std::result::Result<(), String> {
    let Ok(mut known) = GPU.lock() else {
        return Err("its state is unknown".to_owned());
    };
    known
        .get_or_insert_with(|| {
            if std::env::var("CSR_PARTS_GPU").is_ok_and(|v| v.trim() == "0") {
                return Err("turned off by CSR_PARTS_GPU=0".to_owned());
            }
            #[cfg(target_os = "macos")]
            return super::metal::usable().map_err(|e| format!("{e:#}"));
            #[cfg(not(target_os = "macos"))]
            Err("only a Mac's GPU is supported".to_owned())
        })
        .clone()
}

#[cfg(target_os = "macos")]
fn gpu_failed(error: &anyhow::Error) {
    tracing::warn!("the GPU no longer runs the re-ranker: {error:#}");
    if let Ok(mut known) = GPU.lock() {
        *known = Some(Err(format!("it failed: {error:#}")));
    }
}

impl ModelSpec {
    fn dir(&self) -> PathBuf {
        root().join(self.key)
    }

    fn on_gpu(&self) -> bool {
        self.key == GTE && gpu().is_ok()
    }

    /// What this machine needs of it.
    fn files(&self) -> &'static [ModelFile] {
        if self.on_gpu() {
            GPU_FILES
        } else {
            self.files
        }
    }

    /// Whether a file is there in full. The digest was checked when it was put
    /// in place.
    fn holds(&self, file: &ModelFile) -> bool {
        std::fs::metadata(self.dir().join(file.name)).is_ok_and(|m| m.len() == file.bytes)
    }

    fn is_here(&self) -> bool {
        self.files().iter().all(|file| self.holds(file))
    }

    async fn fetch(&self, file: &ModelFile) -> Result<()> {
        let target = self.dir().join(file.name);
        let dir = target.parent().context("a model file has a folder")?;
        std::fs::create_dir_all(dir)?;
        let url = format!("https://huggingface.co/{}", file.from);
        // A download that stalls ends in an error instead of holding the builder.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()?;
        let mut reply = client.get(&url).send().await?.error_for_status()?;
        let mut part = tempfile::NamedTempFile::new_in(dir)?;
        let mut hash = Sha256::new();
        while let Some(bytes) = reply.chunk().await? {
            part.write_all(&bytes)?;
            hash.update(&bytes);
        }
        let digest = crate::eval::embed_sample::hex(&hash.finalize());
        ensure!(
            digest == file.sha256,
            "{url} is not the pinned file: {digest}"
        );
        part.as_file().sync_all()?;
        part.persist(&target)?;
        Ok(())
    }
}

/// The weights an embedder's GPU form reads. Only the builder uses that form:
/// a question is one short text, which the CPU embeds in milliseconds.
fn gpu_weights(key: &str) -> Option<&'static ModelFile> {
    const FILES: &[(&str, ModelFile)] = &[
        (
            "bge-small-en-v1.5",
            ModelFile {
                from: "BAAI/bge-small-en-v1.5/resolve/5c38ec7c405ec4b44b94cc5a9bb96e735b38267a/model.safetensors",
                name: WEIGHTS,
                bytes: 133_466_304,
                sha256: "3c9f31665447c8911517620762200d2245a2518d6e7208acc78cd9db317e21ad",
            },
        ),
        (
            "multilingual-e5-small",
            ModelFile {
                from: "intfloat/multilingual-e5-small/resolve/614241f622f53c4eeff9890bdc4f31cfecc418b3/model.safetensors",
                name: WEIGHTS,
                bytes: 470_641_600,
                sha256: "1a55775f53449dac10a2bcbc312469fac40b96d53198c407081a831f81c98477",
            },
        ),
        (
            "all-MiniLM-L6-v2",
            ModelFile {
                from: "sentence-transformers/all-MiniLM-L6-v2/resolve/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/model.safetensors",
                name: WEIGHTS,
                bytes: 90_868_376,
                sha256: "53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db",
            },
        ),
    ];
    let known = FILES.iter().find(|(known, _)| *known == key);
    known.map(|(_, file)| file).filter(|_| gpu().is_ok())
}

fn wanted(settings: &PartSettings) -> Result<Vec<&'static ModelSpec>> {
    let mut specs = vec![spec(EMBEDDERS, &settings.embedder)?];
    specs.extend(rerankers(settings)?);
    Ok(specs)
}

fn rerankers(settings: &PartSettings) -> Result<Vec<&'static ModelSpec>> {
    let mut specs = Vec::new();
    if settings.reranker.is_empty() {
        return Ok(specs);
    }
    let big = spec(RERANKERS, &settings.reranker)?;
    if !settings.first_reranker.is_empty() && !big.on_gpu() {
        specs.push(spec(RERANKERS, &settings.first_reranker)?);
    }
    specs.push(big);
    Ok(specs)
}

/// The models `settings` ask for on this machine, and the bytes to fetch.
pub fn describe(settings: &PartSettings) -> serde_json::Value {
    let specs = wanted(settings).unwrap_or_default();
    let bytes: u64 = missing(settings)
        .iter()
        .flatten()
        .map(|(_, file)| file.bytes)
        .sum();
    serde_json::json!({
        "models": specs.iter().map(|spec| spec.key).collect::<Vec<_>>(),
        "gpu": gpu().map_or_else(|why| format!("not used: {why}"), |()| "used".to_owned()),
        "to_fetch_mb": bytes / 1_000_000,
        "folder": root().display().to_string(),
    })
}

/// Whether every model `settings` names is on this machine.
pub fn ready(settings: &PartSettings) -> bool {
    wanted(settings).is_ok_and(|specs| specs.iter().all(|spec| spec.is_here()))
}

/// The files the builder still has to fetch.
fn missing(settings: &PartSettings) -> Result<Vec<(&'static ModelSpec, &'static ModelFile)>> {
    let embedder = spec(EMBEDDERS, &settings.embedder)?;
    Ok(wanted(settings)?
        .into_iter()
        .flat_map(|spec| spec.files().iter().map(move |file| (spec, file)))
        .chain(gpu_weights(embedder.key).map(|file| (embedder, file)))
        .filter(|(spec, file)| !spec.holds(file))
        .collect())
}

/// File pins for offline use. A builder also needs the GPU embedder weights.
/// Until the language is known, setup gets the rerankers alone.
fn offline_files(
    settings: &PartSettings,
    builder: bool,
) -> Result<Vec<(&'static ModelSpec, &'static ModelFile)>> {
    let pending = settings.embedder == super::language::AUTO;
    let specs = if pending {
        rerankers(settings)?
    } else {
        wanted(settings)?
    };
    let mut files: Vec<_> = specs
        .into_iter()
        .flat_map(|spec| spec.files().iter().map(move |file| (spec, file)))
        .collect();
    if builder && !pending {
        let embedder = spec(EMBEDDERS, &settings.embedder)?;
        if let Some(file) = gpu_weights(embedder.key) {
            files.push((embedder, file));
        }
    }
    Ok(files)
}

fn unverified(
    settings: &PartSettings,
    builder: bool,
) -> Result<Vec<(&'static ModelSpec, &'static ModelFile)>> {
    Ok(offline_files(settings, builder)?
        .into_iter()
        .filter(|(spec, file)| {
            !super::offline::checked_file(
                &spec.dir().join(file.name),
                Some(file.bytes),
                file.sha256,
            )
        })
        .collect())
}

pub(crate) fn offline_missing(settings: &PartSettings, builder: bool) -> Result<Vec<String>> {
    Ok(unverified(settings, builder)?
        .into_iter()
        .map(|(spec, file)| format!("{} {}", spec.key, file.name))
        .collect())
}

pub(crate) fn fetch_offline(settings: &PartSettings) -> Result<()> {
    fetch_files(unverified(settings, true)?)
}

/// Fetch what is missing. For the builder only. Runs on a thread of its own,
/// so a caller inside an async runtime may use it.
pub fn fetch_missing(settings: &PartSettings) -> Result<()> {
    fetch_files(missing(settings)?)
}

fn fetch_files(missing: Vec<(&'static ModelSpec, &'static ModelFile)>) -> Result<()> {
    if missing.is_empty() {
        return Ok(());
    }
    std::thread::scope(|scope| {
        let work = scope.spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(async {
                    for (spec, file) in missing {
                        let size = file.bytes / 1_000_000;
                        eprintln!("CSR: fetching {} {} ({size} MB)", spec.key, file.name);
                        spec.fetch(file)
                            .await
                            .with_context(|| format!("model {}", spec.key))?;
                    }
                    Ok(())
                })
        });
        work.join()
            .unwrap_or_else(|_| Err(anyhow!("the model download stopped")))
    })
}

// ---------------------------------------------------------------- running

fn ort_err<E: std::fmt::Display>(e: E) -> anyhow::Error {
    anyhow!("ort: {e}")
}

/// How many threads a model gets: `CSR_PARTS_THREADS`, else the machine's cores
/// up to 8. More did not help one question on any machine measured.
pub fn default_threads() -> usize {
    std::env::var("CSR_PARTS_THREADS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|n| (1..=crate::runtime::MAX_THREAD_OVERRIDE).contains(n))
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get().min(8)))
}

/// The tokenizer of a model. It cuts a text, or the longer side of a pair, to
/// `tokens` and does not pad: each run is padded to its own longest.
fn pair_tokenizer(spec: &ModelSpec, tokens: usize) -> Result<Tokenizer> {
    let mut tokenizer = Tokenizer::from_file(spec.dir().join(TOKENIZER))
        .map_err(|e| anyhow!("tokenizer of {}: {e}", spec.key))?;
    tokenizer.with_padding(None);
    tokenizer
        .with_truncation(Some(TruncationParams {
            direction: TruncationDirection::Right,
            max_length: tokens.clamp(16, MAX_TOKENS),
            strategy: TruncationStrategy::LongestFirst,
            stride: 0,
        }))
        .map_err(|e| anyhow!("tokenizer of {}: {e}", spec.key))?;
    Ok(tokenizer)
}

/// A tokenizer and one or more sessions of one graph.
struct Encoder {
    tokenizer: Tokenizer,
    sessions: Vec<Mutex<Session>>,
    pad: i64,
    takes_types: bool,
}

/// One run's output: a row of numbers per input, and the inputs' lengths.
struct Output {
    shape: Vec<usize>,
    data: Vec<f32>,
    mask: Vec<i64>,
}

impl Encoder {
    fn load(spec: &ModelSpec, sessions: usize, threads: usize, tokens: usize) -> Result<Self> {
        let dir = spec.dir();
        let open = || -> Result<Session> {
            Session::builder()
                .map_err(ort_err)?
                .with_optimization_level(GraphOptimizationLevel::All)
                .map_err(ort_err)?
                // Every shape would otherwise plant a buffer that stays.
                .with_memory_pattern(false)
                .map_err(ort_err)?
                .with_intra_threads(threads.max(1))
                .map_err(ort_err)?
                .commit_from_file(dir.join(GRAPH))
                .map_err(ort_err)
        };
        // Side by side: the word list of a model for many languages takes longer
        // to read than its graph.
        let (tokenizer, sessions) = std::thread::scope(|scope| {
            let tokenizer = scope.spawn(|| pair_tokenizer(spec, tokens));
            let sessions = (0..sessions.max(1))
                .map(|_| open().map(Mutex::new))
                .collect::<Result<Vec<_>>>();
            (tokenizer.join(), sessions)
        });
        let tokenizer = tokenizer.map_err(|_| anyhow!("a model load stopped"))??;
        let sessions = sessions.with_context(|| format!("load {}", spec.key))?;
        let pad = ["[PAD]", "<pad>"]
            .iter()
            .find_map(|token| tokenizer.token_to_id(token))
            .unwrap_or(0);
        let takes_types = sessions[0]
            .lock()
            .map_err(|_| anyhow!("model lock"))?
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids");
        Ok(Self {
            tokenizer,
            sessions,
            pad: i64::from(pad),
            takes_types,
        })
    }

    /// Encode, group by length, run every group and give `take` each output
    /// with the places of its inputs.
    fn run(
        &self,
        inputs: Vec<EncodeInput<'_>>,
        group: usize,
        take: impl Fn(&[usize], Output) -> Result<()> + Sync,
    ) -> Result<()> {
        let encoded = self
            .tokenizer
            .encode_batch(inputs, true)
            .map_err(|e| anyhow!("tokenize: {e}"))?;
        let mut order: Vec<usize> = (0..encoded.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(encoded[i].len()));
        let groups: Vec<&[usize]> = order.chunks(group.max(1)).collect();
        let next = AtomicUsize::new(0);
        let work = |session: &Mutex<Session>| -> Result<()> {
            while let Some(places) = groups.get(next.fetch_add(1, Ordering::Relaxed)) {
                take(places, self.forward(session, &encoded, places)?)?;
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            let others: Vec<_> = self.sessions[1..]
                .iter()
                .map(|session| scope.spawn(|| work(session)))
                .collect();
            let mut done = work(&self.sessions[0]);
            for other in others {
                let other = other
                    .join()
                    .unwrap_or_else(|_| bail!("a model run stopped"));
                done = done.and(other);
            }
            done
        })
    }

    fn forward(
        &self,
        session: &Mutex<Session>,
        encoded: &[Encoding],
        places: &[usize],
    ) -> Result<Output> {
        let rows = places.len();
        let width = places.iter().map(|&i| encoded[i].len()).max().unwrap_or(0);
        ensure!(width > 0, "the tokenizer gave no token");
        let mut ids = vec![self.pad; rows * width];
        let mut mask = vec![0i64; rows * width];
        let mut types = vec![0i64; rows * width];
        for (row, &i) in places.iter().enumerate() {
            let from = row * width;
            for (at, (id, kind)) in encoded[i]
                .get_ids()
                .iter()
                .zip(encoded[i].get_type_ids())
                .enumerate()
            {
                ids[from + at] = i64::from(*id);
                types[from + at] = i64::from(*kind);
                mask[from + at] = 1;
            }
        }
        let tensor = |values: Vec<i64>| -> Result<SessionInputValue<'static>> {
            Ok(
                Tensor::from_array(([rows, width], values.into_boxed_slice()))
                    .map_err(ort_err)?
                    .into(),
            )
        };
        let mut feed = vec![
            ("input_ids", tensor(ids)?),
            ("attention_mask", tensor(mask.clone())?),
        ];
        if self.takes_types {
            feed.push(("token_type_ids", tensor(types)?));
        }
        let mut session = session.lock().map_err(|_| anyhow!("model lock"))?;
        let outputs = session.run(feed).map_err(ort_err)?;
        let (shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(ort_err)?;
        Ok(Output {
            shape: shape.iter().map(|&n| n as usize).collect(),
            data: data.to_vec(),
            mask,
        })
    }
}

/// Take results that arrive in any order and give them back in input order.
fn gathered<T: Clone + Default + Send>(
    len: usize,
    run: impl FnOnce(&Mutex<Vec<T>>) -> Result<()>,
) -> Result<Vec<T>> {
    let slots = Mutex::new(vec![T::default(); len]);
    run(&slots)?;
    slots.into_inner().map_err(|_| anyhow!("model results"))
}

pub struct OnnxEmbedder {
    encoder: Encoder,
    spec: &'static ModelSpec,
}

impl OnnxEmbedder {
    pub fn load(key: &str, sessions: usize, threads: usize) -> Result<Self> {
        let spec = spec(EMBEDDERS, key)?;
        Ok(Self {
            encoder: Encoder::load(spec, sessions, threads, MAX_TOKENS)?,
            spec,
        })
    }

    fn embed(&self, texts: &[&str], prefix: &str) -> Result<Vec<Vec<f32>>> {
        let inputs = texts
            .iter()
            .map(|text| EncodeInput::Single(format!("{prefix}{text}").into()))
            .collect();
        gathered(texts.len(), |slots| {
            self.encoder.run(inputs, EMBED_RUN, |places, out| {
                ensure!(
                    out.shape.len() == 3 && out.shape[0] == places.len() && out.shape[2] == DIMS,
                    "{} gave {:?}",
                    self.spec.key,
                    out.shape
                );
                let (rows, width) = (out.shape[0], out.shape[1]);
                let vectors = match self.spec.pool {
                    Pool::First => cls_pool(&out.data, rows, width, DIMS),
                    Pool::Mean => masked_mean_pool(&out.data, &out.mask, rows, width, DIMS),
                };
                let mut slots = slots.lock().map_err(|_| anyhow!("model results"))?;
                for (&place, mut vector) in places.iter().zip(vectors) {
                    l2_normalize(&mut vector);
                    slots[place] = vector;
                }
                Ok(())
            })
        })
    }
}

impl Embedder for OnnxEmbedder {
    fn passages(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embed(texts, self.spec.passage_prefix)
    }

    fn questions(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embed(texts, self.spec.question_prefix)
    }
}

pub struct OnnxReranker {
    encoder: Encoder,
    key: &'static str,
}

impl OnnxReranker {
    pub fn load(key: &str, sessions: usize, threads: usize, tokens: usize) -> Result<Self> {
        let spec = spec(RERANKERS, key)?;
        Ok(Self {
            encoder: Encoder::load(spec, sessions, threads, tokens)?,
            key: spec.key,
        })
    }
}

impl Reranker for OnnxReranker {
    fn score(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>> {
        let inputs = texts
            .iter()
            .map(|text| EncodeInput::Dual(question.into(), (*text).into()))
            .collect();
        gathered(texts.len(), |slots| {
            self.encoder.run(inputs, RERANK_RUN, |places, out| {
                ensure!(
                    out.data.len() == places.len(),
                    "{} gave {:?}",
                    self.key,
                    out.shape
                );
                let mut slots = slots.lock().map_err(|_| anyhow!("model results"))?;
                for (&place, score) in places.iter().zip(out.data) {
                    slots[place] = score;
                }
                Ok(())
            })
        })
    }
}

impl Reranker for crate::search::cross_encoder::CrossEncoder {
    fn score(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>> {
        // By length, so a run of short texts is not padded to a long one.
        let mut order: Vec<usize> = (0..texts.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(texts[i].len()));
        let sorted: Vec<&str> = order.iter().map(|&i| texts[i]).collect();
        let scores = Self::score(self, question, &sorted)?;
        ensure!(scores.len() == texts.len(), "a text has no score");
        let mut out = vec![0.0; texts.len()];
        for (place, score) in order.into_iter().zip(scores) {
            out[place] = score;
        }
        Ok(out)
    }
}

/// The re-ranker on the Mac's GPU. A failed call ends its use in this process:
/// the next question asks [`ready`] again and gets the CPU's files.
#[cfg(target_os = "macos")]
struct GpuReranker(Mutex<super::metal::rerank::MetalReranker>);

#[cfg(target_os = "macos")]
impl GpuReranker {
    fn load(spec: &ModelSpec, tokens: usize) -> Result<Self> {
        let tokenizer = pair_tokenizer(spec, tokens)?;
        let weights = spec.dir().join(WEIGHTS);
        let model = super::metal::rerank::MetalReranker::load(&weights, tokenizer);
        model
            .inspect_err(gpu_failed)
            .map(|model| Self(Mutex::new(model)))
    }
}

/// An embedder on the Mac's GPU, for the builder.
#[cfg(target_os = "macos")]
struct GpuEmbedder {
    model: Mutex<super::metal::embed::MetalEmbedder>,
    spec: &'static ModelSpec,
}

#[cfg(target_os = "macos")]
impl GpuEmbedder {
    fn load(spec: &'static ModelSpec) -> Result<Self> {
        let tokenizer = pair_tokenizer(spec, MAX_TOKENS)?;
        let first = spec.pool == Pool::First;
        let weights = spec.dir().join(WEIGHTS);
        let model = super::metal::embed::MetalEmbedder::load(&weights, tokenizer, first)?;
        Ok(Self {
            model: Mutex::new(model),
            spec,
        })
    }

    fn embed(&self, texts: &[&str], prefix: &str) -> Result<Vec<Vec<f32>>> {
        let texts = texts.iter().map(|text| format!("{prefix}{text}")).collect();
        let mut model = self.model.lock().map_err(|_| anyhow!("model lock"))?;
        model.embed(texts)
    }
}

#[cfg(target_os = "macos")]
impl Embedder for GpuEmbedder {
    fn passages(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embed(texts, self.spec.passage_prefix)
    }

    fn questions(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embed(texts, self.spec.question_prefix)
    }
}

/// The embedder for building an index: the GPU's where it runs and its weights
/// are here, else the CPU's with one thread for each of `threads` sessions,
/// which scales better than one session with many. Says which.
pub fn bulk_embedder(
    settings: &PartSettings,
    threads: usize,
) -> Result<(Box<dyn Embedder>, String)> {
    let key = settings.embedder.as_str();
    #[cfg(target_os = "macos")]
    {
        let spec = spec(EMBEDDERS, key)?;
        if gpu_weights(key).is_some_and(|file| spec.holds(file)) {
            match GpuEmbedder::load(spec) {
                Ok(model) => return Ok((Box::new(model), format!("{key} on the GPU"))),
                Err(error) => tracing::warn!("the GPU does not run {key}: {error:#}"),
            }
        }
    }
    // A container's share of a machine is less than the cores it sees.
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let sessions = threads.clamp(1, cores);
    let model = OnnxEmbedder::load(key, sessions, 1)?;
    Ok((
        Box::new(model),
        format!("{key} on the CPU, {sessions} threads"),
    ))
}

#[cfg(target_os = "macos")]
impl Reranker for GpuReranker {
    fn score(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>> {
        let mut model = self.0.lock().map_err(|_| anyhow!("model lock"))?;
        let scores = model.score(question, texts).inspect_err(gpu_failed)?;
        ensure!(
            scores.iter().all(|score| score.is_finite()),
            "the GPU gave a score that is no number"
        );
        Ok(scores)
    }
}

fn reranker(key: &str, threads: usize, tokens: usize) -> Result<Option<Arc<dyn Reranker>>> {
    if key.is_empty() {
        return Ok(None);
    }
    let spec = spec(RERANKERS, key)?;
    #[cfg(target_os = "macos")]
    if spec.on_gpu() {
        return Ok(Some(Arc::new(GpuReranker::load(spec, tokens)?)));
    }
    if key == ETTIN {
        let model = crate::search::cross_encoder::CrossEncoder::load(&spec.dir())?;
        return Ok(Some(Arc::new(model)));
    }
    Ok(Some(Arc::new(OnnxReranker::load(key, 1, threads, tokens)?)))
}

// ---------------------------------------------------------------- shared

/// The models a question needs, held between questions and let go when idle.
#[derive(Clone)]
pub struct Loaded {
    pub embedder: Arc<dyn Embedder>,
    /// Orders the pool when the settings ask for two steps on the CPU.
    pub first: Option<Arc<dyn Reranker>>,
    pub reranker: Option<Arc<dyn Reranker>>,
    /// Which re-ranker runs and where, for the page and the status.
    pub ranker: String,
}

#[derive(Default)]
struct Shared {
    held: HashMap<String, Loaded>,
    used: Option<Instant>,
}

fn shared() -> &'static Mutex<Shared> {
    static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
    SHARED.get_or_init(Mutex::default)
}

/// Which re-ranker `settings` run and where, on a machine whose GPU runs one or
/// not, and whether in two steps. Told without loading a model.
pub fn plan(settings: &PartSettings, gpu: bool) -> (String, bool) {
    let big = settings.reranker.as_str();
    match settings.first_reranker.as_str() {
        _ if big.is_empty() => ("none".to_owned(), false),
        _ if big == GTE && gpu => (format!("{big} on the GPU"), false),
        "" => (format!("{big} on the CPU"), false),
        small => (format!("{small}, then {big} on the CPU"), true),
    }
}

/// The models of `settings`, loaded on the first question that needs them.
/// The caller has checked [`ready`].
pub fn loaded(settings: &PartSettings) -> Result<Loaded> {
    let key = format!(
        "{}\0{}\0{}\0{}\0{}",
        settings.embedder,
        settings.first_reranker,
        settings.reranker,
        settings.rerank_tokens,
        gpu().is_ok()
    );
    let mut shared = shared().lock().map_err(|_| anyhow!("model lock"))?;
    shared.used = Some(Instant::now());
    if let Some(held) = shared.held.get(&key) {
        return Ok(held.clone());
    }
    let threads = default_threads();
    let tokens = settings.rerank_tokens;
    let (ranker, two_steps) = plan(settings, gpu().is_ok());
    let first = if two_steps {
        settings.first_reranker.as_str()
    } else {
        ""
    };
    // Side by side: somebody waits for the first question after a pause.
    let (embedder, first, reranker) = std::thread::scope(|scope| {
        let embedder = scope.spawn(|| OnnxEmbedder::load(&settings.embedder, 1, threads.min(4)));
        let first = scope.spawn(|| reranker(first, threads, tokens));
        let reranker = reranker(&settings.reranker, threads, tokens);
        (embedder.join(), first.join(), reranker)
    });
    let stopped = |_| anyhow!("a model load stopped");
    let held = Loaded {
        embedder: Arc::new(embedder.map_err(stopped)??),
        first: first.map_err(stopped)??,
        reranker: reranker?,
        ranker,
    };
    shared.held.clear();
    shared.held.insert(key, held.clone());
    Ok(held)
}

/// Let the models go when no question asked for them in `idle`. Says whether
/// it did.
pub fn release_if_idle(idle: Duration) -> bool {
    let Ok(mut shared) = shared().lock() else {
        return false;
    };
    let over = shared.used.is_some_and(|used| used.elapsed() >= idle);
    if over {
        *shared = Shared::default();
    }
    over
}

/// Milliseconds of each part of the first question after a pause.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn load_times(settings: &PartSettings, texts: &[&str]) -> Result<String> {
    let mut said = Vec::new();
    let mut lap = Instant::now();
    let mut told = |what: &str| {
        said.push(format!("{what} {}", lap.elapsed().as_millis()));
        lap = Instant::now();
    };
    let spec = spec(RERANKERS, &settings.reranker)?;
    drop(OnnxEmbedder::load(&settings.embedder, 1, 4)?);
    told("embedder");
    let tokenizer = pair_tokenizer(spec, settings.rerank_tokens)?;
    told("tokenizer");
    let weights = spec.dir().join(WEIGHTS);
    drop(super::metal::rerank::MetalReranker::load(
        &weights, tokenizer,
    )?);
    told("weights");
    release_if_idle(Duration::ZERO);
    let held = loaded(settings)?;
    told("| all, as a question does");
    held.embedder.questions(&["why did the door stick"])?;
    told("| first vector");
    let model = held.reranker.context("a re-ranker")?;
    model.score("why did the door stick", texts)?;
    told("first scores");
    let scores = model.score("why did the door stick", texts)?;
    told("next scores");
    let bits: Vec<u8> = scores.iter().flat_map(|s| s.to_le_bytes()).collect();
    said.push(format!("bits {}", &blake3::hash(&bits).to_hex()[..12]));
    Ok(said.join(", "))
}

#[cfg(test)]
pub(crate) mod stand_ins {
    use super::*;

    /// Hashes the words of a text into a vector: texts that share words are
    /// near, and no file is read.
    pub(crate) struct WordVectors;

    impl Embedder for WordVectors {
        fn passages(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            Ok(texts
                .iter()
                .map(|text| {
                    let mut out = vec![0f32; DIMS];
                    for word in super::super::words::different(text) {
                        let hash = blake3::hash(word.as_bytes());
                        let at =
                            usize::from(hash.as_bytes()[0]) * 256 + usize::from(hash.as_bytes()[1]);
                        out[at % DIMS] += 1.0;
                    }
                    out[0] += 0.01;
                    l2_normalize(&mut out);
                    out
                })
                .collect())
        }

        fn questions(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            self.passages(texts)
        }
    }

    /// Counts the question's words a text holds.
    pub(crate) struct WordCount;

    impl Reranker for WordCount {
        fn score(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>> {
            let asked = super::super::words::different(question);
            Ok(texts
                .iter()
                .map(|text| {
                    let held = super::super::words::different(text);
                    asked.iter().filter(|word| held.contains(word)).count() as f32
                })
                .collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_files_wait_for_the_language_choice() {
        use crate::parts::language;
        for chosen in [language::AUTO, language::ENGLISH, language::MANY] {
            let settings = PartSettings {
                embedder: chosen.to_owned(),
                first_reranker: String::new(),
                reranker: ETTIN.to_owned(),
                ..PartSettings::default()
            };
            let files = offline_files(&settings, true).unwrap();
            let names: std::collections::HashSet<_> = files
                .iter()
                .filter_map(|(spec, _)| {
                    EMBEDDERS
                        .iter()
                        .any(|known| known.key == spec.key)
                        .then_some(spec.key)
                })
                .collect();
            if chosen == language::AUTO {
                assert!(names.is_empty());
            } else {
                assert_eq!(names, std::collections::HashSet::from([chosen]));
            }
            assert!(files.iter().any(|(spec, _)| spec.key == ETTIN));
        }
    }

    #[test]
    fn every_model_has_a_graph_a_tokenizer_and_a_full_digest() {
        for spec in EMBEDDERS.iter().chain(RERANKERS) {
            let names: Vec<_> = spec.files.iter().map(|file| file.name).collect();
            assert!(names.contains(&TOKENIZER), "{}", spec.key);
            assert_eq!(names.contains(&GRAPH), spec.key != ETTIN);
            for file in spec.files {
                assert_eq!(file.sha256.len(), 64);
                assert!(file.bytes > 0 && file.from.contains("/resolve/"));
            }
        }
    }

    /// Fetching, counting and `ready` all go through `wanted`.
    #[test]
    fn each_ranking_wants_its_own_re_ranker_alone() {
        use crate::parts::language;
        let of = |reranker: &str| -> Vec<&str> {
            let settings = PartSettings {
                embedder: language::ENGLISH.to_owned(),
                reranker: reranker.to_owned(),
                ..PartSettings::default()
            };
            wanted(&settings).unwrap().iter().map(|s| s.key).collect()
        };
        assert_eq!(of(ETTIN), [language::ENGLISH, ETTIN]);
        assert_eq!(of(GTE), [language::ENGLISH, GTE]);
    }

    #[test]
    fn the_default_settings_name_known_models_and_a_wrong_name_is_told() {
        use crate::parts::language;
        let settings = PartSettings::default();
        assert_eq!(settings.embedder, language::AUTO);
        for key in [language::ENGLISH, language::MANY] {
            assert!(spec(EMBEDDERS, key).is_ok(), "{key}");
        }
        assert!(settings.reranker.is_empty() || spec(RERANKERS, &settings.reranker).is_ok());
        let error = spec(EMBEDDERS, "bge").err().unwrap().to_string();
        assert!(error.contains("bge-small-en-v1.5"), "{error}");
    }
}
