//! The GPU's answers against the CPU's. These need a Mac with a GPU and the
//! model files in the cache, so they run by hand:
//! `cargo test --release --lib parts::metal -- --ignored`.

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
