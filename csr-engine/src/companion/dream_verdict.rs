//! Pure verdict classification helpers, verbatim-quote guard, answer-row formatting, and
//! refuted-premise storage (`<keep>/refuted-premises.json`).
//!
//! No model calls live in this module: callers (such as Stop-hook verdict runners) build a
//! prompt with [`prompt_for`], run a reader, parse with [`parse_verdict`], and persist through
//! [`record`].

use super::{
    dreams,
    paths::{self, Paths},
    private, recall,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Maximum Unicode character length kept for a verbatim `words` quote.
pub const MAX_WORDS_CHARS: usize = 300;
/// Maximum number of refuted premises retained per scope and shown in the brief.
pub const REFUTED_CAP: usize = 10;
/// Refuted premises older than 30 days drop out.
pub const REFUTED_TTL_SECS: f64 = 30. * 86_400.;
/// Storage filename inside the companion keep directory (`<keep>/refuted-premises.json`).
pub const REFUTED_FILE: &str = "refuted-premises.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictLabel {
    Built,
    Queued,
    Partial,
    Rejected,
    Answered,
    Unclear,
}

impl VerdictLabel {
    pub const ALL: [Self; 6] = [
        Self::Built,
        Self::Queued,
        Self::Partial,
        Self::Rejected,
        Self::Answered,
        Self::Unclear,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Built => "built",
            Self::Queued => "queued",
            Self::Partial => "partial",
            Self::Rejected => "rejected",
            Self::Answered => "answered",
            Self::Unclear => "unclear",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "built" => Some(Self::Built),
            "queued" => Some(Self::Queued),
            "partial" => Some(Self::Partial),
            "rejected" => Some(Self::Rejected),
            "answered" => Some(Self::Answered),
            "unclear" => Some(Self::Unclear),
            _ => None,
        }
    }

    pub fn is_adopted(self) -> bool {
        matches!(self, Self::Built | Self::Queued | Self::Partial)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictBy {
    Claude,
    Codex,
    Agy,
}

impl VerdictBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" => Some(Self::Agy),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefutedFact {
    pub fact: String,
    pub source: String,
    pub date: String,
}

