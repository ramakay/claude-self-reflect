use super::super::models::stand_ins::WordVectors;
use super::super::store::Side;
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

    /// Whether the index answers a question asked with `settings`: the store's
    /// model is taken first, as the search does.
    pub fn serves(&self, settings: &PartSettings) -> bool {
        let settings = settings.clone().asked_of(&folder(self.dir.path())).unwrap();
        self.store().serves(&settings).unwrap()
    }
}

fn texts(store: &PartStore) -> Vec<String> {
    let mut out: Vec<String> = store
        .next_waiting(0, 10_000)
        .unwrap()
        .iter()
        .map(|piece| piece.text().to_owned())
        .collect();
    out.sort();
    out
}

#[test]
fn a_first_pass_fills_the_index_and_a_second_finds_nothing_to_do() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    rig.transcript(
        "a",
        "doors",
        &["the walnut door sticks", "plane the latch side"],
    );
    rig.chunk(
        "gone",
        "doors",
        "2026-09-01T00:00:00Z",
        0,
        Speaker::User,
        "a transcript that was deleted",
    );
    let first = rig.pass(&settings);
    assert!(first.complete);
    assert_eq!((first.conversations, first.read), (2, 2));
    let store = rig.store();
    assert!(rig.serves(&settings));
    assert_eq!(
        texts(&store),
        [
            "a transcript that was deleted",
            "plane the latch side",
            "the walnut door sticks"
        ]
    );
    assert_eq!(store.waiting().unwrap(), 0);
    let conv = store
        .conversations()
        .unwrap()
        .into_iter()
        .find(|c| c.1 == "a")
        .unwrap();
    assert_eq!(conv.2, "doors");
    let answer = store
        .turn_near(conv.0, Turn::Answer, Side::After, 0)
        .unwrap();
    assert_eq!(answer, Some(1));

    let second = rig.pass(&settings);
    assert_eq!((second.read, second.embedded, second.removed), (0, 0, 0));
    assert!(second.complete);
}

/// A chunk stored raw, before the redactor knew the shape of its key, does not
/// bring the key into this index.
#[test]
fn a_key_in_an_old_chunk_is_not_copied_into_the_index() {
    let rig = Rig::new();
    let key = format!("phx_{}", "D".repeat(43));
    rig.chunk(
        "gone",
        "reels",
        "2026-05-26T00:00:00Z",
        0,
        Speaker::User,
        &format!("the dashboard reads the key {key} for reel events"),
    );
    assert!(rig.pass(&PartSettings::default()).complete);
    assert_eq!(
        texts(&rig.store()),
        ["the dashboard reads the key [secret redacted: posthog_key] for reel events"]
    );
}

#[test]
fn a_transcript_that_grew_keeps_its_pieces_and_adds_the_new_ones() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    rig.transcript(
        "a",
        "doors",
        &["the walnut door sticks", "plane the latch side"],
    );
    rig.pass(&settings);
    let before = rig.store().next_waiting(0, 100).unwrap();
    rig.transcript(
        "a",
        "doors",
        &[
            "the walnut door sticks",
            "plane the latch side",
            "how much of it?",
        ],
    );
    let grown = rig.pass(&settings);
    assert_eq!((grown.written.kept, grown.written.added), (2, 1));
    assert_eq!(grown.embedded, 1);
    let after = rig.store().next_waiting(0, 100).unwrap();
    assert_eq!(after.len(), 3);
    assert_eq!(before[0].id, after[0].id);
}

#[test]
fn a_changed_message_is_replaced_and_its_old_piece_is_not_found() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    rig.transcript(
        "a",
        "doors",
        &["the walnut door sticks", "plane the latch side"],
    );
    rig.pass(&settings);
    rig.transcript(
        "a",
        "doors",
        &["the walnut door sticks", "sand the hinge side"],
    );
    let changed = rig.pass(&settings);
    assert_eq!((changed.written.removed, changed.written.added), (1, 1));
    let store = rig.store();
    assert!(!texts(&store).iter().any(|text| text.contains("latch")));
    let mut found = 0;
    store.matches("\"latch\"", |_, _| found += 1).unwrap();
    assert_eq!(found, 0);
    let heads = store.vectors.heads().unwrap();
    let live = (0..20).filter(|id| heads.get(*id).is_some()).count();
    assert_eq!(live, 2);
}

/// The stand-in embedder that asks the pass to stop as soon as it has worked.
struct StopsAfterOne(std::sync::Arc<AtomicBool>);

impl Embedder for StopsAfterOne {
    fn passages(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.0.store(true, Ordering::Relaxed);
        WordVectors.passages(texts)
    }

