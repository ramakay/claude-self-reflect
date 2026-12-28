//! Opt-in development trial of joint thread and passage selection.
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use super::{
    answer_weights::WEIGHTS, fast8, joint_core7, rep8, tool_evidence, EnrichedResult, Storage,
};
use crate::storage::role_lookup8::{self, ChunkRole};

const HEAD: usize = 5;

pub(super) fn enabled() -> bool {
    std::env::var("CSR_DEV_THREAD_ANSWER").as_deref() == Ok("1")
}

#[derive(Clone, Copy)]
struct Role {
    label: &'static str,
    eligibility: u8,
}

const UNKNOWN: Role = Role {
    label: "unknown",
    eligibility: 0,
};

fn fixture_role(label: &str, eligibility: u8) -> Option<Role> {
    let label = match label {
        "assistant" => "assistant",
        "mixed" => "mixed",
        "user" => "user",
        "tool" => "tool",
        "unknown" => "unknown",
        _ => return None,
    };
    match (label, eligibility) {
        (_, 0) | ("mixed" | "user" | "tool" | "unknown", 1) | ("assistant" | "mixed", 2) => {
            Some(Role { label, eligibility })
        }
        _ => None,
    }
}

struct Fixture {
    path: PathBuf,
    roles: Option<HashMap<String, Role>>,
}

fn read_fixture(path: PathBuf) -> Fixture {
    let roles = (|| {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(&path).ok()?;
        let digest: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if digest != "312ec91a765cea2acf9874da2f5dcf242dbf971f6930393d7701af6b2b1b816c" {
            return None;
        }
        let rows: HashMap<String, (String, u8)> = serde_json::from_slice(&bytes).ok()?;
        if rows.len() != 67159 {
            return None;
        }
        rows.into_iter()
            .map(|(id, (label, eligibility))| Some((id, fixture_role(&label, eligibility)?)))
            .collect()
    })();
    Fixture { path, roles }
}

fn read_roles(storage: &Storage, ids: &HashSet<&str>) -> Option<HashMap<String, Role>> {
    // The fixture is used only in this test-compiled, explicitly opted-in
    // path. Bind its cache to one path for the life of the trial process.
    if let Some(path) = std::env::var_os("CSR_DEV_ROLES_9") {
        static FIXTURE: OnceLock<Fixture> = OnceLock::new();
        let path = PathBuf::from(path);
        let fixture = FIXTURE.get_or_init(|| read_fixture(path.clone()));
        if fixture.path != path {
            return None;
        }
        let roles = fixture.roles.as_ref()?;
        return Some(
            ids.iter()
                .filter_map(|&id| Some((id.to_owned(), *roles.get(id)?)))
                .collect(),
        );
    }
    Some(
        role_lookup8::read_roles(storage, ids)
            .ok()?
            .into_iter()
            .map(|(id, evidence)| {
                let label = match evidence.role() {
                    ChunkRole::Assistant => "assistant",
                    ChunkRole::User => "user",
                    ChunkRole::Tool => "tool",
                    ChunkRole::Unknown => "unknown",
                    ChunkRole::Mixed => "mixed",
                };
                let eligibility = if evidence.has_assistant() {
                    2
                } else if label == "unknown" {
                    0
                } else {
                    1
                };
                (id, Role { label, eligibility })
            })
            .collect(),
    )
}

fn ranks(ids: &[String]) -> HashMap<&str, usize> {
    ids.iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i + 1))
        .collect()
}

fn has_exact(content: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    let text = content.to_lowercase();
    terms
        .iter()
        .any(|term| !term.is_empty() && text.contains(term.as_str()))
}

/// Keep quoted query literals even if the caller supplied no exact hints.
fn quoted_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’'), ('`', '`')] {
        let mut start = None;
        for (i, mark) in query.match_indices([open, close]) {
            let previous = query[..i].chars().next_back();
            let following = query[i + mark.len()..].chars().next();
            let mark = mark.chars().next().unwrap();
            let previous_word = previous.is_some_and(char::is_alphanumeric);
            let following_word = following.is_some_and(char::is_alphanumeric);
            // Skip apostrophes within words, and do not open a quote at a
            // possessive apostrophe immediately following a word.
            if matches!(mark, '\'' | '’') && previous_word && following_word {
                continue;
            }
            // Markdown may quote a literal with a run of backticks.
            if mark == '`' && previous == Some('`') {
                continue;
            }
            if let Some(from) = start {
                if mark == close {
                    let span = &query[from..i];
                    let span = if open == '`' {
                        span.trim_start_matches('`')
                    } else {
                        span
                    };
                    let span = span.trim();
                    if !span.is_empty() {
                        terms.push(span.to_lowercase());
                    }
                    start = None;
                }
            } else if mark == open && !(open == '\'' && previous_word) {
                start = Some(i + mark.len_utf8());
            }
        }
    }
    terms
}