impl RefutedFact {
    fn cleaned(self) -> Option<Self> {
        let fact = self.fact.trim().to_owned();
        if fact.is_empty() {
            return None;
        }
        Some(Self {
            fact,
            source: self.source.trim().to_owned(),
            date: self.date.trim().to_owned(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub label: VerdictLabel,
    pub premise_wrong: bool,
    pub words: Option<String>,
    pub refuted_fact: Option<RefutedFact>,
}

/// One persisted entry in `<keep>/refuted-premises.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredPremise {
    pub fact: String,
    pub source: String,
    pub date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dream_id: Option<String>,
    #[serde(default)]
    pub at: f64,
}

impl StoredPremise {
    pub fn timestamp(&self) -> Option<f64> {
        if self.at > 0. && self.at.is_finite() {
            Some(self.at)
        } else {
            paths::epoch(&self.date).filter(|t| *t > 0. && t.is_finite())
        }
    }

    pub fn from_refuted_fact(
        fact: &RefutedFact,
        repo: Option<&str>,
        dream_id: Option<&str>,
        at: f64,
    ) -> Self {
        let date = if fact.date.trim().is_empty() && at > 0. && at.is_finite() {
            recall::date(at, "%Y-%m-%d")
        } else {
            fact.date.trim().to_owned()
        };
        Self {
            fact: fact.fact.trim().to_owned(),
            source: fact.source.trim().to_owned(),
            date,
            repo: repo
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            dream_id: dream_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            at,
        }
    }
}

/// Keep `words` only when it is a non-empty exact substring of `reply` and at most 300 characters.
pub fn guard_words(reply: &str, words: Option<&str>) -> Option<String> {
    let words = words?.trim();
    if words.is_empty() || words.chars().count() > MAX_WORDS_CHARS {
        return None;
    }
    reply.contains(words).then(|| words.to_owned())
}

/// Enforce [`guard_words`] and drop empty `refuted_fact` entries without altering `label` or
/// `premise_wrong` (so `premise_wrong` on `built` keeps its `refuted_fact`).
pub fn sanitize(verdict: Verdict, reply: &str) -> Verdict {
    Verdict {
        label: verdict.label,
        premise_wrong: verdict.premise_wrong,
        words: guard_words(reply, verdict.words.as_deref()),
        refuted_fact: verdict.refuted_fact.and_then(RefutedFact::cleaned),
    }
}

pub fn answer_name(by: VerdictBy, label: VerdictLabel) -> String {
    format!("{}_{}", by.as_str(), label.as_str())
}

pub fn parse_answer(answer: &str) -> Option<(VerdictBy, VerdictLabel)> {
    let (by, label) = answer.split_once('_')?;
    Some((VerdictBy::parse(by)?, VerdictLabel::parse(label)?))
}

pub fn is_verdict_answer(answer: &str) -> bool {
    parse_answer(answer).is_some()
}

pub fn is_adopted_verdict(answer: &str) -> bool {
    parse_answer(answer).is_some_and(|(_, label)| label.is_adopted())
}

pub fn is_rejected_verdict(answer: &str) -> bool {
    parse_answer(answer).is_some_and(|(_, label)| label == VerdictLabel::Rejected)
}

fn json_timestamp(at: f64) -> Value {
    if at.fract() == 0. && at.abs() < 9e15 {
        json!(at as i64)
    } else {
        json!(at)
    }
}

/// Build the `dreams.jsonl` answer row for a classified agent verdict.
/// Keeps `claude_<label>` for Claude rows and `<by>_<label>` for Codex / agy rows.
pub fn answer_row(dream_id: &str, by: VerdictBy, verdict: &Verdict, at: f64) -> Value {
    json!({
        "kind": "answer",
        "id": dream_id,
        "answer": answer_name(by, verdict.label),
        "by": by.as_str(),
        "label": verdict.label.as_str(),
        "premise_wrong": verdict.premise_wrong,
        "words": verdict.words,
        "refuted_fact": verdict.refuted_fact,
        "at": json_timestamp(at),
    })
}

/// Extract a structured verdict from either a `dreams.jsonl` answer row or an indexed dream row.
pub fn verdict_from_row(row: &Value) -> Option<(VerdictBy, Verdict)> {
    let answer = row["answer"].as_str().unwrap_or("");
    let parsed = parse_answer(answer);
    let by = row["by"]
        .as_str()
        .and_then(VerdictBy::parse)
        .or_else(|| parsed.map(|(b, _)| b))?;
    let label = row["label"]
        .as_str()
        .and_then(VerdictLabel::parse)
        .or_else(|| parsed.map(|(_, l)| l))?;
    let premise_wrong = row["premise_wrong"].as_bool().unwrap_or(false);
    let words = row["words"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let refuted_fact = if row["refuted_fact"].is_object() {
        serde_json::from_value::<RefutedFact>(row["refuted_fact"].clone())
            .ok()
            .and_then(RefutedFact::cleaned)
    } else {
        None
    };
    Some((
        by,
        Verdict {
            label,
            premise_wrong,
            words,
            refuted_fact,
        },
    ))
}

/// Build the verdict-classification prompt that a reader runs against a forwarded dream and the
/// agent's reply. Pure string assembly — never invokes a model.
pub fn prompt_for(dream_text: &str, reply: &str) -> String {
    format!(
        "<system-reminder>Classify how the main agent responded to a forwarded CSR dream.\n\
         - You have no tools. Answer in this single response with one JSON object and no other text or code fences.\n\
         - Never reproduce secrets, credentials, tokens, keys, or personal data.</system-reminder>\n\n\
         ## Labels\n\
         - built: the agent implemented or executed the dream's idea in this turn.\n\
         - queued: the agent accepted the idea and deferred/queued it for later.\n\
         - partial: the agent took part of the idea or adapted it with material changes.\n\
         - rejected: the agent declined or refuted the dream (already done, wrong premise, not applicable, or counterproductive).\n\
         - answered: the dream asked a factual/exploratory question and the agent answered it without work to build.\n\
         - unclear: the reply does not clearly address the dream.\n\n\
         ## Strict rules\n\
         1. words: copy ONE short exact verbatim substring from the Agent Reply (<= {MAX_WORDS_CHARS} chars) stating why/what happened, or null. NEVER paraphrase or invent words not present character-for-character in the Agent Reply.\n\
         2. premise_wrong and refuted_fact: evaluate on EVERY label, including built and partial (for example, when the agent built the goal only after refuting the dream's proposed mechanism or assumption).\n\
         3. When premise_wrong is true, set refuted_fact to {{\"fact\":\"<short refuted claim or corrected fact>\",\"source\":\"<dream id or file/tool cited in reply>\",\"date\":\"<YYYY-MM-DD>\"}}; otherwise null.\n\n\
         ## Output JSON schema\n\
         {{\"label\":\"built|queued|partial|rejected|answered|unclear\",\"premise_wrong\":false,\"words\":null,\"refuted_fact\":null}}\n\n\
         ## Dream\n\
         {dream_text}\n\n\
         ## Agent Reply\n\
         {reply}\n"
    )
}

#[derive(Deserialize)]
struct RawVerdict {
    label: String,
    #[serde(default)]
    premise_wrong: bool,
    #[serde(default)]
    words: Option<String>,
    #[serde(default)]
    refuted_fact: Option<RefutedFact>,
}

fn extract_json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    for (offset, ch) in text[start..].char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&text[start..start + offset + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse a reader's JSON reply into a sanitized [`Verdict`], enforcing [`guard_words`] against
/// `reply` and preserving `refuted_fact` across every label (including `built`).
pub fn parse_verdict(model_output: &str, reply: &str) -> Option<Verdict> {
    let json_text = extract_json_object(model_output)?;
    let raw: RawVerdict = serde_json::from_str(json_text).ok()?;
    let label = VerdictLabel::parse(&raw.label)?;
    let refuted_fact = raw.refuted_fact.and_then(RefutedFact::cleaned);
    let premise_wrong = raw.premise_wrong || refuted_fact.is_some();
    Some(sanitize(
        Verdict {
            label,
            premise_wrong,
            words: raw.words,
            refuted_fact,
        },
        reply,
    ))
}

/// Parse `<keep>/refuted-premises.json` (accepts JSON array, `{"premises":[...]}`, or JSONL).
pub fn parse_premises_str(raw: &str) -> Vec<StoredPremise> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Ok(list) = serde_json::from_str::<Vec<StoredPremise>>(trimmed) {
        return list;
    }
    if let Some(arr) = serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| v["premises"].as_array().cloned())
    {
        return arr
            .into_iter()
            .filter_map(|v| serde_json::from_value::<StoredPremise>(v).ok())
            .collect();
    }
    trimmed
        .lines()
        .filter_map(|line| serde_json::from_str::<StoredPremise>(line.trim()).ok())
        .collect()
}

/// Filter to entries matching `repo` (or global) within the 30-day TTL, deduplicated newest-first,
/// capped at [`REFUTED_CAP`] (10).
pub fn fresh_premises(premises: &[StoredPremise], repo: &str, now: f64) -> Vec<StoredPremise> {
    let mut kept: Vec<StoredPremise> = premises
        .iter()
        .filter(|p| !p.fact.trim().is_empty())
        .filter(|p| repo.is_empty() || p.repo.as_deref().is_none_or(|r| r.is_empty() || r == repo))
        .filter(|p| p.timestamp().is_some_and(|t| now - t <= REFUTED_TTL_SECS))
        .cloned()
        .collect();
    kept.sort_by(|a, b| {
        b.timestamp()
            .unwrap_or(0.)
            .total_cmp(&a.timestamp().unwrap_or(0.))
            .then_with(|| a.fact.cmp(&b.fact))
    });
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in kept {
        let key = item.fact.trim().to_ascii_lowercase();
        if seen.insert(key) {
            out.push(item);
            if out.len() >= REFUTED_CAP {
                break;
            }
        }
    }
    out
}

/// Load fresh refuted premises for `repo` (plus global entries) from `<keep>/refuted-premises.json`.
pub fn load_refuted_premises(paths: &Paths, repo: &str, now: f64) -> Vec<StoredPremise> {
    let raw = std::fs::read_to_string(paths.keep.join(REFUTED_FILE)).unwrap_or_default();
    fresh_premises(&parse_premises_str(&raw), repo, now)
}

/// Atomically persist pruned, deduplicated refuted premises under `<keep>/refuted-premises.json`
/// (capped at [`REFUTED_CAP`] per repo scope, dropping entries older than 30 days).
pub fn save_refuted_premises(
    paths: &Paths,
    premises: &[StoredPremise],
    now: f64,
) -> std::io::Result<()> {
    let mut valid: Vec<StoredPremise> = premises
        .iter()
        .filter(|p| !p.fact.trim().is_empty())
        .filter(|p| p.timestamp().is_some_and(|t| now - t <= REFUTED_TTL_SECS))
        .cloned()
        .collect();
    valid.sort_by(|a, b| {
        b.timestamp()
            .unwrap_or(0.)
            .total_cmp(&a.timestamp().unwrap_or(0.))
            .then_with(|| a.fact.cmp(&b.fact))
    });
    let mut seen = HashSet::new();
    let mut per_repo: HashMap<String, usize> = HashMap::new();
    let mut kept = Vec::new();
    for item in valid {
        let scope = item.repo.as_deref().unwrap_or("").to_owned();
        let key = (scope.clone(), item.fact.trim().to_ascii_lowercase());
        if !seen.insert(key) {
            continue;
        }
        let count = per_repo.entry(scope).or_default();
        if *count >= REFUTED_CAP {
            continue;
        }
        *count += 1;
        kept.push(item);
    }
    let serialized = serde_json::to_value(&kept).unwrap_or(Value::Array(Vec::new()));
    let body = format!("{}\n", private::dumps_record(&serialized));
    private::write_atomic(&paths.keep.join(REFUTED_FILE), &body, &paths.keep)
}

/// Append or refresh one refuted premise in `<keep>/refuted-premises.json`.
pub fn record_refuted_premise(
    paths: &Paths,
    fact: &RefutedFact,
    repo: Option<&str>,
    dream_id: Option<&str>,
    at: f64,
) -> std::io::Result<()> {
    let Some(clean) = fact.clone().cleaned() else {
        return Ok(());
    };
    let raw = std::fs::read_to_string(paths.keep.join(REFUTED_FILE)).unwrap_or_default();
    let mut existing = parse_premises_str(&raw);
    existing.push(StoredPremise::from_refuted_fact(&clean, repo, dream_id, at));
    save_refuted_premises(paths, &existing, at)
}

/// Sanitize `verdict` against `reply`, append the answer row to `<keep>/dreams.jsonl` through
/// [`dreams::keep`], and record any `refuted_fact` (when `premise_wrong` is true) into
/// `<keep>/refuted-premises.json`. Returns the written answer row.
pub fn record(
    paths: &Paths,
    dream_id: &str,
    by: VerdictBy,
    verdict: &Verdict,
    reply: &str,
    repo: Option<&str>,
    at: f64,
) -> std::io::Result<Value> {
    let clean = sanitize(verdict.clone(), reply);
    let row = answer_row(dream_id, by, &clean, at);
    dreams::keep(paths, &row)?;
    if let Some(fact) = clean.refuted_fact.as_ref().filter(|_| clean.premise_wrong) {
        record_refuted_premise(paths, fact, repo, Some(dream_id), at)?;
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_words_enforces_exact_substring_and_300_char_cap() {
        let reply = "Both Codex runs had already finished before we checked.";
        assert_eq!(
            guard_words(reply, Some("already finished")).as_deref(),
            Some("already finished")
        );
        assert_eq!(guard_words(reply, Some("already completed")), None);
        assert_eq!(guard_words(reply, Some("   ")), None);
        assert_eq!(guard_words(reply, None), None);

        let exact_300 = "a".repeat(300);
        let over_300 = "a".repeat(301);
        let long_reply = format!("prefix {over_300} suffix");
        assert_eq!(
            guard_words(&long_reply, Some(&exact_300)).as_deref(),
            Some(exact_300.as_str())
        );
        assert_eq!(guard_words(&long_reply, Some(&over_300)), None);
    }

    #[test]
    fn answer_row_writes_vendor_prefixed_answers_and_roundtrips() {
        let verdict = Verdict {
            label: VerdictLabel::Built,
            premise_wrong: true,
            words: Some("cannot split the single row".into()),
            refuted_fact: Some(RefutedFact {
                fact: "a key prefix cannot split dashboard_snapshot_cache".into(),
                source: "dream:1vgcbz2:tno97j".into(),
                date: "2026-11-29".into(),
            }),
        };
        for (by, expected) in [
            (VerdictBy::Claude, "claude_built"),
            (VerdictBy::Codex, "codex_built"),
            (VerdictBy::Agy, "agy_built"),
        ] {
            let row = answer_row("dream:1vgcbz2:tno97j", by, &verdict, 1_796_052_000.);
            assert_eq!(row["kind"], "answer");
            assert_eq!(row["id"], "dream:1vgcbz2:tno97j");
            assert_eq!(row["answer"], expected);
            assert_eq!(row["by"], by.as_str());
            assert_eq!(row["label"], "built");
            assert_eq!(row["premise_wrong"], true);
            assert_eq!(row["words"], "cannot split the single row");
            assert_eq!(
                row["refuted_fact"]["fact"],
                "a key prefix cannot split dashboard_snapshot_cache"
            );
            assert_eq!(verdict_from_row(&row), Some((by, verdict.clone())));
        }
    }

    #[test]
    fn parse_verdict_extracts_fenced_json_and_strips_non_verbatim_words() {
        let reply = "Both runs had already finished before we checked.";
        let output = "```json\n{\"label\":\"rejected\",\"premise_wrong\":false,\"words\":\"already finished\",\"refuted_fact\":null}\n```";
        let parsed = parse_verdict(output, reply).unwrap();
        assert_eq!(parsed.label, VerdictLabel::Rejected);
        assert_eq!(parsed.words.as_deref(), Some("already finished"));
        assert!(!parsed.premise_wrong);

        let hallucinated = "{\"label\":\"rejected\",\"premise_wrong\":false,\"words\":\"hallucinated quote\",\"refuted_fact\":null}";
        let parsed = parse_verdict(hallucinated, reply).unwrap();
        assert_eq!(parsed.words, None);
    }

    #[test]
    fn refuted_premises_store_drops_over_30_days_and_caps_at_10() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().into());
        let now = 1_796_052_000.;
        let mut seeded = Vec::new();
        for i in 1_u32..=12 {
            seeded.push(StoredPremise {
                fact: format!("fresh fact {i}"),
                source: format!("dream:f:{i}"),
                date: "2026-11-29".into(),
                repo: Some("/repo".into()),
                dream_id: None,
                at: now - f64::from(i) * 3600.,
            });
        }
        seeded.push(StoredPremise {
            fact: "expired fact".into(),
            source: "dream:old:1".into(),
            date: "2026-10-01".into(),
            repo: Some("/repo".into()),
            dream_id: None,
            at: now - 31. * 86_400.,
        });
        save_refuted_premises(&paths, &seeded, now).unwrap();
        let loaded = load_refuted_premises(&paths, "/repo", now);
        assert_eq!(loaded.len(), 10);
        assert!(loaded.iter().all(|p| p.fact != "expired fact"));
        assert_eq!(loaded[0].fact, "fresh fact 1");
        assert_eq!(loaded[9].fact, "fresh fact 10");
    }
}
