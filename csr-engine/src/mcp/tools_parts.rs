//! `csr_reflect_on_past` over the message-part index.
//!
//! [`answer`] gives the page, or `None` when the chunk search must answer: the
//! index is off, missing or not complete, a model is not on this machine, the
//! call asks for something only the chunk page has, or anything here failed. A
//! failure is logged and never reaches the caller.
//!
//! What the chunk page keeps off its rows is kept off here too: CSR's own
//! output, copies of the question and eval sessions never enter the pool; the
//! live chat, resolved, overturned and outdated rows stand behind all others.

use super::*;
use crate::mcp::multiquery::Hints;
use crate::parts::link::chunk_of;
use crate::parts::page::{self, About, Facts, TurnMarks};
use crate::parts::recall::{Found, Hit, Question, Search};
use crate::parts::store::{folder, PartStore, Piece};
use crate::parts::{models, serve, Kind, PartSettings, Role};
use crate::provenance::Speaker;

/// Characters kept free for what is added after the page is built: digits of
/// the whole call's time.
const RESERVE: usize = 24;

/// How the caller asked, as far as this search cares.
pub(super) struct Call<'a> {
    pub query: &'a str,
    /// Rows asked for. `None`: as many as the settings keep.
    pub limit: Option<usize>,
    /// Entries the caller already has; None means the default first page.
    pub skip: Option<usize>,
    pub project: Option<&'a str>,
    pub hints: &'a Hints,
}

fn page_offset(skip: Option<usize>, settings: &PartSettings) -> usize {
    skip.unwrap_or(settings.kept)
}

/// The entries of [`answer`]'s page behind its first `skip`, or `None` when
/// the chunk search must answer, as it did for the page before.
pub(in crate::mcp) async fn more_from_parts(
    storage: &Arc<Storage>,
    query: &str,
    skip: Option<usize>,
    limit: usize,
    project: Option<&str>,
    behind_daemon: bool,
) -> Option<String> {
    // A conversation asked for by its handle has a page of its own.
    if extract_conv_id(query).is_some() {
        return None;
    }
    let call = Call {
        query,
        limit: Some(limit),
        skip,
        project,
        hints: &Hints::default().with_daemon(behind_daemon),
    };
    answer(storage, &call).await
}

/// The page, or `None` when the chunk search must answer.
pub(super) async fn answer(storage: &Arc<Storage>, call: &Call<'_>) -> Option<String> {
    if !crate::parts::enabled()
        || call.hints.passage_offset.is_some()
        || call.hints.include_evidence
        || call.limit == Some(0)
    {
        return None;
    }
    let data_dir = crate::engine::storage_db_path(storage)?
        .parent()?
        .to_path_buf();
    let storage = Arc::clone(storage);
    let (query, limit, skip) = (call.query.to_owned(), call.limit, call.skip);
    let (project, hints) = (call.project.map(str::to_owned), call.hints.clone());
    let live = live_session_id();
    let work = tokio::task::spawn_blocking(move || {
        let settings = PartSettings::for_questions(&data_dir)?;
        let Some(store) = PartStore::open_read(&folder(&data_dir))? else {
            return Ok(None);
        };
        if !store.serves(&settings)? {
            return Ok(None);
        }
        // Behind a daemon the models are the daemon's: this process neither
        // looks for their files nor loads them.
        let behind = if hints.behind_daemon {
            match serve::behind(&data_dir, &settings) {
                Ok(held) => Some(held),
                Err(line) => {
                    if let Some(line) = line {
                        let _ = hints.daemon_note.set(line);
                    }
                    return Ok(None);
                }
            }
        } else if models::ready(&settings) {
            None
        } else {
            return Ok(None);
        };
        let asked = Asked {
            storage: &storage,
            store: &store,
            settings: &settings,
            query: &query,
            limit: limit.unwrap_or(settings.kept),
            skip: page_offset(skip, &settings),
            after_first: skip.is_none(),
            project: project.as_deref(),
            hints: &hints,
            live: live
                .as_deref()
                .filter(|live| !query_names_session(&query, live)),
        };
        if let Some(held) = behind {
            return asked.page(&held).map(Some);
        }
        let page = || asked.page(&models::loaded(&settings)?);
        match page() {
            // A GPU that fails a call is given up on. Where the CPU's files are
            // here, the same question is answered with them.
            Err(error) if models::ready(&settings) => {
                tracing::warn!("message parts, trying once more: {error:#}");
                page().map(Some)
            }
            page => page.map(Some),
        }
    });
    match work.await {
        Ok(Ok(page)) => page,
        Ok(Err(error)) => {
            tracing::warn!("message parts did not answer: {error:#}");
            None
        }
        Err(error) => {
            tracing::warn!("message parts stopped: {error}");
            None
        }
    }
}

