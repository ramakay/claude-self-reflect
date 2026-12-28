//! Bounded, local Duck source lookup. No model training or retrieval-policy changes.
//!
//! Replay is a narrow proxy: can a past explicitly positive dream's headline find its own
//! original supporting text among other positive dreams? Neither a recovered body nor a useful
//! vote proves a successful agent task or improvement to CSR's main retrieval. The caller passes
//! only the active session and repository's cached DreamLog entries, outside the draw path.
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

const MAX_CARDS: usize = 128;
const MAX_LINE_CHARS: usize = 512;
const MAX_BODY_CHARS: usize = 4096;
const MIN_TRANCHE: usize = 6;
const FRESH_SECS: f64 = 7. * 24. * 60. * 60.;

#[derive(Default)]
struct Terms {
    words: BTreeSet<String>,
    identifiers: BTreeSet<String>,
}

fn stop(word: &str) -> bool {
    word.chars().count() < 2
        || matches!(
            word,
            "a" | "an"
                | "the"
                | "and"
                | "or"
                | "of"
                | "to"
                | "for"
                | "in"
                | "on"
                | "at"
                | "by"
                | "is"
                | "are"
                | "was"
                | "were"
                | "be"
                | "been"
                | "this"
                | "that"
                | "these"
                | "those"
                | "it"
                | "its"
                | "we"
                | "you"
                | "your"
                | "our"
                | "they"
                | "their"
                | "with"
                | "from"
                | "as"
                | "but"
                | "if"
                | "what"
                | "why"
                | "how"
                | "when"
                | "where"
                | "which"
                | "would"
                | "could"
                | "should"
                | "can"
                | "will"
                | "do"
                | "does"
                | "did"
                | "have"
                | "has"
                | "had"
                | "use"
                | "using"
                | "used"
                | "about"
                | "just"
                | "also"
                | "instead"
                | "first"
                | "then"
                | "more"
                | "new"
                | "same"
                | "before"
                | "after"
        )
}

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Split camel case, acronym boundaries and letter/digit transitions. Underscores, path
/// punctuation and dashes were already word boundaries. Keep the unsplit word as well in
/// the challenger, so exact code names still match. No expansion from observed labels.
fn components(word: &str) -> Vec<String> {
    let chars: Vec<_> = word.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let prev = chars[i - 1];
        let next = chars.get(i + 1).copied();
        let here = chars[i];
        let boundary = (prev.is_lowercase() && here.is_uppercase())
            || (prev.is_uppercase() && here.is_uppercase() && next.is_some_and(char::is_lowercase))
            || (prev.is_alphabetic() && here.is_numeric())
            || (prev.is_numeric() && here.is_alphabetic());
        if boundary {
            parts.push(chars[start..i].iter().collect::<String>().to_lowercase());
            start = i;
        }
    }
    if start < chars.len() {
        parts.push(chars[start..].iter().collect::<String>().to_lowercase());
    }
    parts
}

fn terms(words: &[&str]) -> Terms {
    let mut out = Terms::default();
    for word in words {
        let lower = word.to_lowercase();
        if !stop(&lower) {
            out.words.insert(lower.clone());
            out.identifiers.insert(lower);
        }
        out.identifiers
            .extend(components(word).into_iter().filter(|part| !stop(part)));
    }
    out
}

fn sequence(words: &[&str]) -> Vec<String> {
    words.iter().flat_map(|word| components(word)).collect()
}

