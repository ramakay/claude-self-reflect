use super::{fixture, home, hook, normalized, Paths};
use std::fs;

#[allow(dead_code)]
#[path = "temp_home.rs"]
mod brief_temp_home;

/// The recent sentence belongs in the brief even though its containing chunk is
/// dominated by a different subject. Exercise the real embedder and CLI together.
fn seed_line_vectors(paths: &Paths) {
    use csr_engine::embeddings::EmbeddingEngine;
    let line = "What if the importer always kept a bounded reader?";
    let chunk = format!(
        "{} {line}",
        "The garden needs compost and watering. ".repeat(60)
    );
    let engine = EmbeddingEngine::new().unwrap();
    let vectors = engine.embed(&[line, &chunk]).unwrap();
    let prefix_score: f32 = vectors[0].iter().zip(&vectors[1]).map(|(a, b)| a * b).sum();
    assert!(prefix_score < 0.4, "prefix chunk scored {prefix_score}");
    let db = rusqlite::Connection::open(&paths.db).unwrap();
    for (id, vector) in ["chunk-now", "chunk-past"].into_iter().zip(vectors) {
        let bytes: Vec<u8> = vector.into_iter().flat_map(f32::to_ne_bytes).collect();
        db.execute(
            "UPDATE chunk_embeddings SET embedding=?1 WHERE chunk_id=?2",
            rusqlite::params![bytes, id],
        )
        .unwrap();
    }
    db.execute(
        "UPDATE chunks SET content=?1 WHERE id='chunk-past'",
        [&chunk],
    )
    .unwrap();
    brief_temp_home::copy_embedding_cache(&paths.home);
}

#[test]
fn brief_is_byte_equal_and_coach_and_story_news_are_parse_equal() {
    let (_home, paths) = home();
    seed_line_vectors(&paths);
    let out = hook(&paths, &["--brief", "--sid", "sess-now"], "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let actual = normalized(
        serde_json::Value::String(String::from_utf8(out.stdout).unwrap()),
        &paths,
    );
    assert_eq!(
        actual.as_str().unwrap(),
        include_str!("../fixtures/companion/brief.txt")
    );
    for (name, mode) in [("coach", "--coach"), ("story-news", "--story-news")] {
        let out = hook(&paths, &[mode, "--sid", "sess-now"], "");
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            normalized(serde_json::from_slice(&out.stdout).unwrap(), &paths),
            normalized(
                serde_json::from_slice(&fs::read(fixture().join(format!("{name}.json"))).unwrap())
                    .unwrap(),
                &paths
            ),
            "{name}"
        );
    }
}
