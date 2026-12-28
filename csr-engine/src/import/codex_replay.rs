//! Restrict replay filtering to explicit Codex envelopes. Never infer a fork
//! from a long prompt, a shared project, or the sidechain flag alone.
use super::{Path, Result, RolloutMetadata, RolloutStreamOutcome, Storage};
use serde_json::Value;

#[derive(Default)]
pub(super) enum Replay {
    #[default]
    Ordinary,
    // Mirrors and pane source are archival views, not search results.
    Preserve,
    Guardian(Option<blake3::Hash>),
    Fork {
        parent: String,
        start: u64,
        next: u64,
    },
    Child(String),
}

impl Replay {
    fn header(p: &Value) -> Option<Self> {
        let id = p["id"].as_str()?;
        let parent = p["parent_thread_id"].as_str()?;
        if parent.is_empty() || id.is_empty() || parent == id {
            return None;
        }
        let sub = &p["source"]["subagent"];
        if p["thread_source"] == "guardian_review" && sub["other"] == "guardian" {
            return Some(Self::Guardian(None));
        }
        let start = p["subagent_history_start_ordinal"].as_u64()?;
        (start > 1
            && p["forked_from_id"] == parent
            && sub["thread_spawn"]["parent_thread_id"] == parent)
            .then(|| Self::Fork {
                parent: parent.to_owned(),
                start,
                next: 1,
            })
    }

    pub(super) fn after_parent(&self) -> bool {
        matches!(self, Self::Child(_))
    }

    pub(super) fn parent(&self) -> Option<String> {
        match self {
            Self::Child(id) => Some(format!("codex:{id}")),
            _ => None,
        }
    }

    pub(super) fn inherited(&mut self, row: &mut Value, offset: u64) -> bool {
        if matches!(self, Self::Preserve) {
            return false;
        }
        if offset == 0 && row["type"] == "session_meta" && row["ordinal"] == 0 {
            *self = Self::header(&row["payload"]).unwrap_or_default();
            return false;
        }
        match self {
            Self::Fork {
                parent,
                start,
                next,
            } => {
                // The first replayed record must really be the parent's header.
                // At a gap, retain this record and everything after it.
                if *next == 1
                    && (row["type"] != "session_meta"
                        || row["payload"]["id"].as_str() != Some(parent.as_str()))
                {
                    *self = Self::Ordinary;
                } else if *next < *start && row["ordinal"].as_u64() == Some(*next) {
                    *next += 1;
                    return true;
                } else if *next == *start && row["ordinal"].as_u64() == Some(*start) {
                    *self = Self::Child(std::mem::take(parent));
                } else {
                    *self = Self::Ordinary;
                }
            }
            Self::Guardian(previous) if row["type"] == "response_item" => {
                if let Some(p) = row.get_mut("payload") {
                    compact(p, previous);
                }
            }
            _ => {}
        }
        false
    }
}

// Only the importer can establish coverage. Raw readers and archival views
// retain the prefix. Compare chunks in order in one SQLite snapshot, including
// the author, since two different roles can have exactly the same text.
pub(super) fn scan(storage: &Storage, path: &Path) -> Result<Option<RolloutMetadata>> {
    let mut expected = Vec::new();
    let mut chunker = super::AgentChunker::default();
    let mut signature = blake3::Hasher::new();
    let mut summary = None;
    let Some((mut meta, _)) = super::visit_rollout_messages(path, |message| {
        if message.get("_csr_inherited").is_some() {
            serde_json::to_writer(&mut signature, &message)?;
            for (c, _) in chunker.chunks("probe", "", "", std::slice::from_ref(&message))? {
                expected.push((blake3::hash(c.content.as_bytes()), c.author));
            }
        } else if summary.is_none()
            && message.get("_csr_fork_context").is_some()
            && message["type"] == "user"
        {
            summary = super::rollout_preview(&message);
        }
        Ok(())
    })?
    else {
        return Ok(None);
    };
    let Some(parent) = meta.parent.as_ref().filter(|_| !expected.is_empty()) else {
        return Ok(Some(meta));
    };
    let covered = storage.with_connection(|db| {
        let mut query = db.prepare_cached(
            "SELECT c.seq, c.content, p.author FROM chunks c
             JOIN chunk_provenance p ON p.chunk_id=c.id
             JOIN chunk_embeddings e ON e.chunk_id=c.id
             WHERE c.conversation_id=?1 AND c.source='codex_rollout' AND c.project_name=?2
             AND c.seq>=0 AND c.seq<?3 AND p.source_conv_id=?1 AND p.supersedes IS NULL
             AND length(e.embedding)=?4 AND EXISTS
               (SELECT 1 FROM import_state WHERE conversation_id=?1 AND chunks_imported>=?3)
             ORDER BY c.seq",
        )?;
        let mut rows = query.query(rusqlite::params![
            parent,
            meta.project_name,
            i64::try_from(expected.len())?,
            (crate::embeddings::EmbeddingEngine::dimension() * size_of::<f32>()) as i64
        ])?;
        for (i, (hash, author)) in expected.iter().enumerate() {
            let Some(row) = rows.next()? else {
                return Ok(false);
            };
            if row.get::<_, i64>(0)? != i as i64
                || row.get_ref(2)?.as_str()? != author.as_str()
                || blake3::hash(row.get_ref(1)?.as_str()?.as_bytes()) != *hash
            {
                return Ok(false);
            }
        }
        Ok(rows.next()?.is_none())
    })?;
    if covered {
        meta.verified = Some(signature.finalize());
        meta.summary = summary;
    }
    Ok(Some(meta))
}

