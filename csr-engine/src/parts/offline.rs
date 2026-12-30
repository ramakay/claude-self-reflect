//! What a machine has on disk for import and search, without a network call.

use super::{language, models, PartSettings};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// A successful or failed digest can be reused while the same file is there.
/// We hash a new or changed file once, and publish the result beside it.
pub(crate) fn checked_file(path: &Path, bytes: Option<u64>, expected: &str) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() || bytes.is_some_and(|size| size != meta.len()) {
        return false;
    }
    let stamp = file_stamp(&meta);
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let receipt = path.with_file_name(format!(".{name}.csr-sha256"));
    if let Ok(saved) = std::fs::read_to_string(&receipt) {
        if let Some(digest) = saved.strip_prefix(&format!("{stamp}\n")) {
            return digest == expected;
        }
    }
    let Ok(digest) = crate::eval::embed_sample::sha256_file(path) else {
        return false;
    };
    if !path
        .metadata()
        .is_ok_and(|after| file_stamp(&after) == stamp)
    {
        return false;
    }
    if settled(&meta, std::time::SystemTime::now()) {
        save_receipt(&receipt, &format!("{stamp}\n{digest}"));
    }
    digest == expected
}

/// File clocks tick coarsely, so a second write of the same size, moments after
/// the first, can leave the same stamp. A file that changed in the last three
/// seconds gets no receipt: the next check hashes it again.
fn settled(meta: &std::fs::Metadata, now: std::time::SystemTime) -> bool {
    use std::time::{Duration, UNIX_EPOCH};
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        u64::try_from(meta.ctime())
            .ok()
            .map(|seconds| UNIX_EPOCH + Duration::from_secs(seconds))
    };
    #[cfg(not(unix))]
    let changed = meta.modified().ok();
    changed
        .and_then(|at| now.duration_since(at).ok())
        .is_some_and(|age| age > Duration::from_secs(3))
}

fn save_receipt(path: &Path, text: &str) {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        if let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) {
            if temp.write_all(text.as_bytes()).is_ok() {
                let _ = temp.persist(path);
            }
        }
    }
}

fn file_stamp(meta: &std::fs::Metadata) -> String {
    let stamp = format!("{} {:?}", meta.len(), meta.modified().ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{stamp} {} {} {} {}",
            meta.dev(),
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec()
        )
    }
    #[cfg(not(unix))]
    {
        stamp
    }
}

/// The Hugging Face cache reference used by fastembed. Load the graph and
/// tokenizer from those bytes, so a missing file cannot initiate a download.
fn minilm(cache: &Path) -> Result<()> {
    use fastembed::{
        InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel,
    };
    let info = TextEmbedding::get_model_info(&crate::embeddings::CHUNK_EMBEDDING_MODEL)?;
    let root = cache.join(format!("models--{}", info.model_code.replace('/', "--")));
    let revision = std::fs::read_to_string(root.join("refs/main"))?;
    let revision = revision.trim();
    anyhow::ensure!(
        !revision.is_empty() && revision.chars().all(|c| c.is_ascii_hexdigit()),
        "Invalid MiniLM cache reference"
    );
    let snapshot = root.join("snapshots").join(revision);
    let files = [
        &info.model_file[..],
        "tokenizer.json",
        "config.json",
        "special_tokens_map.json",
        "tokenizer_config.json",
    ];
    let fingerprint = || -> Result<String> {
        let mut parts = Vec::new();
        for name in files {
            let meta = snapshot.join(name).metadata()?;
            anyhow::ensure!(meta.is_file() && meta.len() > 0, "Empty MiniLM file {name}");
            parts.push(format!("{name}: {}", file_stamp(&meta)));
        }
        Ok(parts.join("\n"))
    };
    let stamp = fingerprint()?;
    let receipt = snapshot.join(".csr-minilm-load-v1");
    if std::fs::read_to_string(&receipt).ok().as_deref() == Some(stamp.as_str()) {
        return Ok(());
    }
    let read = |name: &str| std::fs::read(snapshot.join(name));
    let tokenizer = TokenizerFiles {
        tokenizer_file: read("tokenizer.json")?,
        config_file: read("config.json")?,
        special_tokens_map_file: read("special_tokens_map.json")?,
        tokenizer_config_file: read("tokenizer_config.json")?,
    };
    let graph = UserDefinedEmbeddingModel::new(read(&info.model_file)?, tokenizer)
        .with_pooling(Pooling::Mean);
    TextEmbedding::try_new_from_user_defined(
        graph,
        InitOptionsUserDefined::new().with_intra_threads(1),
    )?;
    anyhow::ensure!(
        fingerprint()? == stamp,
        "MiniLM files changed during the check"
    );
    save_receipt(&receipt, &stamp);
    Ok(())
}

