//! Shared SessionStart context rendering for native hook adapters.

use super::*;
use crate::extraction::anchors::verify_anchor;
use crate::hooks::{host_scope, start_budget};
use crate::injection::anti_pattern;

pub(super) fn project_feeds(
    storage: &crate::storage::Storage,
    project: &str,
    timestamp: &str,
) -> (
    Vec<crate::hooks::recap::RetiredLine>,
    usize,
    Vec<crate::hooks::recap::CorrectionLine>,
    Option<crate::hooks::recap::DreamClause>,
) {
    let retired = storage
        .recap_retired_since(project, timestamp)
        .unwrap_or_else(|error| {
            tracing::debug!(%error, "session-start recap retired feed unavailable");
            Vec::new()
        });
    let proposals = storage
        .recap_open_proposals(project)
        .unwrap_or_else(|error| {
            tracing::debug!(%error, "session-start recap proposal feed unavailable");
            0
        });
    let since = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
    let corrections = storage
        .recap_corrections(project, &since, 2)
        .unwrap_or_else(|error| {
            tracing::debug!(%error, "session-start recap correction feed unavailable");
            Vec::new()
        });
    let dream = storage.recap_top_dream(project).unwrap_or_else(|error| {
        tracing::debug!(%error, "session-start recap dream feed unavailable");
        None
    });
    (retired, proposals, corrections, dream)
}

/// The line a project gets when nothing else rendered, and whether it is the
/// "No history yet" note (which also drops the capability manifest).
///
/// "No history yet" is a fact about the database, so `has_any_history` decides
/// it, never the in-memory index: that index is empty in a daemon-proxied hook
/// (`Engine::new_proxied`) whatever the corpus holds. An unreadable database is
/// treated as a non-empty corpus. A proxied engine prints no index counts either.
pub(super) async fn nothing_rendered_note(
    engine: &Engine,
    output_is_empty: bool,
) -> (String, bool) {
    let empty_corpus = matches!(engine.storage().has_any_history(), Ok(false));
    if empty_corpus && output_is_empty {
        (NO_HISTORY_NOTE.to_string(), true)
    } else if engine.is_proxied() {
        (NO_RECENT_SESSIONS_NOTE.to_string(), false)
    } else {
        let (chunk_count, reflection_count) = {
            let search = engine.search().read().await;
            (search.chunk_count(), search.reflection_count())
        };
        (format_empty_status(chunk_count, reflection_count), false)
    }
}