// An append is fine. If the file changed under us, abort before emitting any
// child batch or pruning the previous import. The next pass scans afresh.
pub(super) fn stream(
    path: &Path,
    meta: &RolloutMetadata,
    mut visit: impl FnMut(Value) -> Result<()>,
) -> Result<Option<(RolloutMetadata, RolloutStreamOutcome)>> {
    let Some(digest) = meta.verified else {
        return super::visit_rollout_messages(path, visit);
    };
    let mut signature = blake3::Hasher::new();
    let mut passed = false;
    let result = super::visit_rollout_messages(path, |message| {
        if message.get("_csr_inherited").is_some() {
            anyhow::ensure!(!passed, "fork changed while importing");
            serde_json::to_writer(&mut signature, &message)?;
            return Ok(());
        }
        if !passed {
            anyhow::ensure!(
                message.get("_csr_fork_context").is_some() && signature.finalize() == digest,
                "fork changed while importing"
            );
            passed = true;
        }
        visit(message)
    })?;
    if let Some((end, _)) = &result {
        anyhow::ensure!(
            end.parent == meta.parent
                && end.conversation_id == meta.conversation_id
                && signature.finalize() == digest,
            "fork changed while importing"
        );
    }
    Ok(result)
}

/// The ordinal does not identify the review prompt. Keep the first copy
/// of the retained instructions and every change. Never cut the transcript,
/// approval request or answer. State is one digest per active reader.
fn compact(p: &mut Value, previous: &mut Option<blake3::Hash>) {
    if p["type"] != "message" || p["role"] != "user" {
        return;
    }
    let Some(items) = p.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    let Some((end, digest)) = instructions(items) else {
        return;
    };
    if previous.replace(digest) == Some(digest) {
        items.drain(1..=end);
    }
}

fn instructions(items: &[Value]) -> Option<(usize, blake3::Hash)> {
    if !items.first()?["text"]
        .as_str()?
        .starts_with("The following is the Codex agent history ")
        || !items.get(1)?["text"]
            .as_str()?
            .starts_with(">>> RETAINED USER INSTRUCTIONS START\n")
    {
        return None;
    }
    let mut hash = blake3::Hasher::new();
    for (i, item) in items.iter().enumerate().skip(1) {
        let text = item["text"].as_str()?;
        if item["type"] != "input_text" || text.contains("<private") || text.contains("</private") {
            return None;
        }
        if i > 1
            && text.trim_start().starts_with(">>> ")
            && text.trim() != ">>> RETAINED USER INSTRUCTIONS END"
        {
            return None;
        }
        hash.update(&(text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
        if text.trim() == ">>> RETAINED USER INSTRUCTIONS END" {
            let mut tail = items[i + 1..]
                .iter()
                .filter_map(|v| v["text"].as_str())
                .map(str::trim);
            if tail.any(|s| s == ">>> APPROVAL REQUEST START")
                && tail.any(|s| s == ">>> APPROVAL REQUEST END")
            {
                return Some((i, hash.finalize()));
            }
            return None;
        }
    }
    None
}