    fn questions(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        WordVectors.questions(texts)
    }
}

#[test]
fn the_index_answers_from_its_words_before_its_vectors_are_in() {
    let rig = Rig::new();
    let texts: Vec<String> = (0..700)
        .map(|i| format!("note {i} about the walnut door"))
        .collect();
    let said: Vec<&str> = texts.iter().map(String::as_str).collect();
    rig.transcript("a", "doors", &said);
    let settings = PartSettings::default();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let pace = Pace {
        rest: 0.0,
        stop: &stop,
        say: &|_| {},
    };
    let pass = |embedder: &dyn Fn(&PartSettings) -> Result<Box<dyn Embedder>>| {
        run(&rig.storage, rig.dir.path(), &settings, embedder, &pace)
            .unwrap()
            .expect("no other builder")
    };
    // Stopped before the first vector.
    let report = pass(&|_| {
        stop.store(true, Ordering::Relaxed);
        Ok(Box::new(WordVectors))
    });
    assert_eq!((report.complete, report.embedded), (false, 0));
    assert!(rig.serves(&settings));
    assert_eq!(rig.store().vectors_share().unwrap(), Some(0));
    assert!(!rig.store().vectors_complete().unwrap());
    // Stopped after the first batch of them.
    stop.store(false, Ordering::Relaxed);
    let report = pass(&|_| Ok(Box::new(StopsAfterOne(stop.clone()))));
    assert!(!report.complete && report.embedded > 0);
    let share = rig.store().vectors_share().unwrap().unwrap();
    assert!((1..100).contains(&share), "{share}");
    assert!(rig.serves(&settings));
    stop.store(false, Ordering::Relaxed);
    assert!(pass(&|_| Ok(Box::new(WordVectors))).complete);
    assert_eq!(rig.store().vectors_share().unwrap(), None);
}

#[test]
fn a_deleted_conversation_leaves_and_a_renamed_project_follows() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    rig.transcript("a", "doors", &["the walnut door sticks", "plane it"]);
    rig.transcript("b", "windows", &["the sash is loose", "tighten it"]);
    rig.pass(&settings);
    rig.storage.delete_chunks_for_conversation("a").unwrap();
    rig.storage
        .with_connection(|db| {
            db.execute("UPDATE chunks SET project_name='frames'", [])?;
            Ok(())
        })
        .unwrap();
    let pass = rig.pass(&settings);
    assert_eq!((pass.removed, pass.read), (1, 0));
    let held = rig.store().conversations().unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!((held[0].1.as_str(), held[0].2.as_str()), ("b", "frames"));
    assert!(!texts(&rig.store())
        .iter()
        .any(|text| text.contains("walnut")));
}

#[test]
fn a_stopped_pass_says_so_and_the_next_one_goes_on() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    rig.transcript("a", "doors", &["the walnut door sticks", "plane it"]);
    let stopped = rig.pass_until(&settings, &AtomicBool::new(true));
    assert!(!stopped.complete);
    assert!(!rig.serves(&settings));
    let next = rig.pass(&settings);
    assert!(next.complete && rig.serves(&settings));
    // Stopped before it could choose, the store chose on the next pass.
    assert_eq!(
        rig.store().meta("stamp").unwrap().as_deref(),
        Some("format 1, piece 1200, overlap 150, vectors bge-small-en-v1.5")
    );
}

#[test]
fn an_index_built_with_a_named_model_is_taken_as_it_is() {
    let rig = Rig::new();
    let named = PartSettings {
        embedder: "multilingual-e5-small".into(),
        ..PartSettings::default()
    };
    rig.transcript("a", "doors", &["the walnut door sticks", "plane it"]);
    rig.pass(&named);
    let stamp = rig.store().meta("stamp").unwrap();
    assert_eq!(
        stamp.as_deref(),
        Some("format 1, piece 1200, overlap 150, vectors multilingual-e5-small")
    );
    let pass = rig.pass(&PartSettings::default());
    assert!(pass.complete);
    let done = (pass.read, pass.written.added, pass.written.removed);
    assert_eq!((done, pass.embedded), ((0, 0, 0), 0));
    assert_eq!(rig.store().meta("stamp").unwrap(), stamp);
    // A question takes the stored model, whatever the settings name.
    let other = PartSettings {
        embedder: "bge-small-en-v1.5".into(),
        ..PartSettings::default()
    };
    for settings in [PartSettings::default(), other] {
        let asked = settings.asked_of(&folder(rig.dir.path())).unwrap();
        assert_eq!(asked.embedder, "multilingual-e5-small");
        assert!(rig.store().serves(&asked).unwrap());
    }
}