pub(super) async fn render_to(
    input: &HookInput,
    engine: &Engine,
    cwd: &Path,
    pointer: Option<&str>,
    deliver: impl FnOnce(&str),
) -> Result<()> {
    let project = resolve_project_from_cwd(&cwd.to_string_lossy());
    let project_name = project.as_deref().unwrap_or("unknown");
    let now = Utc::now();
    let event = input.source.as_deref().unwrap_or("startup");

    // Check for session continuity: was there a session in this project that ended recently?
    let continued_session = (!input.host_memory)
        .then(|| detect_continued_session(engine.storage(), project_name, &now))
        .flatten();

    // v9.5 episode-first continuity: stored episodes are the primary record.
    // The latest anchors the inline CONTINUUM (zero-retrieval resume for the
    // dominant continue-latest case); the rest form the EPISODE INDEX, which
    // defers episode *selection* to the reading agent — the agent sees the
    // user's actual prompt, so it corrects a stale anchor pick in one line.
    // On `resume` Claude Code starts a NEW session id; the transcript the user resumed
    // names itself in a `continued-in` row, and its episode leads the list so the
    // recap and the learnt line talk about it, not about a concurrent session.
    let predecessor = resume_predecessor_for(input).or_else(|| compact_own_session(input));
    let mut episodes = match resolve_project_from_cwd(&cwd.to_string_lossy()) {
        Some(p) => recent_project_episodes_resuming(
            engine.storage(),
            &p,
            if input.host_memory {
                host_scope::START_WINDOW
            } else {
                EPISODE_INDEX_MAX
            },
            predecessor.as_deref(),
        ),
        None => Vec::new(),
    };
    if input.host_memory {
        episodes.retain(|(ep, _)| {
            ep.project == project_name
                && (event != "startup"
                    || Some(ep.session_id.as_str()) != input.session_id.as_deref())
        });
        let ids: Vec<_> = episodes
            .iter()
            .map(|(ep, _)| ep.session_id.clone())
            .collect();
        let local = host_scope::verified(engine.storage(), cwd, &ids);
        episodes.retain(|(ep, _)| local.contains(&ep.session_id));
        super::super::episode_selection::collapse_receipted_copies(&mut episodes);
        episodes.truncate(EPISODE_INDEX_MAX);
        for (ep, _) in &mut episodes {
            if event != "compact" || Some(ep.session_id.as_str()) != input.session_id.as_deref() {
                super::super::episode_selection::historical_projection(engine.storage(), ep);
            }
        }
    }
    let tier0_session_id = episodes.first().map(|(ep, _)| ep.session_id.clone());

    // The capability manifest goes first (prepended once the content is known):
    // the model must know it HAS endless memory before it reads any of it. An
    // empty corpus gets `NO_HISTORY_NOTE` instead, since the manifest would
    // promise sessions that do not exist.
    let mut output = String::new();
    let mut story_count = 0usize;
    let mut session_count = 0usize;
    let mut exposure_items = Vec::new();
    // Set only on the legacy prose path when nothing rendered — the note must
    // never contradict content emitted above it.
    let mut defer_empty_note = false;

    // v9.2: Emit cached session briefing (from previous session's async generation) first.
    // The briefing was generated by the async session-briefing hook during the prior session,
    // so it's instantly available at SessionStart with zero latency.
    let lead_episode = episodes.first().map(|(ep, _)| ep);
    let mut pending_briefing = None;
    let mut briefing_exposure = None;
    if let Some((briefing_id, briefing, written_at)) = (!input.host_memory)
        .then(|| load_latest_briefing(engine, project_name))
        .flatten()
        .filter(|(_, briefing, written_at)| {
            briefing_still_true(briefing, written_at, lead_episode, &now)
        })
    {
        // Model output over episode rows: label it as such with its cached
        // floor, so the reader never mistakes a summary for a user statement.
        let trust = engine
            .storage()
            .get_artifact_min_trust(
                crate::storage::artifact_provenance::ArtifactKind::Reflection,
                &briefing_id,
            )
            .unwrap_or(crate::provenance::TrustTier::Unknown);
        let written_ago = relative_time_label(&written_at, &now);
        // Held back: the body budget (`start_budget::fit_body`) clips it last.
        pending_briefing = Some(start_budget::PendingBriefing {
            trust,
            text: briefing,
            written_ago: (written_ago != "???").then_some(written_ago),
        });
        briefing_exposure = Some(session_exposure_item(&briefing_id, None, "briefing"));
    }

    // Emit CONTINUED FROM section first if detected — unless it would just
    // duplicate the CONTINUUM anchor emitted below for the same session.
    if let Some(ref cont) = continued_session {
        if Some(cont.conversation_id.as_str()) != tier0_session_id.as_deref() {
            output.push_str(&cont.format_header());
            exposure_items.push(session_exposure_item(
                &cont.conversation_id,
                Some(&cont.conversation_id),
                "session",
            ));

            // If last session had errors, search for relevant anti-patterns
            // Check raw enrichment (not display line) for reliable error detection
            let has_errors = cont
                .raw_enrichment
                .as_deref()
                .map(|e| e.contains("Had errors: yes"))
                .unwrap_or(false);
            if has_errors && !input.host_memory {
                let search_query = cont.last_working_on.as_deref().unwrap_or(&cont.title);
                let anti_patterns = anti_pattern::find_anti_pattern_matches(
                    engine.storage(),
                    engine.embeddings(),
                    engine.search(),
                    search_query,
                    0.55,
                    2,
                )
                .await;
                if !anti_patterns.is_empty() {
                    for ap in &anti_patterns {
                        let preview = compact_preview(&ap.item.content, 120);
                        output.push_str(&format!(
                            "  Pitfall ({:.0}%): {}\n",
                            ap.item.score * 100.0,
                            preview
                        ));
                        exposure_items.push(session_exposure_item(
                            &ap.memory_id,
                            None,
                            "anti_pattern",
                        ));
                    }
                }
            }
        }
    }

    if let Some((ep, age)) = episodes.first() {
        // Episode path: CONTINUUM (latest episode, full state) + EPISODE INDEX
        // (earlier threads, one pointer line each). Replaces the story/session
        // prose entirely — episodes carry the same information with reliable
        // structure and a retrieval handle per line.
        // Cap anchor verification so a large episode never stalls startup
        // (catch-all hook must not block Claude Code).
        const MAX_TIER0_VERIFY: usize = 40;
        let verdicts: Vec<(String, AnchorVerdict)> = ep
            .anchors
            .iter()
            .take(MAX_TIER0_VERIFY)
            .map(|a| (a.name.clone(), verify_anchor(a, cwd)))
            .collect();
        // The native-window warning, once a day: the slot is kept only when the paragraph
        // carries the clause.
        let native_paths = crate::companion::paths::Paths::from_env();
        let native_sid = input.session_id.as_deref().unwrap_or("");
        let native_now = Utc::now().timestamp() as f64;
        let native_shown =
            || crate::companion::native_warn::recap_shown(&native_paths, native_sid, native_now);
        let native = (!input.host_memory)
            .then(|| {
                crate::companion::native_warn::recap_line(&native_paths, native_sid, native_now)
            })
            .flatten()
            .map(|line| NativeWarnFeed {
                line,
                on_shown: &native_shown,
            });
        let tier0 = format_session_start_tier0_with_native(
            engine.storage(),
            project_name,
            ep,
            &verdicts,
            age,
            input.session_id.as_deref(),
            input.source.as_deref(),
            native.as_ref(),
            if input.host_memory {
                RepoProbe::Host(cwd)
            } else {
                RepoProbe::Cwd(cwd)
            },
        );
        output.push_str(&tier0);
        // What CSR stored last session: its own line after the Tier-0 block, so the
        // recap block (through `Full state:`) stays whole, and it still appears when
        // the recap abstains. Fails open: no feed error reaches the degraded branch.
        let learnt = learnt_block(
            input,
            &episodes,
            engine.storage(),
            project_name,
            &tier0,
            if input.host_memory {
                crate::storage::recap_feeds::ConsumptionMode::Off
            } else {
                crate::storage::recap_feeds::dream_consumption_mode()
            },
        );
        // The briefing leads the block; the learnt line and the briefing give way to the
        // recap when the body alone would bust the cap.
        let fit = start_budget::fit_body(
            output.len(),
            pointer,
            learnt.as_ref().map(|(line, _)| line.as_str()),
            pending_briefing.as_ref(),
        );
        if let (Some(block), Some(item)) = (fit.briefing, briefing_exposure.take()) {
            output.insert_str(0, &block);
            exposure_items.insert(0, item);
        }
        if let Some((line, learnt_session)) = learnt.filter(|_| fit.keep_learnt) {
            output.push_str(&line);
            exposure_items.push(session_exposure_item(
                &learnt_session,
                Some(&learnt_session),
                "learnt",
            ));
        }
        // The block stays under its size cap (`start_budget`): the earlier threads give way
        // first, oldest first, then the `Open` block if it alone busts the cap.
        if let Some(open) = (!input.host_memory)
            .then(|| open_block(input, engine.storage(), ep))
            .flatten()
            .filter(|open| start_budget::fits_without_index(output.len() + open.len(), pointer))
        {
            output.push_str(&open);
        }
        let (index, named) =
            start_budget::episode_index_within(&episodes[1..], pointer, output.len());
        output.push_str(&index);
        output.push_str(DEEPER_CONTEXT_FOOTER);
        exposure_items.extend(episodes.iter().take(1 + named).map(|(episode, _)| {
            session_exposure_item(&episode.session_id, Some(&episode.session_id), "episode")
        }));
    } else {
        if let (Some(briefing), Some(item)) = (pending_briefing, briefing_exposure) {
            output.insert_str(0, &briefing.render_whole());
            exposure_items.insert(0, item);
        }
        // Legacy prose fallback — projects with no stored episodes yet.
        // Try curated session stories first (Haiku-generated, project-scoped).
        // Query directly with project tag to avoid starvation from other
        // projects; exact-match both tags to prevent prefix-project leaks.
        let story_tag = format!("project_{}", project_name);
        let mut project_stories_owned = engine
            .storage()
            .get_reflections_by_tag(
                &story_tag,
                if input.host_memory {
                    host_scope::START_WINDOW
                } else {
                    10
                },
            )
            .unwrap_or_default();
        if input.host_memory {
            let conversations = |tags: &[String]| -> Vec<String> {
                tags.iter()
                    .filter_map(|tag| tag.strip_prefix("conv_").map(str::to_owned))
                    .collect()
            };
            // Another project's name can hold this one, and this session's own story is no past.
            project_stories_owned.retain(|(_, _, tags, _)| {
                tags.iter().any(|tag| tag == &story_tag)
                    && tags.iter().any(|tag| tag == "session_story")
                    && !conversations(tags)
                        .iter()
                        .any(|sid| Some(sid.as_str()) == input.session_id.as_deref())
            });
            let ids: Vec<_> = project_stories_owned
                .iter()
                .flat_map(|(_, _, tags, _)| conversations(tags))
                .collect();
            let local = host_scope::verified(engine.storage(), cwd, &ids);
            project_stories_owned.retain(|(_, _, tags, _)| {
                let ids = conversations(tags);
                !ids.is_empty() && ids.iter().all(|sid| local.contains(sid))
            });
        }
        // Skip the story for the continued session to prevent duplicate injection.
        let continued_conv_tag = continued_session
            .as_ref()
            .map(|c| format!("conv_{}", c.conversation_id));
        let project_stories: Vec<_> = project_stories_owned
            .iter()
            .filter(|(_, _, tags, _)| {
                tags.iter().any(|t| t == "session_story") && tags.iter().any(|t| t == &story_tag)
            })
            .filter(|(_, _, tags, _)| {
                // Deduplicate: skip story for session already shown in CONTINUED FROM
                if let Some(ref cont_tag) = continued_conv_tag {
                    !tags.iter().any(|t| t == cont_tag)
                } else {
                    true
                }
            })
            // Drop stories synthesized from CSR self-sessions (probe runs) stored
            // before the session_end meta gate landed — they echo our own output.
            .filter(|(_, content, _, _)| !story_is_csr_text(content))
            // Drop stories that lead with a bare question instead of narrating work
            // ("what were we discussing recently?", "typng...why? csr-engine"). A
            // work story is declarative; a question-led one is a mis-anchored
            // console-paste/recall session with nothing forward to inject.
            .filter(|(_, content, _, _)| !story_leads_with_question(content))
            .take(3)
            .collect();
        story_count = project_stories.len();

        if !project_stories.is_empty() {
            // Curated story path — Haiku-generated summaries
            // IMPORTANT: Frame as historical context, NOT current instructions.
            // Past session stories contain user prompts with imperative language
            // ("fix this", "implement that") which agents misinterpret as new tasks.
            output.push_str(RECENT_SESSIONS_HEADER);
            for (id, content, tags, timestamp) in &project_stories {
                let age = relative_time_label(timestamp, &now);
                if input.host_memory {
                    if let Some(sid) = tags.iter().find_map(|tag| tag.strip_prefix("conv_")) {
                        output.push_str(&format_past_session_line(
                            &age,
                            &format!("History: csr_reflect_on_past(\"conv_{sid}\")"),
                            "",
                        ));
                    }
                } else {
                    output.push_str(&format_past_session_story(&age, content));
                }
                exposure_items.push(session_exposure_item(id, None, "story"));
            }
            output.push_str(DEEPER_CONTEXT_FOOTER);
        } else {
            // Fallback: V3 enrichment + lookup instructions (no stories yet)
            // On compact events, show more context since prior context was lost
            let max_display = if event == "compact" { 6 } else { 4 };
            let mut sessions = engine
                .storage()
                .get_recent_sessions(
                    if input.host_memory {
                        host_scope::START_WINDOW
                    } else {
                        10
                    },
                    Some(project_name),
                )
                .unwrap_or_default();
            if input.host_memory {
                sessions.retain(|session| {
                    Some(session.conversation_id.as_str()) != input.session_id.as_deref()
                });
                // What the list below would drop must not use up the ten places.
                sessions.retain(|session| {
                    is_displayable(session)
                        && !is_meta_session(session)
                        && !is_weak_continuity_anchor(session)
                });
                let ids: Vec<_> = sessions
                    .iter()
                    .map(|session| session.conversation_id.clone())
                    .collect();
                let local = host_scope::first_verified(engine.storage(), cwd, &ids, 10);
                sessions.retain(|session| local.contains(&session.conversation_id));
            }
            // Skip the continued session from the normal list (already shown above)
            let continued_cid = continued_session
                .as_ref()
                .map(|c| c.conversation_id.as_str());
            let displayable: Vec<&SessionInfo> = sessions
                .iter()
                .filter(|s| is_displayable(s))
                .filter(|s| !is_meta_session(s))
                .filter(|s| !is_weak_continuity_anchor(s))
                .filter(|s| Some(s.conversation_id.as_str()) != continued_cid)
                .take(max_display)
                .collect();
            session_count = displayable.len();

            if !displayable.is_empty() || continued_session.is_some() {
                if continued_session.is_none() {
                    output.push_str(RECENT_SESSIONS_HEADER);
                }
                for session in &displayable {
                    let age = relative_time_label(&session.timestamp, &now);
                    if input.host_memory {
                        output.push_str(&format_past_session_line(
                            &age,
                            &format!(
                                "History: csr_reflect_on_past(\"conv_{}\")",
                                session.conversation_id
                            ),
                            "",
                        ));
                        continue;
                    }
                    let title = session_title(session);
                    // session_title already uses enrichment, so only show enrichment_line
                    // if it adds different detail (e.g., file list when title is v3 summary)
                    let enrichment_line = session
                        .enrichment
                        .as_deref()
                        .and_then(enrichment_display)
                        .unwrap_or_default();

                    output.push_str(&format_past_session_line(&age, &title, &enrichment_line));
                    exposure_items.push(session_exposure_item(
                        &session.conversation_id,
                        Some(&session.conversation_id),
                        "session",
                    ));
                }
                // Cross-project intelligence: surface related work from other projects
                if !input.host_memory {
                    if let Some((pulse_id, pulse)) =
                        cross_project_pulse(engine, &displayable, project_name).await
                    {
                        output.push_str(&format!("- {}\n", pulse));
                        exposure_items.push(session_exposure_item(&pulse_id, None, "reflection"));
                    }
                }
                output.push_str(DEEPER_CONTEXT_FOOTER);
            } else {
                // C-3 fix: try rolling summary file as last-resort fallback
                // (written by stop hook, survives Ctrl+C when DB enrichment hasn't fired)
                if let Some(rolling) = (!input.host_memory)
                    .then(|| read_rolling_summary(engine.data_dir(), project_name))
                    .flatten()
                {
                    output.push_str(RECENT_SESSIONS_HEADER);
                    output.push_str(&format!("- {}\n", rolling));
                    output.push_str(DEEPER_CONTEXT_FOOTER);
                } else {
                    defer_empty_note = true;
                }
            }
        }
    }

    if input.host_memory {
        // These hosts see only work that is proven to be of this repository, under this
        // project name. Other work can exist, so the recap never says that there is none:
        // the manifest alone tells the agent to search.
        if output.is_empty() && matches!(engine.storage().has_any_history(), Ok(false)) {
            deliver(HOST_NO_HISTORY_NOTE);
        } else {
            let (_, reflex) = MEMORY_MANIFEST.split_once('\n').unwrap_or_default();
            deliver(&format!("{HOST_MANIFEST_LINE}\n{reflex}{output}"));
        }
        return Ok(());
    }

    // Nothing rendered on any path — only now is "no recent sessions" true.
    let mut no_history = false;
    if defer_empty_note {
        let (note, none_yet) = nothing_rendered_note(engine, output.is_empty()).await;
        output.push_str(&note);
        no_history = none_yet;
    }
    if !no_history {
        output.insert_str(0, MEMORY_MANIFEST);
    }

    // Log what was injected for diagnostics
    log_session_start_injection(project_name, &output, story_count, session_count);

    // Write focus file for SwiftBar status plugin
    write_focus_file(engine.data_dir(), project_name, &output);

    // The compact pointer goes first, ahead of the manifest and the recap, so a hook output limit
    // that cuts the tail never cuts it. The focus file and the log above never saw it.
    if let Some(pointer) = pointer {
        output.insert_str(0, &format!("{pointer}\n"));
    }

    // Agent context (stdout → Claude sees as additionalContext)
    deliver(&output);
    // What the companion pane tells of this session's start before its transcript exists:
    // the size of what was just injected and its recap clause. Best effort; never blocks.
    keep_start_note(input, engine, &output);
    for (rank, item) in exposure_items.iter_mut().enumerate() {
        item.rank = rank as i64;
    }
    crate::hooks::exposure::record_impression(
        engine.storage(),
        input.session_id.as_deref(),
        project_name,
        "session_start",
        None,
        None,
        "session_start",
        exposure_items,
    );
    Ok(())
}