/// An isolated, short user question can be replaced by its answer. User
/// statements, directions, context and uncertain question forms stay pinned.
fn question_only(body: &str) -> bool {
    let body = body.trim();
    let Some(sentence) = body.strip_suffix('?') else {
        return false;
    };
    if sentence.chars().count() > 160
        || sentence.chars().any(|c| {
            matches!(
                c,
                '\n' | '\r' | '?' | '!' | '.' | ':' | ';' | ',' | '"' | '“' | '”' | '`'
            )
        })
        || !quoted_terms(sentence).is_empty()
    {
        return false;
    }
    let mut words = sentence.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    matches!(
        first.to_ascii_lowercase().as_str(),
        "what"
            | "which"
            | "who"
            | "whom"
            | "whose"
            | "when"
            | "where"
            | "why"
            | "how"
            | "is"
            | "are"
            | "was"
            | "were"
            | "am"
            | "do"
            | "does"
            | "did"
            | "can"
            | "could"
            | "will"
            | "would"
            | "should"
            | "have"
            | "has"
            | "had"
            | "may"
    ) && (1..20).contains(&words.count())
}

fn role_pins_head(role: Role, body: &str) -> bool {
    matches!(role.label, "tool" | "mixed") || (role.label == "user" && !question_only(body))
}

fn receipt_pins_head(query: &str, role: Role, body: &str, terms: &[String]) -> bool {
    role_pins_head(role, body) || has_exact(body, terms) || tool_evidence::preserve(query, body)
}

/// Restore pinned rows to their original slots, since joint selection puts
/// every protected row ahead of its scored rows. Top two threads stay first.
fn original_slots(
    choices: &[joint_core7::Candidate<'_>],
    selected: &[usize],
) -> Option<Vec<usize>> {
    let fixed = |i: usize| i < HEAD && (i < 2 || choices[i].literal);
    let mut free = selected.iter().copied().filter(|&i| !fixed(i));
    let page: Option<Vec<_>> = (0..HEAD)
        .map(|i| if fixed(i) { Some(i) } else { free.next() })
        .collect();
    if free.next().is_some() {
        return None;
    }
    page
}

pub(super) struct StageRanks<'a> {
    pub rerank: &'a [String],
    pub hnsw_fetch: &'a [String],
    pub ce_rerank: &'a [String],
}

