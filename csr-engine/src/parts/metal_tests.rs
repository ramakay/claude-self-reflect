//! The GPU's answers against the CPU's. These need a Mac with a GPU and the
//! model files in the cache, so they run by hand:
//! `cargo test --release --lib parts::metal -- --ignored`.

use super::super::models::{
    bulk_embedder, fetch_missing, load_times, loaded, Embedder, OnnxEmbedder, OnnxReranker,
    Reranker,
};
use super::super::PartSettings;

const QUESTION: &str = "why did the walnut door stick last summer";

/// The default models, with the embedder an English store chooses.
fn english() -> PartSettings {
    PartSettings {
        embedder: super::super::language::ENGLISH.to_owned(),
        ..PartSettings::default()
    }
}

/// Texts from a few tokens to over the limit of 512.
fn texts() -> Vec<String> {
    let near = "The walnut door stuck in July because the latch side swelled in humid air. ";
    let far = "The release script waits for the tarball before it answers the issue. ";
    let mut out: Vec<String> = [1, 2, 5, 9, 14, 22, 40]
        .iter()
        .flat_map(|n| [near.repeat(*n), far.repeat(*n)])
        .collect();
    out.push("部署失败以后，我们决定先回滚到上一个版本。".repeat(6));
    out.push("x".to_owned());
    out
}

/// The pieces go over in any order and on several threads: every number must
/// still land in its place, rounded as one at a time is.
#[test]
fn the_pieces_of_a_file_put_each_number_in_its_place() {
    use super::{half_bytes, tensors, turned, WINDOW};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("weights");
    let long: Vec<f32> = (0..WINDOW * 2 + 5).map(|n| n as f32 * 0.37 - 9.0).collect();
    let flat: Vec<f32> = (0..12).map(|n| n as f32 / 7.0).collect();
    let head = serde_json::json!({
        "__metadata__": {"format": "pt"},
        "positions": {"dtype": "I64", "shape": [1], "data_offsets": [0, 8]},
        "long": {"dtype": "F32", "shape": [long.len()], "data_offsets": [8, 8 + 4 * long.len()]},
        "flat": {"dtype": "F32", "shape": [3, 4],
                 "data_offsets": [8 + 4 * long.len(), 8 + 4 * (long.len() + 12)]},
    })
    .to_string();
    let mut bytes = (head.len() as u64).to_le_bytes().to_vec();
    bytes.extend(head.as_bytes());
    bytes.extend([0; 8]);
    bytes.extend(long.iter().chain(&flat).flat_map(|x| x.to_le_bytes()));
    std::fs::write(&path, &bytes).unwrap();

    let (file, stored) = tensors(&path).unwrap();
    let names: Vec<_> = stored.iter().map(|tensor| tensor.name.as_str()).collect();
    assert_eq!(names, ["long", "flat"]);
    let put = |at: usize, turn: bool| {
        let mut to = vec![half::f16::ZERO; stored[at].len()];
        let pieces = stored[at].pieces(&mut to, turn);
        let count = pieces.len();
        for piece in pieces.into_iter().rev() {
            piece.fill(&file).unwrap();
        }
        let bytes: Vec<u8> = to.iter().flat_map(|x| x.to_le_bytes()).collect();
        (count, bytes)
    };
    assert_eq!(put(0, false), (3, half_bytes(&long)));
    assert_eq!(put(1, false), (1, half_bytes(&flat)));
    assert_eq!(put(1, true), (1, half_bytes(&turned(&flat, 3, 4))));

    std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    assert!(tensors(&path).is_err(), "a file cut short is refused");
}

#[test]
#[ignore = "needs a GPU and downloads the model"]
fn the_gpu_reranker_scores_as_the_cpu_does() {
    super::usable().expect("a GPU");
    let settings = english();
    fetch_missing(&settings).unwrap();
    let held = loaded(&settings).unwrap();
    assert!(held.ranker.ends_with("on the GPU"), "{}", held.ranker);
    let gpu = held.reranker.unwrap();
    let cpu = OnnxReranker::load("gte-reranker-modernbert-base", 1, 8, 512).unwrap();
    let texts = texts();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let (a, b) = (
        gpu.score(QUESTION, &texts).unwrap(),
        cpu.score(QUESTION, &texts).unwrap(),
    );
    for (at, (a, b)) in a.iter().zip(&b).enumerate() {
        assert!(
            (a - b).abs() < 0.03,
            "text {at}: {a} on the GPU, {b} on the CPU"
        );
    }
}

#[test]
#[ignore = "a measurement of the first question after a pause, run by hand"]
fn where_a_first_question_spends_its_time() {
    super::usable().expect("a GPU");
    let settings = english();
    fetch_missing(&settings).unwrap();
    let texts = texts();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    for _ in 0..5 {
        println!("LOAD {}", load_times(&settings, &texts).unwrap());
    }
}

#[test]
#[ignore = "needs a GPU and downloads the models"]
fn the_gpu_embedders_agree_with_the_cpu() {
    super::usable().expect("a GPU");
    for key in [
        "bge-small-en-v1.5",
        "multilingual-e5-small",
        "all-MiniLM-L6-v2",
    ] {
        let settings = PartSettings {
            embedder: key.to_owned(),
            reranker: String::new(),
            ..PartSettings::default()
        };
        fetch_missing(&settings).unwrap();
        let (gpu, runs_on) = bulk_embedder(&settings, 4).unwrap();
        assert!(runs_on.ends_with("on the GPU"), "{runs_on}");
        let cpu = OnnxEmbedder::load(key, 1, 8).unwrap();
        let texts = texts();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let (a, b) = (gpu.passages(&texts).unwrap(), cpu.passages(&texts).unwrap());
        for (at, (a, b)) in a.iter().zip(&b).enumerate() {
            let same: f32 = a.iter().zip(b).map(|(a, b)| a * b).sum();
            assert!(same > 0.999, "{key}, text {at}: cosine {same}");
        }
    }
}
