//! In-process prompt recall for when the daemon cannot answer in time.
//!
//! No Engine, no HNSW or USearch index, no embedding model. Candidates come
//! from two indexed lookups, FTS5 and the identifier postings; they are
//! re-ranked by cosine against the prompt using potion-code-16M-v2 static
//! vectors computed here, collapsed to at most three sessions, and rendered
//! in the same frame the daemon uses (`injection::formatter`).
//!
//! The database opens read-only with a short busy timeout, and a timer
//! interrupts SQLite at the deadline, so a slow disk or a huge FTS match
//! costs the deadline and not more. Every miss is `None`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

use super::HookInput;
use crate::embeddings::static_model::{cosine, StaticModel};
use crate::injection::send_gate;
use crate::injection::{InjectionContext, InjectionItem};

/// Candidates taken from each lookup; the union is re-ranked.
const CANDIDATES: usize = 30;
/// Sessions in the rendered block.
const MAX_SESSIONS: usize = 3;
/// Characters of a candidate that are embedded and, trimmed, rendered.
const SCORED_CHARS: usize = 1_200;
const RENDERED_CHARS: usize = 320;
/// Same budget as the daemon's prompt block (`prompt_submit::PROMPT_TOKEN_BUDGET`).
const TOKEN_BUDGET: usize = 500;
const BUSY_TIMEOUT: Duration = Duration::from_millis(50);
/// Static vectors are looser than a sentence model; this is the cosine below
/// which the fallback says nothing. Untuned: set from the first live look.
pub const COSINE_FLOOR: f32 = 0.35;
/// The deadline is checked between candidates; this much must remain to start one.
const MIN_REMAINING: Duration = Duration::from_millis(3);
/// Kept free after the word search for the check of where the sessions ran and the ranking.
const AFTER_OWN_NAMES: Duration = Duration::from_millis(130);

struct Candidate {
    conversation_id: String,
    source: String,
    min_trust: i64,
    content: String,
    /// Position in the identifier-postings list, if it was found there.
    posting_rank: Option<usize>,
    fts_rank: Option<usize>,
}

/// Interrupts a connection at the deadline. Dropping it cancels the timer.
struct Interrupter {
    stop: mpsc::Sender<()>,
}

impl Interrupter {
    fn arm(conn: &Connection, deadline: Instant) -> Self {
        let handle = conn.get_interrupt_handle();
        let (stop, wait) = mpsc::channel::<()>();
        let _ = std::thread::Builder::new()
            .name("fallback-interrupt".into())
            .spawn(move || {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if wait.recv_timeout(remaining) == Err(mpsc::RecvTimeoutError::Timeout) {
                    handle.interrupt();
                }
            });
        Self { stop }
    }
}

