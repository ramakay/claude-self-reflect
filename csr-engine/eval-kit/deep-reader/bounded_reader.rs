//! Payload adapter for explicitly authorized, caller-owned reader transports.
//!
//! Corpus text and the query must already be scoped and scrubbed. This module
//! has no network, process spawning, model selection, or default transport.

use crate::deep_reader::{parse_indices, Handle, Passage};
use crate::Readers;
use std::collections::{HashMap, HashSet};

const FIRST_PROMPT: &str = include_str!("client/prompt19.txt");
const SECOND_PROMPT: &str = include_str!("client/prompt23.txt");
const PAGE: usize = 5;
const MAX_MENU: usize = 125;

struct Pending {
    query: String,
    seeds: Vec<Handle>,
    expected_count: Option<usize>,
}

/// The caller supplies permission, fresh IDs, blind permutations and transport.
/// The transport receives `(stage, prompt_plus_json)` and returns the response;
/// the caller owns its deadlines and any remote execution.
pub struct BoundedReader<'a, A, I, P, T> {
    rows: &'a [Passage<'a>],
    roles: &'a [&'a str],
    allow: A,
    fresh: I,
    permute: P,
    transport: T,
    seen_ids: HashSet<String>,
    pending: Option<Pending>,
}

impl<'a, A, I, P, T> BoundedReader<'a, A, I, P, T>
where
    A: FnMut(usize) -> bool,
    I: FnMut() -> Option<String>,
    P: FnMut(usize) -> Option<Vec<usize>>,
    T: FnMut(usize, &str) -> Option<String>,
{
    pub fn new(
        rows: &'a [Passage<'a>],
        roles: &'a [&'a str],
        allow: A,
        fresh: I,
        permute: P,
        transport: T,
    ) -> Result<Self, &'static str> {
        if roles.len() != rows.len()
            || roles
                .iter()
                .any(|role| !matches!(*role, "assistant" | "user" | "mixed" | "tool" | "unknown"))
        {
            return Err("invalid reader role binding");
        }
        Ok(Self {
            rows,
            roles,
            allow,
            fresh,
            permute,
            transport,
            seen_ids: HashSet::new(),
            pending: None,
        })
    }

    fn valid_menu(&self, stage: usize, menu: &[Handle], pending: Option<&Pending>) -> bool {
        if !(PAGE + 1..=MAX_MENU).contains(&menu.len()) {
            return false;
        }
        let mut handles = HashSet::with_capacity(menu.len());
        for (offset, &handle) in menu.iter().enumerate() {
            let Some(row) = self.rows.get(handle) else {
                return false;
            };
            if !handles.insert(handle) {
                return false;
            }
            // A primary record need not qualify as a supplement. After the
            // blind shuffle its original offset is unavailable, so validate
            // against the actual first-stage seeds, not its shuffled offset.
            let primary = match stage {
                1 => offset < PAGE,
                2 => pending.is_some_and(|state| state.seeds.contains(&handle)),
                _ => return false,
            };
            if !primary && !row.eligible {
                return false;
            }
        }
        pending.is_none_or(|state| state.seeds.iter().all(|seed| handles.contains(seed)))
    }

    fn payload(&mut self, stage: usize, query: &str, menu: &[Handle]) -> Option<String> {
        let opaque = (self.fresh)()?;
        // Python uses secrets.token_hex(6). Reject accidental identifiers,
        // invalid shapes and reused opaque IDs before contacting a reader.
        if opaque.len() != 12
            || !opaque
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || menu.iter().any(|&h| self.rows[h].id == opaque.as_str())
            || !self.seen_ids.insert(opaque.clone())
        {
            return None;
        }
        let mut sessions = HashMap::new();
        let records: Vec<_> = menu
            .iter()
            .enumerate()
            .map(|(offset, &handle)| {
                let row = &self.rows[handle];
                let next_session = sessions.len();
                let session = *sessions.entry(row.session).or_insert(next_session);
                (offset, session, self.roles[handle], clip(row.text))
            })
            .collect();
        let suffix = serde_json::to_string(&(opaque, query, records)).ok()?;
        let prompt = match stage {
            1 => FIRST_PROMPT,
            2 => SECOND_PROMPT,
            _ => return None,
        };
        Some(format!("{prompt}\n{suffix}"))
    }
}