/// One question over one open index.
struct Asked<'a> {
    storage: &'a Arc<Storage>,
    store: &'a PartStore,
    settings: &'a PartSettings,
    query: &'a str,
    limit: usize,
    skip: usize,
    /// The caller did not say how many entries it has: a first page, on which
    /// rows of one exchange are one entry, may hold fewer than `skip`.
    after_first: bool,
    project: Option<&'a str>,
    hints: &'a Hints,
    /// The chat that asks, unless the question names it.
    live: Option<&'a str>,
}

fn speaker(piece: &Piece) -> Speaker {
    match (piece.body.kind, piece.body.role) {
        (Kind::ToolResult, _) | (_, Role::Other) => Speaker::ToolResult,
        (_, Role::User) => Speaker::User,
        (_, Role::Assistant) => Speaker::Assistant,
    }
}

/// The words of a tool output without the label the index gives it, which no
/// rule about CSR's own output expects.
fn unlabelled(piece: &Piece) -> &str {
    let text = piece.text();
    match piece.body.kind {
        Kind::ToolResult if text.starts_with("[tool_result") => {
            text.split_once("] ").map_or(text, |(_, rest)| rest)
        }
        _ => text,
    }
}

impl Asked<'_> {
    fn find(
        &self,
        held: &models::Loaded,
        scope: &SearchProjectScope,
    ) -> Result<(Found, HashMap<i64, Facts>)> {
        let search = Search {
            store: self.store,
            models: held,
            settings: self.settings,
            threads: models::default_threads().min(4),
        };
        let others: Vec<String> = self
            .hints
            .phrases
            .iter()
            .take(self.hints.alternate_count)
            .cloned()
            .collect();
        let question = Question {
            text: self.query,
            others: &others,
            literals: &self.hints.exact,
            // A later page continues the order of the first one, so it is
            // ranked for a first page's rows and not for its own few.
            limit: match self.skip {
                0 => self.limit,
                _ => self.settings.kept,
            },
        };
        // A note that names no project is read under every scope.
        let family = |_: &str, project: &str| {
            project == crate::parts::build::NOTES || scope.is_family(project)
        };
        let mut found = search.run(
            &question,
            scope
                .effective_project
                .is_some()
                .then_some(&family as &dyn Fn(&str, &str) -> bool),
            &|store, pieces| self.unfit(store, pieces),
        )?;
        move_up_dates(&mut found, self.hints);
        let facts = self.settle(&mut found.hits)?;
        Ok((found, facts))
    }

    fn page(&self, held: &models::Loaded) -> Result<String> {
        let scope = resolve_search_scope(self.storage, self.project)?;
        let (mut found, facts) = self.find(held, &scope)?;
        let skip = if self.after_first {
            let first = found.hits.clone();
            page::entries(self.store, first, self.skip, found.all, self.settings)?
        } else {
            self.skip
        };
        found.hits = page::past(self.store, found.hits, skip, self.settings)?;
        if skip > 0 && found.hits.is_empty() {
            return Ok(format::format_more_results(&[], self.query, skip, 0));
        }
        let about = About {
            query: self.query,
            scope: &scope.scope_label,
            limit: self.limit,
            skip,
            all: found.all,
            reranked: found.reranked,
            vectors: self.store.vectors_share()?,
        };
        // The caller's hints add a line or two to the finished page. The limit
        // is for what the caller receives, so those lines are measured first.
        let most = self.settings.page_limit().saturating_sub(RESERVE);
        let mut room = most;
        loop {
            let facts = |hit: &Hit| facts.get(&hit.piece.id).cloned().unwrap_or_default();
            let hits = found.hits.clone();
            let page = page::build(self.store, hits, &about, self.settings, &facts, room)?;
            let whole = self.hints.advise(page.clone()).chars().count();
            if whole <= most || room == 0 {
                return Ok(page);
            }
            room = room.saturating_sub(whole - most);
        }
    }

    /// The pieces that cannot answer: CSR's own output and replays of its
    /// terminal, a logged copy of the question and the prose of an eval session.
    fn unfit(&self, store: &PartStore, pieces: &[Piece]) -> Result<HashSet<i64>> {
        let mut names: HashMap<i64, String> = HashMap::new();
        let mut out = HashSet::new();
        for piece in pieces {
            let conv = piece.body.conv;
            if let std::collections::hash_map::Entry::Vacant(slot) = names.entry(conv) {
                let known = store.conversation_of(conv)?;
                slot.insert(known.map_or_else(String::new, |(id, _)| id));
            }
            let conversation = names[&conv].as_str();
            let text = unlabelled(piece);
            let echo = echo_filter_enabled()
                && crate::search::echo::runtime_drop(
                    text,
                    Some(speaker(piece)),
                    conversation,
                    self.query,
                )
                .is_some();
            // Not the chunk page's question-echo rule: there a row holds a
            // prompt with its answer. Here a prompt that only asks is a part of
            // its own, the best mark of its exchange, and its answer is shown
            // with it.
            if echo || crate::import::contamination::is_terminal_replay(text) {
                out.insert(piece.id);
            }
        }
        if crate::mcp::synthetic::filter_enabled() {
            let refs: Vec<_> = pieces
                .iter()
                .map(|piece| crate::mcp::synthetic::ChunkRef {
                    id: piece.id.to_string(),
                    conversation_id: names[&piece.body.conv].clone(),
                    author: Some(speaker(piece)),
                })
                .collect();
            let hidden = crate::mcp::synthetic::synthetic_ids(self.storage, &refs);
            out.extend(hidden.iter().filter_map(|id| id.parse::<i64>().ok()));
            out.extend(self.printed(&names, pieces)?);
        }
        Ok(out)
    }

    /// The tool outputs that printed the rig's results or CSR's own recall.
    /// Those are listed by chunk, so a piece is led to its chunk, and only in
    /// a session that has such a list.
    fn printed(&self, names: &HashMap<i64, String>, pieces: &[Piece]) -> Result<Vec<i64>> {
        let outputs: Vec<&Piece> = pieces
            .iter()
            .filter(|piece| speaker(piece) == Speaker::ToolResult)
            .collect();
        let conversations: Vec<&str> = outputs
            .iter()
            .map(|piece| names[&piece.body.conv].as_str())
            .collect();
        let listed = crate::mcp::synthetic::printed_outputs(self.storage, &conversations);
        let mut out = Vec::new();
        for piece in outputs {
            let conversation = &names[&piece.body.conv];
            let Some(ids) = listed.get(conversation.as_str()) else {
                continue;
            };
            if chunk_of(self.storage, conversation, piece)?.is_some_and(|id| ids.contains(&id)) {
                out.push(piece.id);
            }
        }
        Ok(out)
    }

    /// Lead every row of the pool to its chunk, read what is known about those,
    /// and put the rows of the live chat and those a verdict sinks behind the
    /// rest. Rows whose conversation is no longer in the main database go.
    fn settle(&self, hits: &mut Vec<Hit>) -> Result<HashMap<i64, Facts>> {
        let mut facts = HashMap::new();
        let mut linked: HashMap<i64, String> = HashMap::new();
        let mut known: HashMap<i64, bool> = HashMap::new();
        for hit in hits.iter() {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                known.entry(hit.piece.body.conv)
            {
                let id = self.store.conversation_of(hit.piece.body.conv)?;
                slot.insert(match id {
                    Some((id, _)) => self.holds_conversation(&id)?,
                    None => false,
                });
            }
        }
        hits.retain(|hit| known[&hit.piece.body.conv]);
        for hit in hits.iter() {
            let Some((conversation, _)) = self.store.conversation_of(hit.piece.body.conv)? else {
                continue;
            };
            // A stored note has no chunk; its own id is what a reader asks for.
            let id = match chunk_of(self.storage, &conversation, &hit.piece)? {
                Some(id) => Some(id),
                None => self.is_note(&conversation)?.then_some(conversation),
            };
            if let Some(id) = id {
                linked.insert(hit.piece.id, id);
            }
        }
        let mut wanted: Vec<String> = linked.values().cloned().collect();
        wanted.sort();
        wanted.dedup();
        let mut rows: Vec<EnrichedResult> = self
            .storage
            .get_chunks_by_ids(&wanted)?
            .into_iter()
            .map(|chunk| EnrichedResult {
                score: 0.0,
                chunk,
                resolution: None,
                trust: crate::provenance::TrustTier::Unknown,
                validity_demoted: false,
            })
            .collect();
        // The verdicts are read for what the page shows of each chunk.
        let chunks: Vec<_> = rows
            .iter()
            .map(|row| {
                let mut chunk = row.chunk.clone();
                let shown = hits
                    .iter()
                    .find(|hit| linked.get(&hit.piece.id) == Some(&chunk.id));
                if let Some(hit) = shown {
                    chunk.content = hit.piece.text().to_owned();
                }
                chunk
            })
            .collect();
        let partition = validity_partition_enabled();
        let mode = consumption_mode_for_partition(partition);
        let signals = CandidateSignals::load(self.storage, &chunks, partition, mode);
        let asserted = assertions_enabled();
        let keys = assertions_session_keys(self.storage, &rows, asserted);
        let claims = if asserted {
            cached_claims(self.storage)
        } else {
            Default::default()
        };
        // Kept as stored, to tell a turn of the hit's chunk from another one.
        let judged: HashMap<String, String> = rows
            .iter()
            .filter(|_| !claims.is_empty())
            .map(|row| (row.chunk.id.clone(), row.chunk.content.clone()))
            .collect();
        if asserted {
            self.add_shown_text(&mut rows, hits, &linked);
        }
        let mut behind =
            run_assertions_stage(self.storage, &mut rows, &keys, &signals.validity, asserted);
        settle_window(
            &mut rows,
            self.storage,
            &signals.validity,
            active_forgetting_enabled(),
        );
        let ledger = self.storage.get_resolutions_batch(&wanted)?;
        behind.extend(rows.iter().filter_map(|row| {
            let resolved = ledger.get(&row.chunk.id).is_some_and(|entry| {
                entry.source == crate::storage::queries::RESOLUTION_SOURCE_USER_CONFIRMED
                    && entry.status == "resolved"
            });
            let here = self
                .live
                .is_some_and(|live| is_session_hit(self.storage, &row.chunk, live));
            // As on the chunk page, a row that holds CSR's printed text sinks
            // too; `validity_demoted` marks only the dream's verdicts.
            (is_demote_channel(&signals.validity, &row.chunk.id) || resolved || here)
                .then(|| row.chunk.id.clone())
        }));
        let told: HashMap<&str, &EnrichedResult> = rows
            .iter()
            .map(|row| (row.chunk.id.as_str(), row))
            .collect();
        for hit in hits.iter() {
            let id = linked.get(&hit.piece.id);
            let marks = (!claims.is_empty()).then(|| TurnMarks {
                claims: claims.clone(),
                chunk: id
                    .and_then(|id| judged.get(id))
                    .cloned()
                    .unwrap_or_default(),
            });
            let row = id.and_then(|id| told.get(id.as_str()));
            facts.insert(
                hit.piece.id,
                Facts {
                    chunk_id: id.cloned(),
                    trust: row.map(|row| row.trust.to_string()),
                    note: row.and_then(|row| row.resolution.clone()),
                    marks,
                },
            );
        }
        let rig = self.rig_rows(hits, &linked)?;
        let last = |hit: &Hit| {
            rig.contains(&hit.piece.id)
                || linked
                    .get(&hit.piece.id)
                    .is_some_and(|id| behind.contains(id))
        };
        hits.sort_by_key(last);
        Ok(facts)
    }

    /// A claim is matched against a chunk's own text, as on the chunk page.
    /// The page can show words of its message that the chunk does not hold:
    /// where no claim meets the chunk alone, those are matched along with it.
    fn add_shown_text(
        &self,
        rows: &mut [EnrichedResult],
        hits: &[Hit],
        linked: &HashMap<i64, String>,
    ) {
        let claims = cached_claims(self.storage);
        for row in rows {
            let content = &mut row.chunk.content;
            if claims.iter().any(|claim| claim.matches(content)) {
                continue;
            }
            for hit in hits {
                let text = hit.piece.text();
                if linked.get(&hit.piece.id) == Some(&row.chunk.id) && !content.contains(text) {
                    content.push('\n');
                    content.push_str(text);
                }
            }
        }
    }

    /// The hits that are the eval rig's own material, which stands behind every
    /// other row as on the chunk page. A hit without a chunk goes by its number.
    fn rig_rows(&self, hits: &[Hit], linked: &HashMap<i64, String>) -> Result<HashSet<i64>> {
        let mut rows = Vec::with_capacity(hits.len());
        for hit in hits {
            let Some((conversation, _)) = self.store.conversation_of(hit.piece.body.conv)? else {
                continue;
            };
            let id = linked.get(&hit.piece.id).cloned();
            let id = id.unwrap_or_else(|| hit.piece.id.to_string());
            rows.push((hit, id, conversation));
        }
        let refs: Vec<_> = rows
            .iter()
            .map(|(hit, id, conversation)| crate::mcp::synthetic::SinkRef {
                id,
                conversation_id: conversation,
                content: hit.piece.text(),
            })
            .collect();
        let sunk = crate::mcp::synthetic::rig_sunk_ids(self.storage, &refs, self.query);
        Ok(rows
            .iter()
            .filter(|(_, id, _)| sunk.contains(id))
            .map(|(hit, _, _)| hit.piece.id)
            .collect())
    }

    fn is_note(&self, id: &str) -> Result<bool> {
        self.storage.with_connection(|db| {
            Ok(db
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM reflections WHERE id = ?1)")?
                .query_row([id], |r| r.get(0))?)
        })
    }

    /// Whether the main database still holds the conversation, or the stored
    /// note of that name.
    fn holds_conversation(&self, id: &str) -> Result<bool> {
        self.storage.with_connection(|db| {
            Ok(db
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM chunks WHERE conversation_id = ?1)
                     OR EXISTS(SELECT 1 FROM reflections WHERE id = ?1)",
                )?
                .query_row([id], |r| r.get(0))?)
        })
    }
}

