//! End-to-end: the whole answer order (JSONL, mirror, chunks, registry, plain
//! not-found) through both surfaces, on a temp database and temp directories.

use super::chunks::test_support::temp_storage;
use super::{run_with_sources, TranscriptRequest, ViewKind};
use crate::storage::Storage;
use std::path::PathBuf;

const CONV: &str = "edf72267-357f-438c-a230-8bd1a210eb4c";

struct Rig {
    _dir: tempfile::TempDir,
    projects: PathBuf,
    data_dir: PathBuf,
    storage: Storage,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let storage = temp_storage(&data_dir);
        Rig {
            _dir: dir,
            projects,
            data_dir,
            storage,
        }
    }

    fn ask(&self, session: &str, view: ViewKind, grep: Option<&str>, json: bool) -> String {
        run_with_sources(
            &self.projects,
            Some(&self.data_dir),
            Some(&self.storage),
            &TranscriptRequest {
                session: session.to_string(),
                view,
                grep: grep.map(str::to_string),
                json,
                ..Default::default()
            },
        )
    }
}

#[test]
fn a_kept_frame_is_scrubbed_again_on_read() {
    let rig = Rig::new();
    let key = format!("phx_{}", "K9m2N4p6".repeat(5));
    let dir = crate::mirror::transcripts_dir(&rig.data_dir).join("-tmp-anukriti");
    std::fs::create_dir_all(&dir).unwrap();
    let body = serde_json::json!({"type":"user", "timestamp":"2026-08-10T10:00:00Z", "message":{"role":"user","content":format!("warehouse {key} dispatch")}});
    let path = dir.join(format!("{CONV}.jsonl.zst"));
    let frame = zstd::stream::encode_all(format!("{body}\n").as_bytes(), 3).unwrap();
    std::fs::write(&path, &frame).unwrap();
    for json in [false, true] {
        for view in [ViewKind::Slice, ViewKind::Prompts] {
            let output = rig.ask(CONV, view, None, json);
            assert!(!output.contains(&key));
            assert!(output.contains("[secret redacted: posthog_key]"));
            if json {
                serde_json::from_str::<serde_json::Value>(&output).unwrap();
            }
        }
    }
    assert_eq!(std::fs::read(path).unwrap(), frame);
}