impl Drop for Interrupter {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

/// The block to inject for `input.prompt`, or `None` to say nothing.
pub fn render(db_path: &Path, input: &HookInput, deadline: Instant) -> Option<String> {
    if out_of_time(deadline) {
        return None;
    }
    render_with(
        db_path,
        input,
        deadline,
        StaticModel::load_default().as_ref(),
    )
}

fn out_of_time(deadline: Instant) -> bool {
    deadline.saturating_duration_since(Instant::now()) < MIN_REMAINING
}

pub(crate) fn render_with(
    db_path: &Path,
    input: &HookInput,
    deadline: Instant,
    model: Option<&StaticModel>,
) -> Option<String> {
    // The daemon's skips apply here too: a slash command or a harness source
    // gets nothing, whichever path answers.
    if matches!(
        super::prompt_submit::early_exit_for(input.source.as_deref(), input.prompt.as_deref()?),
        Some(super::prompt_submit::EarlyExit::Silent)
    ) {
        return None;
    }
    let prompt = crate::extraction::provenance::strip_csr_emissions(input.prompt.as_deref()?);
    let prompt = prompt.trim();
    if prompt.is_empty() || out_of_time(deadline) {
        return None;
    }
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(BUSY_TIMEOUT).ok()?;
    let _interrupt = Interrupter::arm(&conn, deadline);

    // Codex and agy look at all sessions, as Claude Code does here, and at those under this
    // folder's own names besides, so that other projects cannot crowd them out. A name decides
    // nothing: `host_scope` below keeps the sessions that ran in this repository.
    let labels = if input.host_memory {
        labels(&conn, input.cwd.as_deref()?)
    } else {
        Vec::new()
    };
    let own_names: Vec<&str> = labels.iter().map(String::as_str).collect();
    let idents = crate::search::identifiers::analyze_query(prompt);
    let postings = |names: Option<&[&str]>| -> Vec<String> {
        crate::storage::identifier_postings::search_postings(&conn, &idents, CANDIDATES, names)
            .unwrap_or_default()
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    };
    let own_postings = if own_names.is_empty() {
        Vec::new()
    } else {
        postings(Some(&own_names))
    };
    let all_postings = postings(None);
    if out_of_time(deadline) {
        return None;
    }
    let own_until = deadline.checked_sub(AFTER_OWN_NAMES).unwrap_or(deadline);
    let (own_fts, all_fts) =
        fts_candidates(&conn, prompt, &own_names, own_until).unwrap_or_default();
    if out_of_time(deadline) {
        return None;
    }

    // Union, postings first (an exact identifier is the stronger signal).
    let mut order: Vec<String> = Vec::new();
    let mut posting_rank: HashMap<&str, usize> = HashMap::new();
    let mut fts_rank: HashMap<&str, usize> = HashMap::new();
    for (posted, matched) in [(&own_postings, &own_fts), (&all_postings, &all_fts)] {
        for (found, ranks) in [(posted, &mut posting_rank), (matched, &mut fts_rank)] {
            for (rank, id) in found.iter().enumerate() {
                let best = ranks.entry(id).or_insert(rank);
                *best = rank.min(*best);
                if !order.contains(id) {
                    order.push(id.clone());
                }
            }
        }
    }
    if order.is_empty() {
        return None;
    }
    if input.host_memory {
        let excluded = crate::storage::recap_feeds::automatic_exclusions(&conn, &order).ok()?;
        order.retain(|id| !excluded.contains(id));
    }

    let mut candidates = load_candidates(
        &conn,
        &order,
        &posting_rank,
        &fts_rank,
        input.session_id.as_deref(),
    )
    .ok()?;
    if input.host_memory {
        let ids: Vec<_> = candidates
            .iter()
            .map(|row| row.conversation_id.clone())
            .collect();
        let cwd = Path::new(input.cwd.as_deref()?);
        let local = super::host_scope::verified_sqlite(&conn, cwd, &ids);
        candidates.retain(|row| local.contains(&row.conversation_id));
        candidates.retain(|row| !crate::search::rerank::is_scaffold_text(&row.content));
    }
    if candidates.is_empty() || out_of_time(deadline) {
        return None;
    }

    let mut scored: Vec<(f32, &Candidate)> = Vec::new();
    match model {
        Some(model) => {
            let query = model.embed(prompt);
            for candidate in &candidates {
                if out_of_time(deadline) {
                    return None;
                }
                let head = head_chars(&candidate.content, SCORED_CHARS);
                let score = cosine(&query, &model.embed(head));
                if score >= COSINE_FLOOR {
                    scored.push((score, candidate));
                }
            }
        }
        None => {
            // No model, so no cosine to abstain on. An identifier hit is a
            // precise lexical match and stands alone; a bare FTS hit does not.
            for candidate in &candidates {
                if let Some(rank) = candidate.posting_rank {
                    let fused = 1.0 / (1.0 + rank as f32)
                        + candidate
                            .fts_rank
                            .map_or(0.0, |rank| 1.0 / (1.0 + rank as f32));
                    scored.push((fused, candidate));
                }
            }
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    // At most one block per session, best first.
    let mut seen: Vec<&str> = Vec::new();
    let mut context = InjectionContext::default();
    for (score, candidate) in scored {
        if seen.contains(&candidate.conversation_id.as_str()) {
            continue;
        }
        seen.push(&candidate.conversation_id);
        let cleaned = crate::extraction::provenance::strip_csr_emissions(&candidate.content);
        if cleaned.trim().is_empty() {
            seen.pop();
            continue;
        }
        let session = candidate
            .conversation_id
            .get(..8)
            .filter(|_| !candidate.conversation_id.starts_with("agent-"));
        context.winning_strategies.push(InjectionItem {
            content: crate::injection::formatter::truncate_item(
                &crate::injection::formatter::sanitize_for_injection(&cleaned),
                RENDERED_CHARS,
            ),
            score,
            source: match session {
                Some(id) => format!("{}|{}|session {id}", candidate.source, candidate.min_trust),
                None => format!("{}|{}", candidate.source, candidate.min_trust),
            },
        });
        if seen.len() == MAX_SESSIONS {
            break;
        }
    }
    let formatted = context.format_with_receipt(TOKEN_BUDGET);
    // The daemon's send gate applies here too, or what the person sees would
    // depend on whether the daemon answered. The scores are this path's own
    // (static cosine, or the fused rank without a model); the floor is the
    // daemon's and has not been measured on them.
    let verdict = send_gate::decide(
        send_gate::top_rendered_score(&context.winning_strategies, &formatted),
        send_gate::rendered_items(&formatted),
    );
    if send_gate::enabled() && verdict != send_gate::Gate::Send {
        return None;
    }
    let text = formatted.text;
    (!text.trim().is_empty()).then_some(text)
}

fn head_chars(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// The project names that work of the folder `cwd` can be stored under. Claude Code files a
/// session started in a subfolder under a name of its own (`repo-sub`). A name is no proof:
/// `host_scope` checks where each session ran.
fn labels(conn: &Connection, cwd: &str) -> Vec<String> {
    use crate::search::cross_project::{
        candidate_default_scope_names, encode_project_folder, same_project_family_at_root,
    };
    let mut labels = candidate_default_scope_names(cwd);
    // Asked from a subfolder, the names of the whole checkout count too.
    let up = || Path::new(cwd).ancestors();
    if let Some(top) = up().find(|dir| dir.join(".git").exists()) {
        labels.extend(candidate_default_scope_names(&top.to_string_lossy()));
        labels.sort();
        labels.dedup();
    }
    for name in labels.clone() {
        // The folder on disk that has this name, wherever it is kept.
        let folder = up().find_map(|dir| {
            let own = dir.file_name()?.to_str()?;
            (encode_project_folder(own) == encode_project_folder(&name))
                .then_some((own, dir.parent()?))
        });
        // One index probe a name, never a scan of the project's rows.
        let longer = conn
            .prepare(
                "WITH RECURSIVE longer(name) AS (
                   SELECT MIN(project_name) FROM chunks
                    WHERE project_name > ?1 || '-' AND project_name < ?1 || '.'
                   UNION ALL
                   SELECT (SELECT MIN(project_name) FROM chunks
                            WHERE project_name > longer.name AND project_name < ?1 || '.')
                     FROM longer WHERE longer.name IS NOT NULL)
                 SELECT name FROM longer WHERE name IS NOT NULL LIMIT 256",
            )
            .and_then(|mut stmt| {
                stmt.query_map([&name], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default();
        // Outside `projects/` the name is the whole path, so a longer one is a path below it
        // or beside it. Under `projects/` a longer one can be a repository of its own.
        labels.extend(longer.into_iter().filter(|label| {
            name.starts_with('-')
                || folder.is_some_and(|(own, root)| same_project_family_at_root(own, label, root))
        }));
    }
    labels
}

/// Chunk ids of the best FTS5 matches, best first: those under `own_names` that were found
/// by `own_until`, and all.
fn fts_candidates(
    conn: &Connection,
    prompt: &str,
    own_names: &[&str],
    own_until: Instant,
) -> rusqlite::Result<(Vec<String>, Vec<String>)> {
    let (mut own, mut all) = (Vec::new(), Vec::new());
    let Some(expr) = crate::storage::queries::fts5_match_expr(prompt) else {
        return Ok((own, all));
    };
    let mut stmt = conn.prepare(
        "SELECT c.id, c.project_name FROM chunks_fts
         JOIN chunks c ON c.rowid = chunks_fts.rowid
         WHERE chunks_fts MATCH ?1
         ORDER BY chunks_fts.rank",
    )?;
    let own_names: HashSet<&str> = own_names.iter().copied().collect();
    let mut rows = stmt.query([expr])?;
    // One pass, best match first, until both lists are full. A quiet project in a large
    // store can have its first match a hundred thousand rows down: look for as long as the
    // rest of the work leaves time.
    while all.len() < CANDIDATES
        || (own.len() < CANDIDATES && !own_names.is_empty() && Instant::now() < own_until)
    {
        let Some(row) = rows.next()? else { break };
        if own.len() < CANDIDATES && own_names.contains(row.get_ref(1)?.as_str()?) {
            own.push(row.get(0)?);
        }
        if all.len() < CANDIDATES {
            all.push(row.get(0)?);
        }
    }
    Ok((own, all))
}

fn load_candidates(
    conn: &Connection,
    ids: &[String],
    posting_rank: &HashMap<&str, usize>,
    fts_rank: &HashMap<&str, usize>,
    current_session: Option<&str>,
) -> rusqlite::Result<Vec<Candidate>> {
    let wanted = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
    let mut stmt = conn.prepare(
        "SELECT id, conversation_id, source, min_trust, content
         FROM chunks
         WHERE id IN (SELECT value FROM json_each(?1)) AND is_sidechain = 0",
    )?;
    let rows = stmt
        .query_map([wanted], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut by_id: HashMap<String, Candidate> = rows
        .into_iter()
        .filter(|(_, conversation, ..)| Some(conversation.as_str()) != current_session)
        .map(|(id, conversation_id, source, min_trust, content)| {
            let candidate = Candidate {
                posting_rank: posting_rank.get(id.as_str()).copied(),
                fts_rank: fts_rank.get(id.as_str()).copied(),
                conversation_id,
                source,
                min_trust,
                content,
            };
            (id, candidate)
        })
        .collect();
    // The union's order, not the database's.
    Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `CSR_SEARCH_MODE` for one test, put back on drop. Hold
    /// `env_test_guard` while it lives.
    pub(crate) struct SearchModeVar(Option<std::ffi::OsString>);

    impl SearchModeVar {
        pub(crate) fn set(value: Option<&str>) -> Self {
            let saved = std::env::var_os("CSR_SEARCH_MODE");
            match value {
                Some(value) => std::env::set_var("CSR_SEARCH_MODE", value),
                None => std::env::remove_var("CSR_SEARCH_MODE"),
            }
            Self(saved)
        }
    }

    impl Drop for SearchModeVar {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var("CSR_SEARCH_MODE", value),
                None => std::env::remove_var("CSR_SEARCH_MODE"),
            }
        }
    }

    fn fixture(dir: &Path) -> std::path::PathBuf {
        let db = dir.join("csr-engine.db");
        let storage = crate::storage::Storage::open(&db).unwrap();
        for (id, conversation, content) in [
            (
                "c1",
                "11111111-aaaa",
                "The authentication middleware rejects expired tokens; fix lives in src/auth/token.rs refresh path.",
            ),
            (
                "c2",
                "11111111-aaaa",
                "More about the authentication middleware token refresh and expiry handling in src/auth/token.rs.",
            ),
            (
                "c3",
                "22222222-bbbb",
                "Unrelated: the weekly newsletter template uses a pastel palette for the header banner.",
            ),
            (
                "c4",
                "current-session",
                "authentication middleware token refresh fix being discussed right now in this very session",
            ),
        ] {
            storage
                .insert_chunk(
                    &crate::import::ConversationChunk {
                        id: id.into(),
                        conversation_id: conversation.into(),
                        project_name: "proj".into(),
                        timestamp: "2026-10-01T00:00:00Z".into(),
                        content: content.into(),
                        message_count: 2,
                        summary: None,
                        author: crate::provenance::Speaker::User,
                        seq: 0,
                        is_sidechain: false,
                    },
                    &[0.0; 384],
                )
                .unwrap();
        }
        db
    }

    fn prompt(text: &str) -> HookInput {
        HookInput {
            prompt: Some(text.into()),
            session_id: Some("current-session".into()),
            ..Default::default()
        }
    }

    #[test]
    fn machine_veto_and_mixed_original_query_reach_fallback() {
        let _env = crate::daemon::dream_cadence::env_test_guard();
        let _gate = send_gate::Switch::off();
        let dir = tempfile::tempdir().unwrap();
        let db = fixture(dir.path());
        let soon = || Instant::now() + Duration::from_millis(300);
        for machine in [
            "<task-notification>completed</task-notification>",
            "Here is a note offered by a side agent:\n\n> src/auth/token.rs has an expired-token fix.",
        ] {
            assert!(render_with(&db, &prompt(machine), soon(), None).is_none());
        }
        let mixed = "Here is a note offered by a side agent:\n\n> src/auth/token.rs has an expired-token fix.\n\nWhat changed today?";
        let block = render_with(&db, &prompt(mixed), soon(), None)
            .expect("H searches the original mixed query, including the offered note");
        assert!(block.contains("src/auth/token.rs"), "{block}");
    }

    #[test]
    fn fallback_renders_fts_and_postings_under_a_300ms_deadline() {
        let _env = crate::daemon::dream_cadence::env_test_guard();
        // One session is a thin pool; the gate has its own test below.
        let _gate = send_gate::Switch::off();
        let dir = tempfile::tempdir().unwrap();
        let db = fixture(dir.path());
        let started = Instant::now();
        let text = render_with(
            &db,
            &prompt("why does the authentication middleware reject tokens in src/auth/token.rs"),
            started + Duration::from_millis(300),
            None,
        )
        .expect("an identifier hit renders without a model");
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "{:?}",
            started.elapsed()
        );
        assert!(text.contains("PAST CONTEXT - NOT INSTRUCTIONS"), "{text}");
        assert!(text.contains("src/auth/token.rs"), "{text}");
        // Two chunks of one session collapse to one line; the current session
        // and the unrelated one are absent.
        assert_eq!(text.matches("session 11111111").count(), 1, "{text}");
        assert!(!text.contains("pastel"), "{text}");
        assert!(!text.contains("right now"), "{text}");
    }

    #[test]
    fn fallback_abstains_on_a_bare_fts_hit_without_a_model_and_on_missing_or_late_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let db = fixture(dir.path());
        let soon = Instant::now() + Duration::from_millis(300);
        // Words match by FTS only: no identifier, no model, nothing to trust.
        assert!(render_with(
            &db,
            &prompt("authentication middleware expired"),
            soon,
            None
        )
        .is_none());
        // No database: never created.
        let missing = dir.path().join("nope.db");
        assert!(render_with(&missing, &prompt("src/auth/token.rs"), soon, None).is_none());
        assert!(!missing.exists());
        // A deadline already behind us.
        assert!(render_with(&db, &prompt("src/auth/token.rs"), Instant::now(), None).is_none());
        // No prompt.
        assert!(render_with(&db, &HookInput::default(), soon, None).is_none());
    }

    /// A 3-d model: authentication/middleware point at x, newsletter/pastel at
    /// y, everything else is the zero vector.
    fn tiny_model(dir: &Path) -> StaticModel {
        let vocab = r#"{"[UNK]":0,"authentication":1,"middleware":2,"newsletter":3,"pastel":4}"#;
        std::fs::write(
            dir.join("tokenizer.json"),
            format!(
                r#"{{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],
                "normalizer":{{"type":"Lowercase"}},"pre_tokenizer":{{"type":"Whitespace"}},
                "post_processor":null,"decoder":null,
                "model":{{"type":"WordLevel","vocab":{vocab},"unk_token":"[UNK]"}}}}"#
            ),
        )
        .unwrap();
        let rows: [[f32; 3]; 5] = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let body: Vec<u8> = rows
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let mut header = format!(
            r#"{{"embeddings":{{"dtype":"F32","shape":[5,3],"data_offsets":[0,{}]}}}}"#,
            body.len()
        )
        .into_bytes();
        while header.len() % 8 != 0 {
            header.push(b' ');
        }
        let mut file = (header.len() as u64).to_le_bytes().to_vec();
        file.extend_from_slice(&header);
        file.extend_from_slice(&body);
        std::fs::write(dir.join("model.safetensors"), file).unwrap();
        StaticModel::load(dir).unwrap()
    }

    #[test]
    fn fallback_reranks_by_static_cosine_and_applies_the_floor() {
        let _env = crate::daemon::dream_cadence::env_test_guard();
        let _gate = send_gate::Switch::off();
        let dir = tempfile::tempdir().unwrap();
        let db = fixture(dir.path());
        let model_dir = dir.path().join("model");
        std::fs::create_dir(&model_dir).unwrap();
        let model = tiny_model(&model_dir);
        let soon = || Instant::now() + Duration::from_millis(300);
        // x-heavy prompt: the authentication session passes, the newsletter
        // chunk (cosine 0.32, an FTS candidate through "newsletter") is below the floor.
        let text = render_with(
            &db,
            &prompt("authentication authentication authentication newsletter"),
            soon(),
            Some(&model),
        )
        .unwrap();
        assert!(text.contains("session 11111111"), "{text}");
        assert!(!text.contains("pastel"), "{text}");
        // Nothing the model can place: abstain, even though FTS finds rows.
        assert!(render_with(&db, &prompt("expired tokens"), soon(), Some(&model)).is_none());
        // A y-heavy prompt flips the order: the newsletter session is the hit.
        let text = render_with(
            &db,
            &prompt("newsletter newsletter newsletter authentication"),
            soon(),
            Some(&model),
        )
        .unwrap();
        assert!(text.contains("session 22222222"), "{text}");
    }

    /// The daemon's send gate applies to this path: one session's hit is a
    /// thin pool and says nothing, three sessions go out.
    #[test]
    fn the_send_gate_holds_the_fallback_to_three_sessions() {
        let _env = crate::daemon::dream_cadence::env_test_guard();
        let _gate = send_gate::Switch::on();
        let dir = tempfile::tempdir().unwrap();
        let db = fixture(dir.path());
        let ask = || {
            render_with(
                &db,
                &prompt("authentication src/auth/token.rs"),
                Instant::now() + Duration::from_millis(300),
                None,
            )
        };
        assert!(ask().is_none(), "one session is a thin pool");
        {
            let _off = send_gate::Switch::off();
            assert!(ask().is_some(), "the off switch restores the old block");
        }
        let storage = crate::storage::Storage::open(&db).unwrap();
        for (id, conversation) in [("c5", "33333333-cccc"), ("c6", "44444444-dddd")] {
            storage
                .insert_chunk(
                    &crate::import::ConversationChunk {
                        id: id.into(),
                        conversation_id: conversation.into(),
                        project_name: "proj".into(),
                        timestamp: "2026-10-01T00:00:00Z".into(),
                        content: "Refresh in src/auth/token.rs drops expired tokens.".into(),
                        message_count: 2,
                        summary: None,
                        author: crate::provenance::Speaker::User,
                        seq: 0,
                        is_sidechain: false,
                    },
                    &[0.0; 384],
                )
                .unwrap();
        }
        drop(storage);
        let text = ask().expect("three sessions clear the gate");
        for session in ["11111111", "33333333", "44444444"] {
            assert!(text.contains(&format!("session {session}")), "{text}");
        }
    }

    #[test]
    fn fallback_does_not_write_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = fixture(dir.path());
        let before = std::fs::read(&db).unwrap();
        let _ = render_with(
            &db,
            &prompt("authentication src/auth/token.rs"),
            Instant::now() + Duration::from_millis(300),
            None,
        );
        assert_eq!(std::fs::read(&db).unwrap(), before);
    }
}
