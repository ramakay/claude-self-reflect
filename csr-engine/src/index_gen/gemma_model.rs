//! The text tower is fetched only by the background writer. Readers
//! never initiate a download. Publish each verified file by rename.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) const GRAPH: &str = "onnx/model_quantized.onnx";
const REV: &str = "daa72c51243991dfcaf9f9137d2c573d8f7790c0";
const FILES: &[(&str, &str)] = &[
    (
        GRAPH,
        "d06edd601f851c633a2519304cbeb8dc6170d7ceb61b436625c17fb9b6e74953",
    ),
    (
        "onnx/model_quantized.onnx_data",
        "278a7ff1248c3618e4bd11a607fc54f7bdc7778854230f3956d3f86bd9db4f3b",
    ),
    (
        "tokenizer.json",
        "4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4",
    ),
    (
        "config_sentence_transformers.json",
        "031e56a498d33c349ab489a21885bcfe25b4fcba841149dc99e1e90d4a7c28f5",
    ),
];

pub(super) fn dir() -> PathBuf {
    crate::eval::embed_sample::default_model_root().join("embeddinggemma-2-onnx")
}

fn matches(path: &Path, expected: &str) -> Result<bool> {
    Ok(path.try_exists()? && crate::eval::embed_sample::sha256_file(path)? == expected)
}

pub(super) fn verify_model() -> Result<()> {
    for &(name, expected) in FILES {
        ensure!(
            matches(&dir().join(name), expected)?,
            "digest mismatch for {name}"
        );
    }
    Ok(())
}

pub(crate) fn offline_missing() -> Vec<String> {
    let root = dir();
    FILES
        .iter()
        .filter(|(name, expected)| {
            !crate::parts::offline::checked_file(&root.join(name), None, expected)
        })
        .map(|(name, _)| format!("Gemma {name}"))
        .collect()
}

pub(crate) async fn ensure_model() -> Result<()> {
    let root = dir();
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()?;
    for &(name, expected) in FILES {
        let target = root.join(name);
        let existing = target.clone();
        if tokio::task::spawn_blocking(move || matches(&existing, expected)).await?? {
            continue;
        }
        let parent = target.parent().context("model file parent")?;
        std::fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let url = format!(
            "https://huggingface.co/onnx-community/embeddinggemma-2-ONNX/resolve/{REV}/{name}"
        );
        let mut response = client.get(url).send().await?.error_for_status()?;
        let mut hash = Sha256::new();
        while let Some(chunk) = response.chunk().await? {
            tmp.write_all(&chunk)?;
            hash.update(&chunk);
        }
        ensure!(
            crate::eval::embed_sample::hex(&hash.finalize()) == expected,
            "digest mismatch for {name}"
        );
        tmp.as_file().sync_all()?;
        tmp.persist(target)?;
    }
    Ok(())
}