/// Remove literal copies even if the renderer altered punctuation, casing, or split a code name.
/// Only surviving original body words can enter the index. Never concatenate the headline or
/// the optional short title with the text under test.
fn supporting<'a>(body: &'a str, line: &str, title: &str) -> Vec<&'a str> {
    let body = words(body);
    let mut expanded = Vec::new();
    let mut source = Vec::new();
    for (i, word) in body.iter().enumerate() {
        for component in components(word) {
            expanded.push(component);
            source.push(i);
        }
    }
    let mut copied = vec![false; body.len()];
    let raw: Vec<_> = body.iter().map(|word| word.to_lowercase()).collect();
    for copy in [line, title] {
        let words = words(copy);
        let raw_copy: Vec<_> = words.iter().map(|word| word.to_lowercase()).collect();
        if !raw_copy.is_empty() && raw_copy.len() <= raw.len() {
            for i in 0..=raw.len() - raw_copy.len() {
                if raw[i..i + raw_copy.len()] == raw_copy[..] {
                    copied[i..i + raw_copy.len()].fill(true);
                }
            }
        }
        let copy = sequence(&words);
        if copy.is_empty() || copy.len() > expanded.len() {
            continue;
        }
        for i in 0..=expanded.len() - copy.len() {
            if expanded[i] == copy[0] && expanded[i..i + copy.len()] == copy[..] {
                copied[source[i]..=source[i + copy.len() - 1]].fill(true);
            }
        }
    }
    body.into_iter()
        .zip(copied)
        .filter_map(|(word, copied)| (!copied).then_some(word))
        .collect()
}

fn positive(d: &Value) -> Option<&'static str> {
    if d["premise_wrong"] == true || d["refuted_fact"].is_object() {
        return None;
    }
    let answer = d["answer"].as_str()?;
    if answer == "helpful" && d["label"].is_null() {
        return Some("Helpful");
    }
    // 'sent', 'ask_claude', 'thought_of_it', 'queued', 'partial', 'answered', 'ignored' and
    // uncertain agent responses are deliberately excluded. A recorded Built verdict is explicit.
    let built = matches!(
        crate::companion::dream_verdict::parse_answer(answer),
        Some((_, crate::companion::dream_verdict::VerdictLabel::Built))
    );
    (built && (d["label"].is_null() || d["label"] == "built")).then_some("Built")
}

fn bounded_text(value: &Value, max: usize) -> Option<&str> {
    let s = value.as_str()?;
    (s.len() <= max * 4 && s.chars().count() <= max && !s.trim().is_empty()).then_some(s)
}

fn date(d: &Value) -> Option<f64> {
    d["at"].as_f64().filter(|at| at.is_finite() && *at > 0.)
}

fn id(d: &Value) -> Option<&str> {
    let id = bounded_text(&d["id"], 128)?;
    (!id.chars().any(|c| c.is_control() || c.is_whitespace())).then_some(id)
}

struct Example<'a> {
    id: &'a str,
    line: &'a str,
    at: f64,
    outcome: &'static str,
    query: Terms,
    doc: Terms,
    query_signature: Vec<String>,
    body_signature: Vec<String>,
}

fn example(d: &Value) -> Option<Example<'_>> {
    let outcome = positive(d)?;
    let id = id(d)?;
    let at = date(d)?;
    let line = bounded_text(&d["line"], MAX_LINE_CHARS)?;
    let body = bounded_text(&d["text"], MAX_BODY_CHARS)?;
    let title = if d["title"].is_null() || d["title"].as_str() == Some("") {
        ""
    } else {
        bounded_text(&d["title"], MAX_LINE_CHARS)?
    };
    let q = words(line);
    let b = supporting(body, line, title);
    let query = terms(&q);
    let doc = terms(&b);
    // The proxy must be capable of lexical matching under both scorers. A blank body, a body
    // that was just a headline, or a one-word question is not an evaluation example.
    if query.words.len() < 2 || doc.words.len() < 2 {
        return None;
    }
    Some(Example {
        id,
        line,
        at,
        outcome,
        query,
        doc,
        query_signature: sequence(&q),
        body_signature: sequence(&b),
    })
}

fn distinct(rows: &[Value], before: f64) -> Vec<Example<'_>> {
    let mut examples: Vec<_> = rows
        .iter()
        .filter_map(example)
        .filter(|e| e.at < before)
        .collect();
    // Exclude every occurrence of ambiguous IDs, matching headline or supporting body, even
    // across the two time splits. No duplicate survives as a held-out test of itself.
    let mut ids = HashMap::new();
    let mut queries = HashMap::new();
    let mut bodies = HashMap::new();
    for row in rows {
        if let Some(id) = id(row) {
            *ids.entry(id).or_insert(0usize) += 1;
        }
        // Count canonical aliases before the baseline's two-token eligibility
        // check. A one-token CamelCase alias still contaminates its spaced form.
        if date(row).is_some_and(|at| at < before) {
            if let Some(line) = bounded_text(&row["line"], MAX_LINE_CHARS) {
                *queries.entry(sequence(&words(line))).or_insert(0usize) += 1;
            }
        }
    }
    for e in &examples {
        *bodies.entry(e.body_signature.clone()).or_insert(0usize) += 1;
    }
    examples.retain(|e| {
        ids[e.id] == 1 && queries[&e.query_signature] == 1 && bodies[&e.body_signature] == 1
    });
    examples.sort_by(|a, b| a.at.total_cmp(&b.at).then_with(|| a.id.cmp(b.id)));
    examples
}

