//! A default `pull` puts the caller's unacknowledged addressed notes first.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::{pull, BridgePullParams};
use crate::bridge::{
    item::{room_id, ItemKind, Origin, Provider, Trust},
    scope::BoundCaller,
    store::{self, BridgeStore, PublishRequest},
};
use crate::mcp::tool_guards::TEXT_CAP_BYTES;

const ME: &str = "codex-me";
const OTHER: &str = "agy-other";

struct Room {
    _tmp: tempfile::TempDir,
    db: BridgeStore,
    caller: BoundCaller,
    now: f64,
}

fn origin(provider: Provider, session: &str) -> Origin {
    Origin {
        provider,
        session: session.into(),
        worktree: "/repo".into(),
    }
}

impl Room {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let db = BridgeStore::open(&store::default_path(&tmp.path().join("keep"))).unwrap();
        let room = room_id("/repo/.git");
        let now = store::now_secs();
        let me = origin(Provider::Codex, ME);
        for who in [
            &origin(Provider::Claude, "sender"),
            &me,
            &origin(Provider::Agy, OTHER),
        ] {
            store::explicit_join(&db, &room, who, None, now - 500.).unwrap();
        }
        Room {
            _tmp: tmp,
            db,
            caller: BoundCaller { room, origin: me },
            now,
        }
    }

    /// Publish note `n`; a higher `n` is later in both time and sequence.
    fn note(&self, n: usize, from: Origin, to: Option<&str>, padding: usize) -> (i64, String) {
        self.note_with_ttl(n, from, to, padding, None)
    }

    fn note_with_ttl(
        &self,
        n: usize,
        from: Origin,
        to: Option<&str>,
        padding: usize,
        ttl_secs: Option<f64>,
    ) -> (i64, String) {
        let item = self
            .db
            .publish(
                PublishRequest {
                    room: self.caller.room.clone(),
                    origin: from,
                    kind: ItemKind::Decision,
                    summary: format!("note {n}"),
                    data: json!({"padding": "x".repeat(padding)}),
                    to: to.map(str::to_owned),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: format!("note-{n}"),
                    caused_by: None,
                    observed_at: self.now - 400. + n as f64,
                    ttl_secs,
                },
                None,
            )
            .unwrap()
            .item;
        (item.seq, item.id)
    }

    /// Notes `1..=count` from the sender, addressed to me where `mine` says so.
    fn fill(&self, count: usize, mine: &[usize]) -> Vec<(i64, String)> {
        (1..=count)
            .map(|n| {
                let to = mine.contains(&n).then_some(ME);
                self.note(n, origin(Provider::Claude, "sender"), to, 0)
            })
            .collect()
    }

    fn pull(&self, params: BridgePullParams) -> Value {
        let raw = pull(&self.db, &self.caller, params).unwrap();
        assert!(raw.len() <= TEXT_CAP_BYTES);
        serde_json::from_str(&raw).unwrap()
    }

    fn pull_after(&self, seq: i64) -> Value {
        self.pull(BridgePullParams {
            since_seq: Some(seq),
            ..Default::default()
        })
    }
}

fn seqs(page: &Value) -> Vec<i64> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["item"]["seq"].as_i64().unwrap())
        .collect()
}

fn seqs_of(notes: &[(i64, String)], numbers: impl IntoIterator<Item = usize>) -> Vec<i64> {
    numbers.into_iter().map(|n| notes[n - 1].0).collect()
}

#[test]
fn default_pull_puts_my_addressed_notes_first_inside_the_limit() {
    let room = Room::new();
    // The oldest and the newest are mine. The newest is past the 20 note page.
    let notes = room.fill(25, &[1, 25]);

    let page = room.pull(BridgePullParams::default());

    let want = seqs_of(&notes, [25, 1].into_iter().chain(2..=19));
    assert_eq!(
        seqs(&page),
        want,
        "newest of mine, then oldest, then the list"
    );
    assert_eq!(page["items"][0]["item"]["to"], page["session"]);
    assert_eq!(page["more"], true);
    assert_eq!(
        page["next_since_seq"], notes[18].0,
        "cursor follows the list"
    );
}

