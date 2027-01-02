//! The SessionStart `learnt` line: what CSR *stored* during the last session.
//!
//! Pure composition from already-read feeds; no I/O, no model call. Every clause
//! carries a receipt (session id and date, commit oid, or the verdict's own
//! evidence token); a clause without one is dropped. No clause survives, no line:
//! nothing is padded or invented. The clause labels say what was stored, never
//! what is true.
//!
//! Grammar (one line, no newline; the sentinel is counted in the budget):
//! `learnt [<age>]: <clause>(; <clause>)*. [[CSR:LEARNT]]`
//! with clauses in priority order `confirmed`, `notes`, `verdicts`.

use crate::extraction::provenance::{contains_machine_sentinel, LEARNT_SENTINEL};
use crate::import::contamination::has_csr_text;

/// Byte budget for the whole line, sentinel included (~80 tokens).
pub const LEARNT_MAX_BYTES: usize = 320;
/// Memory-note slugs named in the line.
const MAX_SLUGS: usize = 3;
/// Dream-verdict commits named in the line.
const MAX_OIDS: usize = 2;
/// Claim excerpt length (chars) at full size.
const CLAIM_CHARS: usize = 60;

/// A user-confirmed `csr_resolve` verdict recorded in the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmedItem {
    pub claim: String,
    pub status: String,
    pub receipt: String,
}

/// Dream verdicts retired by one commit: distinct witnesses, commit date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictGroup {
    pub oid: String,
    pub count: usize,
    pub date: String,
}

/// Evidence read for one session. Empty by default: an unreadable feed is an
/// empty feed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearntFeeds {
    /// Newest first; at most a handful, `confirmed_total` counts them all.
    pub confirmed: Vec<ConfirmedItem>,
    pub confirmed_total: usize,
    /// Memory-note slugs, newest first (more than are shown, so the composer
    /// can skip a slug the recap already names).
    pub notes: Vec<String>,
    pub notes_total: usize,
    /// `YYYY-MM-DD` of the newest note.
    pub notes_date: Option<String>,
    /// Count-descending; empty under `CSR_DREAM_CONSUMPTION=off`.
    pub verdicts: Vec<VerdictGroup>,
}

/// One whitespace-collapsed line.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Feed text safe to print: flattened, and never CSR's own text or a sentinel
/// (a stored note that quotes a recap must not smuggle a second one in).
fn clean(text: &str) -> Option<String> {
    let text = flat(text);
    (!text.is_empty() && !has_csr_text(&text) && !contains_machine_sentinel(&text)).then_some(text)
}

fn excerpt(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let cut: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 {
        one
    } else {
        many
    }
}

fn more(total: usize, shown: usize) -> String {
    if total > shown {
        format!(", +{} more", total - shown)
    } else {
        String::new()
    }
}

/// A clause that can render at decreasing sizes; level 0 is the fullest.
struct Clause {
    renders: Vec<String>,
}

impl Clause {
    fn at(&self, level: usize) -> &str {
        &self.renders[level.min(self.renders.len() - 1)]
    }
}

fn confirmed_clause(feeds: &LearntFeeds, recap: &str) -> Option<Clause> {
    let items: Vec<(String, &ConfirmedItem, String)> = feeds
        .confirmed
        .iter()
        .filter_map(|item| {
            let receipt = clean(&item.receipt)?;
            let status = clean(&item.status)?;
            (!recap.contains(&receipt)).then_some((receipt, item, status))
        })
        .collect();
    let (receipt, item, status) = items.first()?;
    let claim = clean(&item.claim);
    let total = feeds.confirmed_total.max(items.len());
    let render = |chars: Option<usize>| {
        let claim = match (chars, claim.as_deref()) {
            (Some(n), Some(c)) => format!(" {}", excerpt(c, n)),
            _ => String::new(),
        };
        let lead = format!(
            "{total} csr_resolve {}:",
            plural(total, "verdict", "verdicts")
        );
        format!("{lead}{claim} {status} ({receipt}){}", more(total, 1))
    };
    Some(Clause {
        renders: vec![
            render(Some(CLAIM_CHARS)),
            render(Some(40)),
            render(Some(24)),
            render(None),
        ],
    })
}