impl<A, I, P, T> Readers for BoundedReader<'_, A, I, P, T>
where
    A: FnMut(usize) -> bool,
    I: FnMut() -> Option<String>,
    P: FnMut(usize) -> Option<Vec<usize>>,
    T: FnMut(usize, &str) -> Option<String>,
{
    fn ask(&mut self, stage: usize, query: &str, menu: &[Handle]) -> Option<String> {
        let pending = match stage {
            1 => {
                self.pending = None;
                None
            }
            2 => {
                let state = self.pending.take()?;
                if state.query != query || state.expected_count != Some(menu.len()) {
                    return None;
                }
                Some(state)
            }
            _ => return None,
        };
        if query.trim().is_empty()
            || query.len() > 8192
            || !self.valid_menu(stage, menu, pending.as_ref())
            || !(self.allow)(stage)
        {
            return None;
        }
        let payload = self.payload(stage, query, menu)?;
        let answer = (self.transport)(stage, &payload)?;
        let indices = parse_indices(&answer, menu.len())?;
        if stage == 1 {
            let mut seeds = Vec::with_capacity(PAGE);
            for handle in indices
                .iter()
                .map(|&i| menu[i])
                .chain(menu[..PAGE].iter().copied())
            {
                if !seeds.contains(&handle) {
                    seeds.push(handle);
                    if seeds.len() == PAGE {
                        break;
                    }
                }
            }
            self.pending = Some(Pending {
                query: query.to_owned(),
                seeds,
                expected_count: None,
            });
        }
        Some(answer)
    }

    fn permutation(&mut self, count: usize) -> Option<Vec<usize>> {
        let state = self.pending.as_mut()?;
        state.expected_count = None;
        if !(PAGE + 1..=MAX_MENU).contains(&count) {
            return None;
        }
        let order = (self.permute)(count)?;
        if order.len() != count
            || order.iter().any(|&i| i >= count)
            || order.iter().copied().collect::<HashSet<_>>().len() != count
        {
            return None;
        }
        state.expected_count = Some(count);
        Some(order)
    }
}

