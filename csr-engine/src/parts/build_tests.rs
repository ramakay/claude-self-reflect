use super::super::models::stand_ins::WordVectors;
use super::*;
use crate::import::ConversationChunk;
use crate::provenance::{ChunkProvenance, Speaker};

/// A main database with transcripts beside it, in a folder of its own.
pub(crate) struct Rig {
    pub dir: tempfile::TempDir,
    pub storage: Storage,
}

impl Rig {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(&dir.path().join("csr-engine.db")).unwrap();
        Self { dir, storage }
    }

    /// One stored chunk of a conversation, as an import leaves it.
    pub fn chunk(&self, conv: &str, project: &str, at: &str, seq: usize, who: Speaker, text: &str) {
        let id = format!("{conv}-{seq}");
        let chunk = ConversationChunk {
            id: id.clone(),
            conversation_id: conv.into(),
            project_name: project.into(),
            timestamp: at.into(),
            content: text.into(),
            message_count: 1,
            summary: None,
            author: who,
            seq,
            is_sidechain: false,
        };
        self.storage
            .insert_chunk_with_source(&chunk, &[0.1; 384], "conversation")
            .unwrap();
        self.storage
            .insert_chunk_provenance(
                &id,
                &ChunkProvenance {
                    author: who,
                    source_conv_id: conv.into(),
                    supersedes: None,
                },
            )
            .unwrap();
    }

    /// A transcript of alternating user and assistant texts, imported.
    pub fn transcript(&self, conv: &str, project: &str, texts: &[&str]) -> PathBuf {
        let path = self.dir.path().join(format!("{conv}.jsonl"));
        let lines: String = texts
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let role = if i % 2 == 0 { "user" } else { "assistant" };
                let row = serde_json::json!({
                    "type": role, "timestamp": format!("2026-10-01T08:{:02}:00Z", i % 60),
                    "message": {"role": role, "content": [{"type": "text", "text": text}]},
                });
                format!("{row}\n")
            })
            .collect();
        std::fs::write(&path, lines).unwrap();
        self.chunk(
            conv,
            project,
            "2026-10-01T08:00:00Z",
            0,
            Speaker::User,
            texts[0],
        );
        self.storage
            .upsert_import_state_explicit(&path.to_string_lossy(), conv, 1, "m")
            .unwrap();
        path
    }

    pub fn pass(&self, settings: &PartSettings) -> Report {
        self.pass_until(settings, &AtomicBool::new(false))
    }

    fn pass_until(&self, settings: &PartSettings, stop: &AtomicBool) -> Report {
        let pace = Pace {
            rest: 0.0,
            stop,
            say: &|_| {},
        };
        let words = |_: &PartSettings| Ok(Box::new(WordVectors) as Box<dyn Embedder>);
        run(&self.storage, self.dir.path(), settings, &words, &pace)
            .unwrap()
            .expect("no other builder")
    }

    pub fn store(&self) -> PartStore {
        PartStore::open_read(&folder(self.dir.path()))
            .unwrap()
            .expect("an index")
    }
}