/// Apply to the native pre-settlement representatives atomically. Every
/// candidate comes from the existing grouped passage probe. On an ambiguous
/// thread binding, missing rows, or invalid feature input, retain the page.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    storage: &Storage,
    query: &str,
    variants: &[String],
    exact_terms: &[String],
    stage_ranks: StageRanks<'_>,
    alternatives: &[String],
    picked: &mut Vec<String>,
    rows: &HashMap<&str, &EnrichedResult>,
    keys: &HashMap<String, String>,
    allowed: &HashSet<&str>,
    ce_scores: &mut HashMap<String, f32>,
) -> Option<()> {
    if picked.len() < HEAD || stage_ranks.ce_rerank.is_empty() {
        return None;
    }

    // Match both identifiers for every alternative: a shared session key
    // cannot authorize substitution across concrete conversations or forks.
    let mut originals = HashMap::new();
    let mut threads = HashMap::new();
    for (i, id) in picked.iter().enumerate() {
        let row = rows.get(id.as_str())?;
        let key = keys.get(id.as_str())?.as_str();
        let conv = row.chunk.conversation_id.as_str();
        if key.is_empty()
            || conv.is_empty()
            || originals.insert(key, (conv, id.as_str())).is_some()
            || threads.insert(conv, i).is_some()
        {
            return None;
        }
    }
    let binding = |id: &str| -> Option<(&str, usize)> {
        let row = rows.get(id)?;
        let key = keys.get(id)?.as_str();
        let conv = row.chunk.conversation_id.as_str();
        if originals.get(key)?.0 != conv {
            return None;
        }
        Some((key, *threads.get(conv)?))
    };
    let usable = |id: &str| {
        allowed.contains(id)
            && rows.get(id).is_some_and(|row| {
                !row.chunk.is_sidechain && !row.chunk.conversation_id.starts_with("plan:")
            })
    };
    let receipt_ids = picked[..HEAD]
        .iter()
        .chain(alternatives.iter().filter(|id| usable(id)))
        .map(String::as_str)
        .collect();
    let roles = read_roles(storage, &receipt_ids)?;
    let role_for = |id: &str| roles.get(id).copied().unwrap_or(UNKNOWN);
    let eligible = |id: &str| {
        if usable(id) {
            role_for(id).eligibility
        } else {
            0
        }
    };

    let mut pool = Vec::new();
    let mut seen = HashSet::new();
    for id in picked[..HEAD]
        .iter()
        .chain(alternatives.iter().filter(|id| eligible(id) > 0))
    {
        if !seen.insert(id.as_str()) {
            continue;
        }
        binding(id)?;
        pool.push(id.as_str());
    }
    if pool.len() < HEAD {
        return None;
    }
    let stage_maps = [
        ranks(stage_ranks.rerank),
        ranks(stage_ranks.hnsw_fetch),
        ranks(stage_ranks.ce_rerank),
        ranks(alternatives),
        ranks(picked),
    ];
    let inputs: Option<Vec<_>> = pool
        .iter()
        .map(|&id| {
            let row = rows.get(id)?;
            Some(fast8::Input {
                text: &row.chunk.content,
                thread: binding(id)?.1,
                role: role_for(id).label,
                ranks: std::array::from_fn(|n| stage_maps[n].get(id).copied().unwrap_or(0)),
            })
        })
        .collect();
    let inputs = inputs?;
    let variants: Vec<_> = variants.iter().map(String::as_str).collect();
    let features = fast8::features(query, &variants, &inputs);
    let mut receipt_terms = exact_terms.to_vec();
    receipt_terms.extend(quoted_terms(query));
    let choices: Vec<_> = features
        .iter()
        .enumerate()
        .map(|(i, (f, literal))| {
            let scope = eligible(pool[i]);
            joint_core7::Candidate {
                thread: inputs[i].thread,
                features: f,
                may_promote: scope == 2,
                literal: *literal
                    || scope == 0
                    || (i < HEAD
                        && receipt_pins_head(
                            query,
                            role_for(pool[i]),
                            inputs[i].text,
                            &receipt_terms,
                        )),
            }
        })
        .collect();
    let selection = joint_core7::select(&choices, &WEIGHTS, HEAD)?;
    let mut page = original_slots(&choices, &selection)?;
    rep8::refine(&choices, &WEIGHTS, &mut page, |i| {
        tool_evidence::preserve(query, inputs[i].text)
    })?;

    let mut selected_keys = HashSet::new();
    let mut replacement_scores = Vec::new();
    let mut updated = Vec::with_capacity(picked.len());
    for (slot, index) in page.into_iter().enumerate() {
        let &id = pool.get(index)?;
        let (key, thread) = binding(id)?;
        if (index >= HEAD && eligible(id) != 2)
            || (slot < 2 && thread != slot)
            || (choices[slot].literal && id != picked[slot].as_str())
            || !selected_keys.insert(key)
        {
            return None;
        }
        if originals.get(key)?.1 != id {
            replacement_scores.push(key.to_owned());
        }
        updated.push(id.to_owned());
    }
    // Keep all displaced and untouched original sessions in their original
    // relative order. A newly selected tail session occurs only in the head.
    for id in picked.iter() {
        let key = keys.get(id)?.as_str();
        if selected_keys.insert(key) {
            updated.push(id.clone());
        }
    }
    if updated.len() != picked.len() {
        return None;
    }
    drop(selected_keys);
    for key in replacement_scores {
        ce_scores.remove(&key);
    }
    *picked = updated;
    Some(())
}

#[cfg(test)]
#[path = "thread_answer_tests.rs"]
mod tests;