fn notes_clause(feeds: &LearntFeeds, session8: &str, recap: &str) -> Option<Clause> {
    let date = feeds.notes_date.as_deref().and_then(clean)?;
    let session8 = clean(session8)?;
    let slugs: Vec<String> = feeds
        .notes
        .iter()
        .filter_map(|slug| clean(slug))
        .filter(|slug| !recap.contains(slug.as_str()))
        .take(MAX_SLUGS)
        .collect();
    let total = feeds.notes_total.max(feeds.notes.len());
    if total == 0 {
        return None;
    }
    let render = |shown: usize| {
        let names = &slugs[..shown.min(slugs.len())];
        let lead = format!("{total} memory {}", plural(total, "note", "notes"));
        let list = if names.is_empty() {
            String::new()
        } else {
            format!(": {}", names.join(", "))
        };
        format!(
            "{lead}{list}{} ({session8}, {date})",
            more(total, names.len())
        )
    };
    let top = slugs.len();
    let mut renders = vec![render(top)];
    for shown in (0..top).rev() {
        renders.push(render(shown));
    }
    Some(Clause { renders })
}

fn verdicts_clause(feeds: &LearntFeeds, recap: &str) -> Option<Clause> {
    let groups: Vec<(String, usize, String)> = feeds
        .verdicts
        .iter()
        .filter(|g| g.count > 0)
        .filter_map(|g| Some((clean(&g.oid)?, g.count, clean(&g.date)?)))
        .filter(|(oid, _, _)| !recap.contains(oid.as_str()))
        .take(MAX_OIDS)
        .collect();
    if groups.is_empty() {
        return None;
    }
    let render = |take: usize| {
        let parts: Vec<String> = groups[..take]
            .iter()
            .enumerate()
            .map(|(i, (oid, count, date))| {
                if i == 0 {
                    format!(
                        "{count} {} retired by {oid} ({date})",
                        plural(*count, "anchor", "anchors")
                    )
                } else {
                    format!("{count} by {oid} ({date})")
                }
            })
            .collect();
        parts.join(", ")
    };
    let mut renders = vec![render(groups.len())];
    if groups.len() > 1 {
        renders.push(render(1));
    }
    Some(Clause { renders })
}

fn assemble(age: &str, clauses: &[&str]) -> String {
    format!("learnt [{age}]: {}. {LEARNT_SENTINEL}", clauses.join("; "))
}

/// Compose the line, or `None` when nothing has a receipt or it cannot fit.
///
/// `session8` is the first eight characters of the learnt session's id, the
/// receipt on the notes clause. `recap_text` is what the recap already shows:
/// an item whose receipt token (commit oid, slug, ledger receipt) appears in it
/// is dropped, so the two never repeat each other.
pub fn compose_learnt(
    feeds: &LearntFeeds,
    age: &str,
    session8: &str,
    recap_text: &str,
) -> Option<String> {
    let age = clean(age).filter(|a| a.chars().count() <= 24 && !a.contains(['[', ']']))?;
    let clauses: Vec<Clause> = [
        confirmed_clause(feeds, recap_text),
        notes_clause(feeds, session8, recap_text),
        verdicts_clause(feeds, recap_text),
    ]
    .into_iter()
    .flatten()
    .collect();
    if clauses.is_empty() {
        return None;
    }
    // Drop whole clauses from the tail first (verdicts, then notes) ...
    for keep in (1..=clauses.len()).rev() {
        let parts: Vec<&str> = clauses[..keep].iter().map(|c| c.at(0)).collect();
        let line = assemble(&age, &parts);
        if line.len() <= LEARNT_MAX_BYTES {
            return Some(line);
        }
    }
    // ... then shorten what is left of the first clause. Never cut mid-clause.
    let first = &clauses[0];
    (1..first.renders.len())
        .map(|level| assemble(&age, &[first.at(level)]))
        .find(|line| line.len() <= LEARNT_MAX_BYTES)
}
