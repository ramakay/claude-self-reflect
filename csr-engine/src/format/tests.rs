use super::*;

// ---- per-model bands: a stopgap that keeps the label mix, not a fix ----

const TUNED_RUN2_SHA: &str = "73b9d13ac00020e657dc43319a9717fbf0fc10d7243ad5710d48837c6137abab";

#[test]
fn ce_bands_apply_only_to_the_listed_onnx() {
    let tuned = CeBands {
        gap_high: 9.0,
        ..CeBands::SHIPPED
    };
    let table = [("abc123", tuned)];
    // Not listed, in any case: shipped.
    assert_eq!(CeBands::lookup("def456", &table), CeBands::SHIPPED);
    assert_eq!(CeBands::lookup("", &table), CeBands::SHIPPED);
    assert_eq!(CeBands::lookup("ABC123", &table), tuned);

    // A model directory is keyed on the hash of its ONNX file.
    let dir = tempfile::tempdir().unwrap();
    // No ONNX file at all.
    assert_eq!(
        CeBands::for_model_dir_in(dir.path(), &table),
        CeBands::SHIPPED
    );
    // A missing directory.
    assert_eq!(
        CeBands::for_model_dir_in(&dir.path().join("nope"), &table),
        CeBands::SHIPPED
    );
    // An ONNX file whose hash is not listed.
    std::fs::write(dir.path().join(CE_ONNX_FILE), b"some other reranker").unwrap();
    assert_eq!(
        CeBands::for_model_dir_in(dir.path(), &table),
        CeBands::SHIPPED
    );
    // The listed hash: sha256("tuned bytes").
    std::fs::write(dir.path().join(CE_ONNX_FILE), b"tuned bytes").unwrap();
    let sha = file_sha256(&dir.path().join(CE_ONNX_FILE)).unwrap();
    assert_eq!(sha.len(), 64);
    let listed = [(sha.as_str(), tuned)];
    assert_eq!(CeBands::for_model_dir_in(dir.path(), &listed), tuned);
    // The same bytes under a table that lists some other hash.
    assert_eq!(
        CeBands::for_model_dir_in(dir.path(), &table),
        CeBands::SHIPPED
    );
    // A directory the shipped reranker would be read from is never listed.
    assert!(
        CE_TUNED_BANDS
            .iter()
            .all(|(sha, _)| *sha
                != "92cdd69ba25685f50b13663f83724d6e8cc77344bb7c0441a26a428564b1c2f6")
    );
    // With the default table, an unlisted ONNX stays on SHIPPED.
    assert_eq!(CeBands::for_model_dir(dir.path()), CeBands::SHIPPED);
}

#[test]
fn ce_embedded_model_reads_the_tuned_bands_and_a_dir_reads_its_own_hash() {
    use crate::search::cross_encoder::ModelSource;
    let tuned = CeBands::lookup(TUNED_RUN2_SHA, CE_TUNED_BANDS);
    assert_ne!(tuned, CeBands::SHIPPED);
    assert_eq!(CeBands::for_source(&ModelSource::Embedded), tuned);
    // An override directory is judged by the bytes in it, not by its path.
    let dir = tempfile::tempdir().unwrap();
    let source = ModelSource::Dir(dir.path().to_path_buf());
    assert_eq!(CeBands::for_source(&source), CeBands::SHIPPED);
    std::fs::write(
        dir.path().join(CE_ONNX_FILE),
        crate::search::cross_encoder::embedded_onnx(),
    )
    .unwrap();
    assert_eq!(CeBands::for_source(&source), tuned);
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}
