//! Read-only prior-session recall, using the same evidence composer as SessionStart.
use crate::{
    hooks::{
        recap::{self, RecapFeeds},
        session_start,
    },
    storage::Storage,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RepoRecap {
    pub session: String,
    pub at: f64,
    pub age: String,
    pub text: String,
    #[serde(default)]
    pub history: Vec<RepoSessionSummary>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RepoSessionSummary {
    pub session: String,
    pub at: f64,
    pub age: String,
    pub intent: String,
    pub outcome: String,
}

pub(super) fn age_label(seconds: f64) -> String {
    if seconds < 60. {
        "just now".into()
    } else if seconds < 3600. {
        format!("{}m ago", (seconds / 60.).floor() as u64)
    } else if seconds < 86400. {
        format!("{}h ago", (seconds / 3600.).floor() as u64)
    } else {
        format!("{}d ago", (seconds / 86400.).floor() as u64)
    }
}

const UNAVAILABLE: &str = "No recap was saved for this session.";

struct Prior {
    session: String,
    at: f64,
    prompt: Option<String>,
}

pub(super) fn load(storage: &Storage, project: &str, sid: &str, now: f64) -> Option<RepoRecap> {
    let episodes = session_start::recent_project_episodes(storage, project, 50);
    let mut priors = registry_priors(storage, project, sid, now);
    for (episode, _) in &episodes {
        if episode.session_id == sid || episode.project != project {
            continue;
        }
        // An invalid/future registry identity cannot be resurrected by an older
        // episode timestamp. The registry's project is only the folder's own name, so a
        // session started in a subfolder ("csr-engine") still belongs to this repo.
        let registry_last = storage
            .with_connection(|con| {
                use rusqlite::OptionalExtension;
                Ok(con
                    .query_row(
                        "SELECT last_ts FROM session_registry WHERE session_id=?1",
                        [&episode.session_id],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()?)
            })
            .ok()
            .flatten()
            .flatten();
        if registry_last
            .as_deref()
            .is_some_and(|ts| parse_timestamp(ts).is_none_or(|at| at > now))
        {
            continue;
        }
        let Some(at) = parse_timestamp(&episode.timestamp).filter(|at| *at <= now) else {
            continue;
        };
        if !priors
            .iter()
            .any(|prior| prior.session == episode.session_id)
        {
            priors.push(Prior {
                session: episode.session_id.clone(),
                at,
                prompt: None,
            });
        }
    }
    priors.sort_by(|a, b| {
        b.at.total_cmp(&a.at)
            .then_with(|| a.session.cmp(&b.session))
    });
    // Bound cold-path ledger hydration after human/identity/time filtering.
    priors.truncate(50);
    let mut entries = priors.into_iter().map(|prior| {
        // Match by identity, never by the position of an episode in the recent list.
        let episode = episodes
            .iter()
            .find(|(ep, _)| {
                ep.session_id == prior.session
                    && ep.project == project
                    && parse_timestamp(&ep.timestamp).is_some_and(|at| at <= now)
            })
            .map(|(ep, _)| ep);
        session_recap(storage, project, prior, episode, now)
    });
    let (primary, text) = entries.next()?;
    // A session CSR knows nothing about is noise in the list, not history.
    let history = entries
        .map(|(summary, _)| summary)
        .filter(|summary| summary.intent != UNAVAILABLE && !is_chatter(&summary.intent))
        .collect();
    Some(RepoRecap {
        session: primary.session,
        at: primary.at,
        age: primary.age,
        text,
        history,
    })
}

/// A prompt that says nothing about the work: a slash command ("/model") or a word or two
/// ("please proceed", "0c").
fn is_chatter(intent: &str) -> bool {
    let Some(prompt) = intent.strip_prefix("you asked: ") else {
        return false;
    };
    let prompt = prompt.trim();
    // A paste placeholder ("[Pasted text #1 +45 lines]") is not words the person wrote.
    let words = prompt
        .split('[')
        .map(|part| part.split_once(']').map_or(part, |(_, rest)| rest))
        .flat_map(str::split_whitespace)
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .count();
    prompt.starts_with('/') || words < 3
}

fn parse_timestamp(timestamp: &str) -> Option<f64> {
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .map(|at| at.timestamp() as f64)
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S%.f")
                .map(|at| at.and_utc().timestamp() as f64)
        })
        .ok()
}

fn registry_priors(storage: &Storage, project: &str, sid: &str, now: f64) -> Vec<Prior> {
    let rows = storage.with_connection(|con| {
        let mut statement = con.prepare("SELECT session_id,last_ts,first_prompt FROM session_registry WHERE project=?1 AND session_id!=?2 AND last_ts IS NOT NULL ORDER BY julianday(last_ts) DESC,session_id")?;
        let rows = statement.query_map(rusqlite::params![project,sid], |row| {
            Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,Option<String>>(2)?))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }).unwrap_or_default();
    let ids = rows.iter().map(|(id, _, _)| id.clone()).collect::<Vec<_>>();
    let headless = storage.headless_conversation_ids(&ids).unwrap_or_default();
    rows.into_iter()
        .filter(|(id, _, _)| !headless.contains(id))
        .filter_map(|(session, ts, prompt)| {
            let at = parse_timestamp(&ts).filter(|at| *at <= now)?;
            Some(Prior {
                session,
                at,
                prompt,
            })
        })
        .collect()
}

fn clean_prompt(prompt: &str) -> Option<String> {
    // A pasted status page, log or JSON body is not what anyone asked: never "you asked: …".
    if crate::import::contamination::has_csr_text(prompt) || super::paste::is_paste(prompt) {
        return None;
    }
    crate::extraction::provenance::extractable(prompt).and_then(|p| recap::clean_intent(&p))
}

fn fact_intent(fact: &recap::SettledFact) -> Option<String> {
    let claim = fact.claim.split_whitespace().collect::<Vec<_>>().join(" ");
    (!fact.receipt.trim().is_empty()
        && claim.chars().any(char::is_alphanumeric)
        && !crate::import::contamination::has_csr_text(&claim))
    .then_some(claim)
}

fn clean_next(text: &str) -> Option<String> {
    let mut text = text.trim_start();
    let lower = text.to_ascii_lowercase();
    for prefix in ["next steps:", "next step:", "next:"] {
        if lower.starts_with(prefix) {
            text = text[prefix.len()..].trim_start();
            break;
        }
    }
    clean_prompt(text).filter(|text| {
        !matches!(
            text.trim()
                .trim_matches(|c: char| c.is_ascii_punctuation())
                .to_ascii_lowercase()
                .as_str(),
            "none" | "nothing" | "n/a" | "no next step" | "no next steps"
        )
    })
}

fn empty_episode(project: &str, prior: &Prior) -> crate::hooks::stop::Episode {
    // Identity-only shell: no request, conclusion, or outcome is invented.
    serde_json::from_value(serde_json::json!({
        "schema":"session_episode/v2", "session_id":prior.session,"project":project,
        "timestamp":"", "request":"", "investigated":[],"completed":"",
        "next_steps":null,"blockers":null,"outcome":"unknown","error_signatures":[],
        "tools_used":[],"files_modified":[],"message_count":0,"duration_minutes":0,
        "recap_evidence_version":1
    }))
    .expect("identity-only episode schema")
}

const SESSION_OPEN_SQL: &str = "SELECT claim,evidence,status,source FROM (
    SELECT COALESCE(r.claim,'') AS claim,r.evidence AS evidence,r.status AS status,
           r.source AS source,r.id AS rid
    FROM chunks c INDEXED BY idx_chunks_conversation
    JOIN resolution_ledger r ON r.chunk_id=c.id
    WHERE c.conversation_id=?2 AND c.project_name=?1
      AND r.status IN ('still_open','regressed') AND r.source='user_confirmed'
      AND NOT EXISTS (SELECT 1 FROM resolution_ledger latest WHERE latest.chunk_id=r.chunk_id
          AND latest.source='user_confirmed' AND latest.id>r.id)
    UNION
    SELECT COALESCE(r.claim,''),r.evidence,r.status,r.source,r.id
    FROM chunk_provenance p INDEXED BY idx_chunk_provenance_source_conv
    JOIN chunks c ON c.id=p.chunk_id
    JOIN resolution_ledger r ON r.chunk_id=c.id
    WHERE p.source_conv_id=?2 AND c.project_name=?1
      AND r.status IN ('still_open','regressed') AND r.source='user_confirmed'
      AND NOT EXISTS (SELECT 1 FROM resolution_ledger latest WHERE latest.chunk_id=r.chunk_id
          AND latest.source='user_confirmed' AND latest.id>r.id)
) ORDER BY rid DESC LIMIT 5";