#[derive(Clone, Copy)]
enum Ranker {
    Baseline,
    Identifier,
}

impl Ranker {
    fn set(self, terms: &Terms) -> &BTreeSet<String> {
        match self {
            Self::Baseline => &terms.words,
            Self::Identifier => &terms.identifiers,
        }
    }
}

/// Return only a unique strict maximum. Squared binary cosine differs from this fraction only
/// by the constant query size. Compare integer cross-products, avoiding floating ties, and
/// require two distinct shared terms and coverage of at least one quarter of the query.
fn best(query: &Terms, docs: &[Example<'_>], ranker: Ranker) -> Option<usize> {
    let q = ranker.set(query);
    let mut maximum: Option<(usize, u64, u64)> = None;
    let mut tied = false;
    for (i, e) in docs.iter().enumerate() {
        let d = ranker.set(&e.doc);
        let overlap = q.intersection(d).count();
        if overlap < 2 || overlap * 4 < q.len() {
            continue;
        }
        let numerator = (overlap as u64).pow(2);
        let denominator = d.len() as u64;
        match maximum {
            None => maximum = Some((i, numerator, denominator)),
            Some((_, n, den)) => match (numerator * den).cmp(&(n * denominator)) {
                std::cmp::Ordering::Greater => {
                    maximum = Some((i, numerator, denominator));
                    tied = false;
                }
                std::cmp::Ordering::Equal => tied = true,
                std::cmp::Ordering::Less => {}
            },
        }
    }
    maximum.filter(|_| !tied).map(|(i, _, _)| i)
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Trial {
    baseline: usize,
    candidate: usize,
    wins: usize,
    losses: usize,
}

fn replay(examples: &[Example<'_>]) -> Trial {
    let mut trial = Trial::default();
    for (i, e) in examples.iter().enumerate() {
        let old = best(&e.query, examples, Ranker::Baseline) == Some(i);
        let new = best(&e.query, examples, Ranker::Identifier) == Some(i);
        trial.baseline += usize::from(old);
        trial.candidate += usize::from(new);
        trial.wins += usize::from(new && !old);
        trial.losses += usize::from(old && !new);
    }
    trial
}

/// A fixed chronological partition, never splitting rows of equal timestamp. Both tranches
/// contain independent queries and bodies. The first is a no-regression screen, and the second
/// is the later validation tranche. Neither is used to tune the challenger. All are prior to
/// the pending dream, and every later-tranche example must be at most seven days older.
fn tranches(examples: &[Example<'_>], pending_at: f64) -> Option<usize> {
    if examples.len() < 2 * MIN_TRANCHE {
        return None;
    }
    let middle = examples.len() / 2;
    let split = (MIN_TRANCHE..=examples.len() - MIN_TRANCHE)
        .filter(|&i| examples[i - 1].at < examples[i].at)
        .min_by_key(|&i| i.abs_diff(middle))?;
    (pending_at - examples[split].at <= FRESH_SECS).then_some(split)
}

fn short(s: &str, max: usize) -> String {
    let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut clean: String = line.chars().filter(|c| !c.is_control()).take(max).collect();
    if line.chars().count() > max {
        clean.push('…');
    }
    clean
}

/// Run the fixed, bounded Duck-only proxy. `allow=false` selects exactly the original scorer
/// regardless of the trial outcome, with no state to undo. The returned title is from a prior
/// explicitly positive, meaningfully related dream, or absent on ties/missing evidence.
pub(super) fn probe(cards: &[Value], allow: bool) -> (String, Option<String>) {
    if cards.len() > MAX_CARDS {
        return ("Duck proxy · History exceeds local limit".into(), None);
    }
    let mut open: Vec<_> = cards
        .iter()
        .filter(|d| d["answer"].is_null() && d["label"].is_null())
        .filter_map(|d| Some((id(d)?, date(d)?, bounded_text(&d["line"], MAX_LINE_CHARS)?)))
        .collect();
    open.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let Some(&(pending_id, at, line)) = open.first() else {
        return ("No open dream to test on".into(), None);
    };
    if open.get(1).is_some_and(|other| other.1 == at)
        || cards.iter().filter(|d| id(d) == Some(pending_id)).count() != 1
    {
        return ("Duck proxy · Latest dream ambiguous".into(), None);
    }
    let examples = distinct(cards, at);
    let mut ranker = Ranker::Baseline;
    let status = if let Some(split) = tranches(&examples, at) {
        let first = replay(&examples[..split]);
        let held = replay(&examples[split..]);
        let qualifies = first.losses == 0 && held.losses == 0 && held.wins >= 2;
        if allow && qualifies {
            ranker = Ranker::Identifier;
        }
        let decision = if !allow {
            "baseline"
        } else if qualifies {
            "Duck-only"
        } else {
            "held"
        };
        format!(
            "Proxy trial {}/{} · default {} · {}",
            held.candidate,
            examples.len() - split,
            held.baseline,
            decision
        )
    } else if examples.len() < 2 * MIN_TRANCHE {
        format!(
            "Duck proxy · Need {} distinct positive examples ({})",
            2 * MIN_TRANCHE,
            examples.len()
        )
    } else {
        "Duck proxy · Need a recent, disjoint time split".into()
    };
    let query = terms(&words(line));
    let related = best(&query, &examples, ranker).map(|i| {
        let e = &examples[i];
        format!("{} · {} · Dream {}", short(e.line, 100), e.outcome, e.id)
    });
    (status, related)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn card(id: &str, at: f64, line: &str, text: &str, answer: Option<&str>) -> Value {
        json!({"id":id,"at":at,"line":line,"text":text,"answer":answer})
    }

    #[test]
    fn removes_title_copies_and_requires_independent_body() {
        assert!(example(&card(
            "d",
            1.,
            "CachePolicy retries",
            "# Cache policy retries",
            Some("helpful")
        ))
        .is_none());
        let body = supporting(
            "CachePolicy retries! Context says cache policy retries. Cache uses bounded retry.",
            "Cache policy retries",
            "Context says",
        );
        assert_eq!(body, ["Cache", "uses", "bounded", "retry"]);
        assert!(example(&card(
            "d",
            1.,
            "Cache policy retries",
            "Cache has policy guidance.",
            Some("sent")
        ))
        .is_none());
    }

    #[test]
    fn only_explicit_positive_receipts_qualify() {
        let mut d = card(
            "d",
            1.,
            "A cache decision",
            "Cache policy guidance",
            Some("claude_built"),
        );
        d["label"] = json!("built");
        assert_eq!(positive(&d), Some("Built"));
        d["premise_wrong"] = json!(true);
        assert_eq!(positive(&d), None);
        d["premise_wrong"] = json!(false);
        d["answer"] = json!("sent");
        assert_eq!(positive(&d), None);
        d["answer"] = json!("claude_built");
        d["label"] = json!("unclear");
        assert_eq!(positive(&d), None);
        d["answer"] = json!("helpful");
        d["label"] = Value::Null;
        assert_eq!(positive(&d), Some("Helpful"));
    }

    #[test]
    fn no_related_source_for_unknown_or_tied_or_after_open() {
        let pending = card("new", 4., "Cache retry", "", None);
        let ignored = card(
            "ignored",
            1.,
            "Cache retry instructions",
            "Cache retry instructions and detailed steps",
            Some("ignored"),
        );
        let future = card(
            "future",
            5.,
            "Cache retry guidance",
            "Cache retry next steps",
            Some("helpful"),
        );
        assert_eq!(probe(&[pending.clone(), ignored, future], true).1, None);
        let a = card(
            "a",
            1.,
            "Cache timeout",
            "Cache retry caution",
            Some("helpful"),
        );
        let b = card(
            "b",
            2.,
            "Cache connection",
            "Cache retry policy",
            Some("helpful"),
        );
        assert_eq!(probe(&[pending.clone(), a.clone(), b], false).1, None);
        assert!(probe(&[pending, a], false)
            .1
            .unwrap()
            .contains("Helpful · Dream a"));
    }

    #[test]
    fn duplicated_records_and_same_timestamp_are_not_validation_evidence() {
        let a = card(
            "a",
            1.,
            "Review Cache timeout",
            "Cache retry caution",
            Some("helpful"),
        );
        let b = card(
            "b",
            2.,
            "Review CacheTimeout",
            "Cache retry policy",
            Some("helpful"),
        );
        assert!(distinct(&[a.clone(), b], 3.).is_empty());
        let alias = card(
            "alias",
            2.,
            "ReviewCacheTimeout",
            "Cache retry policy",
            Some("helpful"),
        );
        assert!(distinct(&[a.clone(), alias], 3.).is_empty());
        let pending = card("new", 3., "Cache retry", "", None);
        assert_eq!(probe(&[a.clone(), a, pending.clone()], true).1, None);
        let other = card("other", 3., "Other unknown", "", None);
        assert_eq!(probe(&[pending, other], true).1, None);
    }

    #[test]
    fn chronological_proxy_can_promote_and_choose_restores_exact_baseline() {
        // Titles use code identifiers; bodies mention their two constituent words apart, so the
        // baseline abstains and the challenger can recover a unique original body. Different
        // records have disjoint semantic terms, with no title copy remaining in the body.
        let pairs = [
            ("CachePolicy", "Cache", "Policy"),
            ("QueueLease", "Queue", "Lease"),
            ("TokenBudget", "Token", "Budget"),
            ("WorkerDrain", "Worker", "Drain"),
            ("ShardRotation", "Shard", "Rotation"),
            ("CursorWindow", "Cursor", "Window"),
            ("SocketPath", "Socket", "Path"),
            ("RouterHealth", "Router", "Health"),
            ("IndexRefresh", "Index", "Refresh"),
            ("FileMode", "File", "Mode"),
            ("SchemaChange", "Schema", "Change"),
            ("PromptDraft", "Prompt", "Draft"),
        ];
        let mut cards = Vec::new();
        for (i, (identifier, a, b)) in pairs.into_iter().enumerate() {
            cards.push(card(
                &format!("d{i}"),
                10. + i as f64,
                &format!("Review {identifier}"),
                &format!("{a} follows the documented {b} procedure"),
                Some("helpful"),
            ));
        }
        cards.push(card("new", 30., "Review CachePolicy", "", None));
        let (status, source) = probe(&cards, true);
        assert!(status.contains("Duck-only"), "{status}");
        assert!(source.unwrap().contains("Helpful · Dream d0"));
        let (status, source) = probe(&cards, false);
        assert!(status.contains("baseline"), "{status}");
        assert!(source.is_none());
        cards.reverse();
        assert!(probe(&cards, true).0.contains("Duck-only"));
        assert!(probe(&cards, false).1.is_none());
    }

    #[test]
    fn a_candidate_loss_blocks_advance_even_when_it_has_wins() {
        // The first query's baseline can uniquely recover its own body. The identifier
        // expansion makes an unrelated compact code name the preferred match instead.
        let cards = [
            card(
                "a",
                1.,
                "Cache policy review",
                "Cache with policy review preserves audit controls",
                Some("helpful"),
            ),
            card(
                "b",
                2.,
                "Package migration",
                "CachePolicy review",
                Some("helpful"),
            ),
        ];
        let examples = distinct(&cards, 3.);
        assert_eq!(
            replay(&examples),
            Trial {
                baseline: 1,
                candidate: 0,
                wins: 0,
                losses: 1
            }
        );
        let trial = Trial {
            baseline: 3,
            candidate: 5,
            wins: 3,
            losses: 1,
        };
        assert!(!(trial.losses == 0 && trial.wins >= 2));
    }
}
