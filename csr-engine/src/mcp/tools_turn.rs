//! A retrieved user request can name the subject while the answer in the
//! same turn only names the deliverable. Admit a single matching section
//! through the normal keyword filters. Never display the request in its place.
use crate::import::ConversationChunk;
use crate::search::status_intent::subject_stems;
use crate::storage::{queries, Storage};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

const SEEDS: usize = 32;
const FOLLOWING: i64 = 48;

#[derive(Debug, PartialEq)]
pub(super) struct TurnHit {
    id: String,
    seed_rank: usize,
}

impl TurnHit {
    // The semantic evidence belongs to the turn. Keep the original ordinal,
    // and only credit an answer that survived the keyword and provenance filters.
    pub(super) fn credit(self, semantic: &mut Vec<String>, keywords: &[String]) {
        if !keywords.contains(&self.id) {
            return;
        }
        if let Some(pos) = semantic.iter().position(|id| id == &self.id) {
            if pos <= self.seed_rank {
                return;
            }
            semantic.remove(pos);
        }
        semantic.insert(self.seed_rank.min(semantic.len()), self.id);
    }
}

fn shared(terms: &[String], text: &str) -> Vec<String> {
    subject_stems(text)
        .into_iter()
        .filter(|t| terms.contains(t))
        .collect()
}

fn section_score(terms: &[String], text: &str) -> usize {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let title = line.trim_start_matches('#');
            if !(1..=6).contains(&(line.len() - title.len()))
                || !title.starts_with(' ')
                || title.len() > 120
            {
                return None;
            }
            let words = subject_stems(title);
            let matches = words.iter().filter(|t| terms.contains(t)).count();
            (matches >= 2 && matches * 2 >= words.len()).then_some(matches)
        })
        .max()
        .unwrap_or_default()
}

fn follow(
    conn: &Connection,
    seed: &ConversationChunk,
    terms: &[String],
) -> Result<Option<ConversationChunk>> {
    let tx = conn.unchecked_transaction()?;
    let start: Option<i64> = tx.query_row(
        "SELECT c.seq FROM chunks c JOIN chunk_provenance p ON p.chunk_id=c.id
         WHERE c.id=?1 AND c.conversation_id=?2 AND c.project_name=?3 AND c.content=?4
           AND p.author='user' AND c.source='conversation' AND c.is_sidechain=0 AND c.seq IS NOT NULL",
        params![seed.id,seed.conversation_id,seed.project_name,seed.content], |r| r.get(0)
    ).optional()?;
    let Some(start) = start else { return Ok(None) };
    let mut stmt = tx.prepare(
        "SELECT c.seq,p.author,c.id,c.content FROM chunks c LEFT JOIN chunk_provenance p ON p.chunk_id=c.id
         WHERE c.conversation_id=?1 AND c.project_name=?2 AND c.seq>?3 AND c.seq<=?4
           AND c.source='conversation' AND c.is_sidechain=0 ORDER BY c.seq, c.id LIMIT ?5"
    )?;
    let mut rows = stmt.query(params![
        seed.conversation_id,
        seed.project_name,
        start,
        start.saturating_add(FOLLOWING),
        FOLLOWING
    ])?;
    let mut expected = start;
    let mut best = None;
    let mut strength = (0, 0);
    let exact = super::multiquery_recall::exact_terms();
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let author: Option<String> = row.get(1)?;
        if seq != expected.saturating_add(1)
            || !matches!(author.as_deref(), Some("tool_result" | "assistant"))
        {
            break;
        }
        expected = seq;
        let text: String = row.get(3)?;
        let score = section_score(terms, &text);
        let lower = text.to_lowercase();
        let matches = exact.iter().filter(|x| lower.contains(x.as_str())).count();
        if score > 0 && (matches, score) >= strength {
            best = Some(row.get::<_, String>(2)?);
            strength = (matches, score);
        }
    }
    let Some(id) = best else { return Ok(None) };
    Ok(queries::get_chunks_by_ids(&tx, &[id])?.pop())
}