#[test]
fn a_new_store_gets_the_model_its_prompts_ask_for_and_keeps_it() {
    let rig = Rig::new();
    let prompts: Vec<String> = (0..30)
        .map(|i| {
            format!("Por que a porta de nogueira emperra no verão e o que devemos fazer com a janela número {i}?")
        })
        .collect();
    let said: Vec<&str> = prompts
        .iter()
        .flat_map(|prompt| [prompt.as_str(), "Vamos aplainar o lado do trinco."])
        .collect();
    rig.transcript("a", "doors", &said);
    assert!(rig.pass(&PartSettings::default()).complete);
    assert_eq!(
        rig.store().meta("stamp").unwrap().as_deref(),
        Some("format 1, piece 1200, overlap 150, vectors multilingual-e5-small")
    );
    let held = rig.store().meta("language").unwrap().unwrap();
    let choice: super::super::language::Choice = serde_json::from_str(&held).unwrap();
    assert_eq!((choice.prompts, choice.not_english), (30, 30));
    assert!(rig.serves(&PartSettings::default()));
}

#[test]
fn other_settings_build_the_index_again() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    let long = "a sentence about the walnut door. ".repeat(60);
    rig.transcript("a", "doors", &[&long, "plane it"]);
    rig.pass(&settings);
    let before = rig.store().next_waiting(0, 100).unwrap().len();
    let small = PartSettings {
        piece_chars: 300,
        overlap_chars: 30,
        ..settings.clone()
    };
    assert!(!rig.store().serves(&small).unwrap());
    let pass = rig.pass(&small);
    assert_eq!(pass.read, 1);
    assert!(rig.store().next_waiting(0, 100).unwrap().len() > before);
    assert!(!rig.store().serves(&settings).unwrap());
}

#[test]
fn a_text_seen_before_is_copied_not_computed() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    rig.transcript("a", "doors", &["the walnut door sticks", "plane it"]);
    rig.pass(&settings);
    rig.transcript("b", "doors", &["the walnut door sticks", "or sand it"]);
    let pass = rig.pass(&settings);
    assert_eq!((pass.copied, pass.embedded), (1, 1));
}

#[test]
fn a_stored_note_is_a_part_and_a_summary_the_engine_made_is_not() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    let note = |id: &str, text: &str, tags: &[&str]| {
        let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
        rig.storage
            .insert_reflection(id, text, &tags, &[0.1; 384])
            .unwrap();
    };
    note(
        "kept",
        "oil the walnut hinge every spring",
        &["doors", "csr:memory"],
    );
    note("summed", "the session was about hinges", &["session_story"]);
    assert_eq!(rig.pass(&settings).read, 1);
    assert_eq!(texts(&rig.store()), ["oil the walnut hinge every spring"]);
    let held = rig.store().conversations().unwrap();
    assert_eq!((held[0].1.as_str(), held[0].2.as_str()), ("kept", "doors"));
    assert_eq!(rig.pass(&settings).read, 0);
    // Rewritten, then deleted.
    note("kept", "oil the walnut hinge every autumn", &["csr:memory"]);
    assert_eq!(rig.pass(&settings).written.added, 1);
    assert_eq!(texts(&rig.store()), ["oil the walnut hinge every autumn"]);
    assert_eq!(rig.store().conversations().unwrap()[0].2, NOTES);
    rig.storage.delete_reflection("kept").unwrap();
    assert_eq!(rig.pass(&settings).removed, 1);
    assert!(texts(&rig.store()).is_empty());
}

#[test]
fn a_finished_builder_is_not_kept_by_a_copy_of_its_lock() {
    let dir = tempfile::tempdir().unwrap();
    let held = only_builder(dir.path()).unwrap().expect("free");
    // What a program that is still starting holds: the same open file.
    let copy = held.0.try_clone().unwrap();
    assert!(only_builder(dir.path()).unwrap().is_none(), "one at a time");
    drop(held);
    assert!(only_builder(dir.path()).unwrap().is_some(), "free again");
    drop(copy);
}

#[test]
fn one_transcript_that_cannot_be_read_does_not_stop_the_pass() {
    let rig = Rig::new();
    let settings = PartSettings::default();
    let path = rig.transcript("a", "doors", &["the walnut door sticks", "plane it"]);
    rig.transcript("b", "doors", &["the sash is loose", "tighten it"]);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let pass = rig.pass(&settings);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!((pass.read, pass.failed), (1, 1));
    assert!(texts(&rig.store()).iter().any(|text| text.contains("sash")));
    assert_eq!(rig.pass(&settings).read, 1, "it is tried again");
}