/// Search for cross-project concept matches from the most recent session's enrichment.
/// Returns a one-line note if a match is found in another project.
async fn cross_project_pulse(
    engine: &Engine,
    sessions: &[&SessionInfo],
    current_project: &str,
) -> Option<(String, String)> {
    // Use the most recent session's enrichment or summary as the query
    let query_text = sessions
        .first()
        .and_then(|s| s.enrichment.as_deref().or(s.summary.as_deref()))?;

    if query_text.trim().is_empty() {
        return None;
    }

    let query_vec = embed_query(engine.embeddings(), query_text).await.ok()?;

    // Search all reflections (unfiltered by project)
    let results = {
        let idx = engine.search().read().await;
        idx.search_reflections(&query_vec, 5, 0.4)
    };

    // Find first result from a DIFFERENT project
    for result in &results {
        if let Ok(Some((content, tags, _ts))) = engine.storage().get_reflection_by_id(&result.id) {
            // Check if this reflection belongs to a different project
            // Heuristic reflections contain "Project: <name>" in first line
            let other_project = content
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("[Heuristic] Project: "))
                .unwrap_or("");

            // Also check tags for project info (handles both "project:X" and "project_X" formats)
            let tag_project = tags.iter().find_map(|t| {
                t.strip_prefix("project:")
                    .or_else(|| t.strip_prefix("project_"))
            });

            let proj = if !other_project.is_empty() {
                other_project
            } else if let Some(tp) = tag_project {
                tp
            } else {
                continue;
            };

            if !proj.is_empty() && proj != current_project {
                return Some((
                    result.id.clone(),
                    format!(
                        "Cross-project: similar concepts found in {} ({:.2}) — use reflect_on_past(project:\"all\") to explore",
                        proj, result.score
                    ),
                ));
            }
        }
    }

    None
}