fn minilm_cache() -> PathBuf {
    std::env::var_os("HF_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(crate::embeddings::cache::cache_dir)
}

/// The builder keeps the chosen language until its index needs rebuilding.
/// A pending choice stays pending so setup fetches no embedder.
fn part_settings(data_dir: &Path) -> Result<Option<PartSettings>> {
    if !super::enabled() {
        return Ok(None);
    }
    let dir = super::store::folder(data_dir);
    Ok(Some(PartSettings::load()?.kept_with(&dir)?))
}

/// A question needs a serving index as well as its models.
fn index_problem(dir: &Path, settings: &PartSettings, daemon_up: bool) -> Result<Option<String>> {
    if settings.embedder == language::AUTO {
        let instruction = if daemon_up {
            "it builds in the background"
        } else {
            "run csr-engine vindex parts"
        };
        return Ok(Some(format!(
            "no: the message index is not built yet ({instruction})"
        )));
    }
    let Some(store) = super::store::PartStore::open_read(dir)? else {
        return Ok(Some(
            "no: the message index is not built yet (run csr-engine vindex parts)".into(),
        ));
    };
    Ok((!store.serves(settings)?).then(|| {
        "no: the message index does not serve the current settings (run csr-engine vindex parts)".into()
    }))
}

fn readiness(problems: &[Option<String>]) -> String {
    let missing = problems.iter().flatten().cloned().collect::<Vec<_>>();
    if missing.is_empty() {
        "yes".into()
    } else {
        format!("no: {} (run csr-engine setup)", missing.join(", "))
    }
}

pub(crate) fn status(data_dir: &Path, daemon_up: bool) -> String {
    let settings = match part_settings(data_dir) {
        Ok(settings) => settings,
        Err(error) => return format!(
            "no: the message settings or index could not be read ({error}) (run csr-engine vindex parts)"
        ),
    };
    if let Some(setting) = &settings {
        match index_problem(&super::store::folder(data_dir), setting, daemon_up) {
            Ok(Some(problem)) => return problem,
            Ok(None) => {}
            Err(error) => return format!("no: the message index could not be checked ({error}) (run csr-engine vindex parts)"),
        }
    }
    let mut problems = vec![minilm(&minilm_cache())
        .err()
        .map(|_| "MiniLM cache missing or unreadable".into())];
    if let Some(setting) = settings {
        match models::offline_missing(&setting, true) {
            Ok(files) => problems.extend(files.into_iter().map(Some)),
            Err(error) => problems.push(Some(error.to_string())),
        }
    }
    if crate::index_gen::gemma::dimensions().is_some() {
        problems.extend(
            crate::index_gen::gemma_model::offline_missing()
                .into_iter()
                .map(Some),
        );
    }
    readiness(&problems)
}

pub(crate) fn check_search_models(settings: &PartSettings) -> Result<()> {
    let missing = models::offline_missing(settings, false)?;
    anyhow::ensure!(
        missing.is_empty(),
        "Message models missing or damaged: {}. Run csr-engine setup.",
        missing.join(", ")
    );
    Ok(())
}

/// Fetch models during setup, without turning a failed download into a failed
/// setup. The caller also warms MiniLM, which is needed for the chunk importer.
pub(crate) async fn fetch(data_dir: &Path) -> Result<()> {
    let mut errors = Vec::new();
    match part_settings(data_dir) {
        Ok(Some(setting)) => {
            if let Err(error) = models::fetch_offline(&setting) {
                errors.push(format!("Message model download: {error:#}"));
            }
        }
        Ok(None) => {}
        Err(error) => errors.push(error.to_string()),
    }
    if crate::index_gen::gemma::dimensions().is_some()
        && !crate::index_gen::gemma_model::offline_missing().is_empty()
    {
        if let Err(error) = crate::index_gen::gemma_model::ensure_model()
            .await
            .context("Gemma model download")
        {
            errors.push(format!("{error:#}"));
        }
    }
    anyhow::ensure!(errors.is_empty(), "{}", errors.join("; "));
    Ok(())
}

#[cfg(test)]
#[path = "offline_tests.rs"]
mod tests;