fn clip(text: &str) -> String {
    if text.len() <= 1600 {
        return text.to_owned();
    }
    let mut head = 1100;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - 450;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    // The original Python ignores broken UTF-8 fragments at both clip edges.
    format!("{} […omitted…] {}", &text[..head], &text[tail..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::cell::RefCell;

    fn corpus(long: &str) -> Vec<Passage<'_>> {
        (0..8)
            .map(|i| Passage {
                id: [
                    "hidden-source-a",
                    "hidden-source-b",
                    "hidden-source-c",
                    "hidden-source-d",
                    "hidden-source-e",
                    "hidden-source-f",
                    "hidden-source-g",
                    "hidden-source-h",
                ][i],
                text: if i == 0 {
                    long
                } else {
                    "A harmless historical excerpt"
                },
                session: if i == 0 || i == 5 { 912345 } else { 923450 + i },
                positions: &[],
                eligible: i >= 5 && i != 7,
            })
            .collect()
    }

    const ROLES: [&str; 8] = [
        "user",
        "assistant",
        "mixed",
        "unknown",
        "tool",
        "assistant",
        "mixed",
        "tool",
    ];

    #[test]
    fn anonymous_prompt_and_unicode_payload_survive_both_stages() {
        let long = format!(
            "{}界{}界{}",
            "a".repeat(1099),
            "b".repeat(80),
            "c".repeat(448)
        );
        let expected = format!("{} […omitted…] {}", "a".repeat(1099), "c".repeat(448));
        assert_eq!(clip(&long), expected);
        let rows = corpus(&long);
        let payloads = RefCell::new(Vec::<(usize, String)>::new());
        let mut nonces = ["0123456789ab", "ab0123456789"].into_iter();
        let mut reader = BoundedReader::new(
            &rows,
            &ROLES,
            |_| true,
            || nonces.next().map(str::to_owned),
            |count| Some((0..count).rev().collect()),
            |stage, payload| {
                payloads.borrow_mut().push((stage, payload.to_owned()));
                Some("[5,0]".into())
            },
        )
        .unwrap();
        assert_eq!(
            reader.ask(1, "precise evidence question", &[0, 1, 2, 3, 4, 5]),
            Some("[5,0]".into())
        );
        let second = [5, 0, 1, 2, 3, 6]; // seeds are first pick then fallback; 6 is eligible
        let order = reader.permutation(second.len()).unwrap();
        let shifted: Vec<_> = order.iter().map(|&i| second[i]).collect();
        assert_eq!(
            reader.ask(2, "precise evidence question", &shifted),
            Some("[5,0]".into())
        );
        let messages = payloads.borrow();
        for (i, (stage, text)) in messages.iter().enumerate() {
            assert_eq!(*stage, i + 1);
            let prompt = if *stage == 1 {
                FIRST_PROMPT
            } else {
                SECOND_PROMPT
            };
            let prefix = format!("{prompt}\n");
            let suffix = text.strip_prefix(prefix.as_str()).unwrap();
            let payload: Value = serde_json::from_str(suffix).unwrap();
            assert_eq!(payload[0], json!(["0123456789ab", "ab0123456789"][i]));
            assert_eq!(payload[1], json!("precise evidence question"));
            assert!(!text.contains("hidden-source"));
            assert!(!text.contains("912345"));
            assert!(!text.contains("92345"));
            let records = payload[2].as_array().unwrap();
            assert_eq!(records.len(), 6);
            for (offset, record) in records.iter().enumerate() {
                assert_eq!(record[0], json!(offset));
            }
            if *stage == 1 {
                assert_eq!(records[0], json!([0, 0, "user", expected]));
                assert_eq!(records[5][1], json!(0));
            } else {
                assert_eq!(records[4], json!([4, 4, "user", expected]));
                assert_eq!(records[5][1], json!(4));
            }
        }
    }

    #[test]
    fn disabled_invalid_or_malformed_requests_never_advance() {
        let rows = corpus("short");
        let requests = RefCell::new(Vec::new());
        let mut disabled = BoundedReader::new(
            &rows,
            &ROLES,
            |_| false,
            || panic!("disabled generated an ID"),
            |_| panic!("disabled permuted"),
            |_, _| panic!("disabled sent transport"),
        )
        .unwrap();
        assert!(disabled.ask(1, "question", &[0, 1, 2, 3, 4, 5]).is_none());
        assert!(disabled.permutation(6).is_none());
        let mut reader = BoundedReader::new(
            &rows,
            &ROLES,
            |_| true,
            || Some("001122334455".to_owned()),
            |count| Some((0..count).collect()),
            |stage, _| {
                requests.borrow_mut().push(stage);
                Some("[5,5]".to_owned())
            },
        )
        .unwrap();
        assert!(reader.ask(0, "question", &[0, 1, 2, 3, 4, 5]).is_none());
        assert!(reader.ask(1, "question", &[0, 1, 2, 3, 4, 7]).is_none());
        assert!(reader.ask(1, "question", &[0, 1, 2, 3, 4, 99]).is_none());
        assert!(reader.ask(1, "question", &[0, 1, 2, 3, 4, 4]).is_none());
        assert!(reader.ask(1, "question", &[0, 1, 2, 3, 4, 5]).is_none());
        assert!(reader.permutation(6).is_none());
        assert!(reader.ask(1, "question", &[0, 1, 2, 3, 4, 5]).is_none()); // reused opaque ID
        assert_eq!(*requests.borrow(), vec![1]);
        assert!(BoundedReader::new(
            &rows,
            &["assistant"],
            |_| true,
            || None,
            |_| None,
            |_, _| None
        )
        .is_err());
        let mut invalid_roles = ROLES;
        invalid_roles[0] = "a raw source identity";
        assert!(BoundedReader::new(
            &rows,
            &invalid_roles,
            |_| true,
            || None,
            |_| None,
            |_, _| None
        )
        .is_err());
    }
}