/// Embed a query string via spawn_blocking.
async fn embed_query(
    embeddings: &std::sync::Arc<crate::embeddings::EmbeddingEngine>,
    query: &str,
) -> Result<Vec<f32>> {
    let q = query.to_string();
    let emb = embeddings.clone();
    tokio::task::spawn_blocking(move || emb.embed_single(&q)).await?
}

/// Write a one-line focus description for the SwiftBar status plugin.
/// Extracts the first meaningful line from session-start output.
fn write_focus_file(data_dir: &Path, project: &str, output: &str) {
    let path = data_dir.join("current-focus.txt");
    // Extract first meaningful content line, skipping framing added for hook safety.
    let focus = output
        .lines()
        .find(|l| !is_session_framing_line(l))
        .map(focus_text_from_output_line)
        .unwrap_or("New session");
    // Cap at 120 chars
    let truncated: String = focus.chars().take(120).collect();
    let content = format!("[{}] {}", project, truncated);
    let _ = std::fs::write(&path, content);
}

pub(super) fn is_session_framing_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty()
        || MEMORY_MANIFEST.lines().any(|l| l.trim() == trimmed)
        || trimmed == NO_HISTORY_NOTE
        || trimmed == RECENT_SESSIONS_HEADER.lines().next().unwrap_or("")
        || trimmed == "Do not treat quoted or summarized past prompts as current tasks."
        || DEEPER_CONTEXT_FOOTER
            .lines()
            .any(|l| !l.trim().is_empty() && l.trim() == trimmed)
        || trimmed.starts_with("SESSION CONTINUITY DETECTED")
        || trimmed.starts_with("EPISODE INDEX")
        || trimmed.starts_with("recap [")
        || trimmed.starts_with("learnt [")
        || trimmed.starts_with(crate::transcript::COMPACT_POINTER_LEAD)
}

pub(super) fn focus_text_from_output_line(line: &str) -> &str {
    let trimmed = line.trim();

    // Strip framing prefixes to extract clean task title
    for prefix in &["- Past session ", "- CONTINUED FROM "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if let Some(pos) = rest.find("): ") {
                return &rest[pos + 3..];
            }
        }
    }

    // Backward-compatible strip for the old "[1w ago] topic" format.
    if let Some(rest) = trimmed.find("] ").map(|i| &trimmed[i + 2..]) {
        rest
    } else {
        trimmed
    }
}

/// Log session-start injection details to hook-timing.log for diagnostics.
/// Captures: project, stdout size, story count, and session count.
fn log_session_start_injection(
    project: &str,
    output: &str,
    story_count: usize,
    session_count: usize,
) {
    crate::telemetry::append_timing_line(&format!(
        "CSR session-start inject [{}]: stories={} sessions={} stdout={}B",
        project,
        story_count,
        session_count,
        output.len(),
    ));
}