/// The CLI uses the same search, screening and verdict order as MCP. The flag says that every
/// project was searched unasked: no conversation from this folder is stored.
pub(crate) fn cli_hits(
    storage: &Arc<Storage>,
    store: &PartStore,
    settings: &PartSettings,
    held: &models::Loaded,
    query: &str,
    scope: (Option<&str>, &str),
    limit: usize,
) -> Result<(Vec<crate::parts::cli::RecallHit>, bool)> {
    let (project, cwd) = scope;
    let scope = resolve_search_scope_with(storage, project, None, Some(cwd), None)?;
    let unknown_folder = project.is_none() && scope.effective_project.is_none();
    let hints = Hints::default();
    let asked = Asked {
        storage,
        store,
        settings,
        query,
        limit,
        skip: 0,
        after_first: true,
        project,
        hints: &hints,
        live: None,
    };
    let (found, facts) = asked.find(held, &scope)?;
    let facts = |hit: &Hit| facts.get(&hit.piece.id).cloned().unwrap_or_default();
    let rows = page::primary_hits(store, found, limit, settings, &facts)?;
    let hits = rows
        .into_iter()
        .map(|hit| {
            let (session, project) = store
                .conversation_of(hit.piece.body.conv)?
                .ok_or_else(|| anyhow::anyhow!("Message has no session"))?;
            Ok(crate::parts::cli::RecallHit {
                id: hit.piece.id,
                date: crate::parts::reader::local_date(&hit.piece.body.at),
                agent: crate::parts::reader::agent(&session),
                project,
                passage: crate::parts::cli::passage_preview(hit.piece.text()),
                session,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((hits, unknown_folder))
}

#[cfg(test)]
#[path = "tools_parts_cli_tests.rs"]
mod cli_tests;

/// A row from the time the caller remembers goes up one place, as on the chunk
/// page.
fn move_up_dates(found: &mut Found, hints: &Hints) {
    let mut at = 1;
    while at < found.hits.len() {
        let fits = |hit: &Hit| hints.matches_when(&hit.piece.body.at);
        if fits(&found.hits[at]) && !fits(&found.hits[at - 1]) {
            found.hits.swap(at - 1, at);
            at += 1;
        }
        at += 1;
    }
}

#[cfg(test)]
#[path = "tools_parts_tests.rs"]
mod tests;