fn session_open_feeds(storage: &Storage, project: &str, sid: &str) -> Vec<recap::SettledFact> {
    // SessionStart's open feed is project-wide. Historical cards must instead
    // credit only this transcript and its recorded sidechains.
    storage
        .with_connection(|con| {
            let mut statement = con.prepare(SESSION_OPEN_SQL)?;
            let rows = statement
                .query_map(rusqlite::params![project, sid], |row| {
                    Ok(recap::SettledFact {
                        claim: row.get(0)?,
                        receipt: row.get(1)?,
                        status: row.get(2)?,
                        source: row.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap_or_default()
}

fn session_recap(
    storage: &Storage,
    project: &str,
    prior: Prior,
    episode: Option<&crate::hooks::stop::Episode>,
    now: f64,
) -> (RepoSessionSummary, String) {
    let age = age_label((now - prior.at).max(0.));
    let mut ep = episode
        .cloned()
        .unwrap_or_else(|| empty_episode(project, &prior));
    let (settled, project_open) = storage
        .recap_ledger_feeds(project, &prior.session)
        .unwrap_or_default();
    // Empty is conclusive; a nonempty capped project feed cannot tell whether
    // this session has additional facts outside those five, so always scope it.
    let still_open = if project_open.is_empty() {
        vec![]
    } else {
        session_open_feeds(storage, project, &prior.session)
    };
    let feeds = RecapFeeds {
        settled,
        still_open,
        retired_while_away: vec![],
        corrections: vec![],
        open_proposals: 0,
        native_warn: None,
        top_dream: None,
    };
    // A legacy request is the raw FIRST prompt, not an evidenced session intent.
    // Only a measured anchor may lead the recap while other evidence exists.
    let anchor = ep
        .recap_evidence_version
        .and_then(|_| recap::recap_intent(&ep))
        .filter(|anchor| !super::paste::is_paste(anchor));
    let displayed = recap::displayed_receipts(&ep.completions);
    let completed = !displayed.is_empty();
    let settled_intent = feeds.settled.iter().find(|f| fact_intent(f).is_some());
    let open_intent = feeds.still_open.iter().find(|f| fact_intent(f).is_some());
    let done = completed || settled_intent.is_some();
    let next = ep.next_steps.as_deref().and_then(clean_next);
    let blocker = ep.blockers.as_deref().and_then(clean_prompt);
    let open = open_intent.is_some()
        || next.is_some()
        || blocker.is_some()
        || ep
            .todos
            .iter()
            .any(|todo| todo.status != "completed" && clean_next(&todo.content).is_some());
    let fallback = (!done && !open)
        .then(|| {
            anchor
                .clone()
                .or_else(|| prior.prompt.as_deref().and_then(clean_prompt))
                .or_else(|| episode.and_then(|ep| clean_prompt(&ep.request)))
        })
        .flatten()
        .map(|p| format!("you asked: {p}"));
    let intent = fallback
        .clone()
        .or_else(|| anchor.clone())
        .or_else(|| displayed.first().map(|(_, text)| text.clone()))
        .or_else(|| settled_intent.and_then(fact_intent))
        .or_else(|| open_intent.and_then(fact_intent))
        .or_else(|| next.clone())
        .or_else(|| blocker.clone())
        .unwrap_or_else(|| UNAVAILABLE.into());
    ep.recap_evidence_version = Some(1);
    ep.anchor_request = fallback.or(anchor);
    // The composer deliberately requires an intent/completion before its ledger
    // clauses. An internal scaffold permits ledger-only sessions without
    // misrepresenting a resolved claim as a task completion. It never appears
    // in the returned text; the composer still gates and budgets every fact.
    let scaffold = ep.anchor_request.is_none() && !completed && (done || open);
    if scaffold {
        ep.anchor_request = Some("Session evidence".into());
    }
    let text = recap::compose_recap(&ep, &feeds, &age)
        .map(|text| {
            let prefix = format!("recap [{age}]: ");
            let body = text.strip_prefix(&prefix).unwrap_or(&text);
            let body = if scaffold {
                body.strip_prefix("Session evidence.").unwrap_or(body)
            } else {
                body
            };
            body.replace(crate::extraction::provenance::RECAP_SENTINEL, "")
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| UNAVAILABLE.into());
    (
        RepoSessionSummary {
            session: prior.session,
            at: prior.at,
            age,
            intent,
            outcome: if done {
                "done"
            } else if open {
                "open"
            } else {
                "unknown"
            }
            .into(),
        },
        text,
    )
}