#[test]
fn default_pull_gives_addressed_notes_at_most_half_the_limit() {
    let room = Room::new();
    let notes = room.fill(30, &[21, 22, 23, 24, 25, 26, 27, 28]);

    // The CLI sends its limit and no cursor or filter.
    let page = room.pull(BridgePullParams {
        limit: Some(10),
        ..Default::default()
    });

    let want = seqs_of(&notes, [28, 27, 26, 25, 24, 1, 2, 3, 4, 5]);
    assert_eq!(seqs(&page), want);
    assert_eq!(page["next_since_seq"], notes[4].0);
}

#[test]
fn default_pull_skips_acked_expired_and_other_sessions_notes() {
    let room = Room::new();
    let notes = room.fill(20, &[]);
    let sender = || origin(Provider::Claude, "sender");
    let (_, acked) = room.note(21, sender(), Some(ME), 0);
    let (sent_by_me, _) = room.note(22, room.caller.origin.clone(), Some(OTHER), 0);
    let (to_other, _) = room.note(23, sender(), Some(OTHER), 0);
    let (open, _) = room.note(24, sender(), Some(ME), 0);
    // Its one second of life ended long ago.
    room.note_with_ttl(25, sender(), Some(ME), 0, Some(1.));
    assert_eq!(room.db.ack(ME, &[acked], room.now).unwrap(), 1);

    let page = room.pull(BridgePullParams::default());

    let mut want = vec![open];
    want.extend(seqs_of(&notes, 1..=19));
    assert_eq!(seqs(&page), want, "not {sent_by_me} or {to_other}");
}

#[test]
fn default_pull_order_does_not_reach_cursor_or_filter_pulls() {
    let room = Room::new();
    let notes = room.fill(25, &[5, 25]);
    let first_twenty = seqs_of(&notes, 1..=20);
    // Mark the addressed notes pulled, as an earlier default pull would.
    room.pull(BridgePullParams::default());

    for params in [
        BridgePullParams {
            since_seq: Some(0),
            ..Default::default()
        },
        BridgePullParams {
            kinds: Some(vec!["decision".into()]),
            ..Default::default()
        },
    ] {
        assert_eq!(seqs(&room.pull(params)), first_twenty);
    }
}

#[test]
fn default_pull_then_sequence_paging_never_skips_a_note() {
    let room = Room::new();
    let mine = [3, 19, 20, 33, 47, 59, 60];
    let notes = room.fill(60, &mine);
    let all = seqs_of(&notes, 1..=60);

    // A walk from a cursor sees each note once, in order.
    let mut walked = Vec::new();
    let mut cursor = 0;
    loop {
        let page = room.pull_after(cursor);
        walked.extend(seqs(&page));
        let Some(next) = page["next_since_seq"].as_i64() else {
            break;
        };
        cursor = next;
    }
    assert_eq!(walked, all);

    // A default page followed by its cursor misses none.
    let first = room.pull(BridgePullParams::default());
    let head = seqs(&first);
    let mut seen: HashMap<i64, usize> = HashMap::new();
    let mut page = first;
    loop {
        for seq in seqs(&page) {
            *seen.entry(seq).or_default() += 1;
        }
        let Some(next) = page["next_since_seq"].as_i64() else {
            break;
        };
        page = room.pull_after(next);
    }
    assert_eq!(head[..7], seqs_of(&notes, [60, 59, 47, 33, 20, 19, 3]));
    let later = seqs_of(&notes, [60, 59, 47, 33, 20, 19]);
    for seq in all {
        // A note moved up from beyond the first page shows again at its own place.
        let want = if later.contains(&seq) { 2 } else { 1 };
        assert_eq!(seen.get(&seq), Some(&want), "seq {seq}");
    }
}

#[test]
fn default_pull_cut_by_size_inside_addressed_notes_does_not_move_the_cursor_past_the_list() {
    let room = Room::new();
    let mut notes = room.fill(3, &[]);
    for n in 4..=6 {
        let sender = origin(Provider::Claude, "sender");
        notes.push(room.note(n, sender, Some(ME), TEXT_CAP_BYTES * 2 / 5));
    }

    let first = room.pull(BridgePullParams::default());

    assert_eq!(seqs(&first), seqs_of(&notes, [6, 5]));
    assert_eq!(first["more"], true);
    assert_eq!(first["next_since_seq"], 0, "no listed note fitted yet");
    let mut walked = Vec::new();
    let mut page = room.pull_after(0);
    loop {
        walked.extend(seqs(&page));
        let Some(next) = page["next_since_seq"].as_i64() else {
            break;
        };
        page = room.pull_after(next);
    }
    assert_eq!(walked, seqs_of(&notes, 1..=6));
}