pub(super) fn expand(
    storage: &Storage,
    query: &str,
    ranked: &[String],
    chunks: &[ConversationChunk],
    keywords: &mut Vec<String>,
    extra: &mut Vec<ConversationChunk>,
) -> Option<TurnHit> {
    let terms = subject_stems(query);
    if !(4..=24).contains(&terms.len()) {
        return None;
    }
    let seeds = ranked
        .iter()
        .take(SEEDS)
        .filter_map(|id| chunks.iter().find(|c| &c.id == id))
        .filter(|c| !c.is_sidechain && !crate::search::echo::quotes_query(&c.content, query))
        .map(|c| {
            (
                c,
                shared(&terms, c.content.lines().next().unwrap_or_default()),
            )
        })
        .filter(|(_, hits)| hits.len() >= 4 && hits.len() * 2 >= terms.len());
    for (seed, hits) in seeds.take(4) {
        let Some(answer) = storage
            .with_connection(|conn| follow(conn, seed, &hits))
            .ok()
            .flatten()
        else {
            continue;
        };
        let id = answer.id.clone();
        if !keywords.contains(&id) && !extra.iter().any(|row| row.id == id) && !ranked.contains(&id)
        {
            extra.push(answer);
        }
        keywords.retain(|k| k != &id);
        keywords.insert(0, id.clone());
        return Some(TurnHit {
            id,
            seed_rank: ranked.iter().position(|id| id == &seed.id)?,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provenance::{ChunkProvenance, Speaker};

    const QUERY: &str = "Which Acme scheduler retry policy did Morgan propose?";
    const SEED: &str = "Ask Morgan about Acme scheduler retry policy options";
    const ANSWER: &str = "## Retry policy\nUse exponential delay with jitter.";

    fn put(db: &Storage, seq: usize, author: Speaker, content: &str) -> ConversationChunk {
        let row = ConversationChunk {
            id: format!("item-{seq}"),
            conversation_id: "conversation".into(),
            project_name: "project".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            content: content.into(),
            message_count: 1,
            author,
            seq,
            is_sidechain: false,
            summary: None,
        };
        db.insert_chunk_with_source(&row, &[0.1; 384], "conversation")
            .unwrap();
        db.insert_chunk_provenance(
            &row.id,
            &ChunkProvenance {
                author,
                source_conv_id: row.conversation_id.clone(),
                supersedes: None,
            },
        )
        .unwrap();
        row
    }

    fn find(db: &Storage, seed: ConversationChunk) -> Option<TurnHit> {
        expand(
            db,
            QUERY,
            std::slice::from_ref(&seed.id),
            std::slice::from_ref(&seed),
            &mut vec![],
            &mut vec![],
        )
    }

    #[test]
    fn matching_section_in_a_tool_result_can_enter_the_keyword_pool_once() {
        let db = Storage::open_memory().unwrap();
        let seed = put(&db, 1, Speaker::User, SEED);
        put(&db, 2, Speaker::Assistant, "Looking into it");
        let result = put(&db, 3, Speaker::ToolResult, ANSWER);
        let ranked = vec![seed.id.clone()];
        let mut keywords = vec![];
        let mut extra = vec![];
        for _ in 0..2 {
            assert_eq!(
                expand(
                    &db,
                    QUERY,
                    &ranked,
                    std::slice::from_ref(&seed),
                    &mut keywords,
                    &mut extra
                ),
                Some(TurnHit {
                    id: result.id.clone(),
                    seed_rank: 0
                })
            );
        }
        assert_eq!(keywords, [result.id]);
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].content, ANSWER);
    }

    #[test]
    fn preserve_rank_without_restoring_filtered_rows_or_duplicates() {
        let hit = || TurnHit {
            id: "response".into(),
            seed_rank: 1,
        };
        let mut order = vec!["best".to_owned(), "next".to_owned()];
        hit().credit(&mut order, &[]);
        assert_eq!(order, ["best", "next"]);
        for _ in 0..2 {
            hit().credit(&mut order, &["response".into()]);
        }
        assert_eq!(order, ["best", "response", "next"]);
    }

    #[test]
    fn never_cross_user_or_missing_sequence() {
        for user in [true, false] {
            let db = Storage::open_memory().unwrap();
            let seed = put(&db, 1, Speaker::User, SEED);
            if user {
                put(&db, 2, Speaker::User, "Unrelated request");
            }
            put(&db, 3, Speaker::ToolResult, ANSWER);
            assert!(find(&db, seed).is_none());
        }
    }

    #[test]
    fn reject_a_non_user_seed_or_an_unrelated_section() {
        for (author, seed_text, body) in [
            (Speaker::ToolResult, SEED, ANSWER),
            (Speaker::Assistant, SEED, ANSWER),
            (Speaker::User, QUERY, ANSWER),
            (Speaker::User, "Ask Morgan about flights", ANSWER),
            (Speaker::User, SEED, "## Another policy\nNo answer"),
            (Speaker::User, SEED, "Retry policy is mentioned in prose"),
        ] {
            let db = Storage::open_memory().unwrap();
            let seed = put(&db, 1, author, seed_text);
            put(&db, 2, Speaker::ToolResult, body);
            assert!(find(&db, seed).is_none());
        }
    }
}
