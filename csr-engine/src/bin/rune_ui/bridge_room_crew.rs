//! The full scratch room: a Claude lead, two Codex sessions, an agy session, bridge workers in
//! their lanes (one started by a peer, not by the lead), a question that waits, a handoff offer,
//! a note nobody read, a muted peer and a task given to a peer. `crew` is seen from the lead's
//! own panel; in `crewpeer` a Codex session leads and this panel's Claude session is a peer.
use super::super::super::native_cases::pane_home::{self, write_json};
use super::{now, Scratch, HOUR};
use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    store::PublishRequest,
};
use serde_json::json;

const LANES: &str = r#"
schema = 1

[defaults]
timezone = "Etc/UTC"
watch_poll_secs = 30

[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 3

[gates.codex]
kind = "reading"
group = "Codex"
window = "weekly"
min_left_pct = 10
max_age_secs = 3600

[gates.gemini]
kind = "reading"
group = "Gemini Models"
window = "weekly"
min_left_pct = 25
max_age_secs = 3600

[kits.plain]
rules = "/dev/null"
studio = "none"
kickoff = "/dev/null"

[lanes.sol]
provider = "codex"
binary = "/usr/bin/true"
model = "gpt-6-sol"
gates = ["codex"]
kit = "plain"
max_live = 2

[lanes.neon]
provider = "agy"
binary = "/usr/bin/true"
model = "gemini-4-neon-high"
gates = ["gemini"]
kit = "plain"
max_live = 1

[lanes.bulk]
provider = "agy"
binary = "/usr/bin/true"
model = "gemini-4-neon-high"
gates = ["gemini"]
kit = "plain"
max_live = 2
"#;

fn origin(provider: Provider, session: &str) -> Origin {
    Origin {
        provider,
        session: session.into(),
        worktree: pane_home::repo().to_string_lossy().into_owned(),
    }
}

impl Scratch<'_> {
    pub(super) fn say(
        &self,
        from: (Provider, &str),
        kind: ItemKind,
        words: &str,
        to: Option<&str>,
        ago: f64,
    ) {
        self.db
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: origin(from.0, from.1),
                    kind,
                    summary: words.into(),
                    data: json!({}),
                    to: to.map(str::to_owned),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: words.into(),
                    caused_by: None,
                    observed_at: now() - ago,
                    ttl_secs: None,
                },
                Some(&self.paths.keep),
            )
            .unwrap();
    }

    /// A live bridge run in `lane`, started by `by`, whose session is in the room.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run(
        &mut self,
        id: &str,
        lane: &str,
        worker: (Provider, &str),
        label: &str,
        by: (Provider, &str),
        brief: &str,
        note: &str,
    ) {
        let dir = self.paths.home.join(format!("runs/{id}"));
        std::fs::create_dir_all(dir.join("outbox")).unwrap();
        std::fs::write(dir.join("brief.md"), brief).unwrap();
        std::fs::write(dir.join("outbox/001.md"), note).unwrap();
        self.join(worker.0, worker.1, label, now() - 15.);
        // As the engine keeps it: the run follows the room's lead, and the lead's record
        // remembers who started it.
        let record = self
            .paths
            .keep
            .join("bridge-leads")
            .join(blake3::hash(self.room.as_bytes()).to_hex().as_str());
        let mut lead: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        lead["launchers"][id] = json!(origin(by.0, by.1));
        write_json(&record, &lead);
        let state = json!({
            "id": id, "lane": lane, "worktree": pane_home::repo(), "directory": dir,
            "label": label, "room": self.room, "lead": origin(by.0, by.1), "task_key": id,
            "conversation": worker.1, "provider": worker.0, "model": "", "created": now() - 1500.,
            "pid": self.pid.0, "start": self.pid.1, "supervisor": [self.pid.0, self.pid.1],
            "argv": "", "state": "running", "detail": "", "last_item": "", "grants": [],
            "before": [], "after": [], "attempt": 1
        });
        write_json(
            &self
                .paths
                .keep
                .join("bridge-control")
                .join(id)
                .join("state.json"),
            &state,
        );
        write_json(&dir.join("state.json"), &state);
        self.working(worker.0, worker.1, now() - 1500.);
    }
}

pub(super) fn fill(s: &mut Scratch, peer_leads: bool) {
    use Provider::{Agy, Claude, Codex};
    let me = "sess-now";
    let review = "01a29eb7-e2fa-7e81-8736-9532fddae9c9";
    let ship = "01a29f10-77aa-7c02-9b1e-1f0c55d0aa41";
    let scout = "7be1c0de-0000-4000-8000-00000000a917";
    std::fs::write(s.paths.keep.join("bridge.toml"), LANES).unwrap();
    std::fs::write(s.paths.keep.join("reader"), "neon").unwrap();
    s.join(Claude, me, "Release 10.1.6", now() - 30.);
    s.join(Codex, review, "Review the search order", now() - 20.);
    s.join(Codex, ship, "Installer fix", now() - 400.);
    s.join(Agy, scout, "Docs scout", now() - 45.);
    let lead = if peer_leads {
        (Codex, review)
    } else {
        (Claude, me)
    };
    s.lead(lead.0, lead.1);
    s.working(Claude, me, now() - 12. * 60.);
    s.working(Codex, review, now() - 4. * 60.);
    s.child(
        Claude,
        me,
        "a1",
        None,
        "Compare both Bridge pages row by row",
        720.,
        None,
    );
    s.child(
        Claude,
        me,
        "g1",
        Some("a1"),
        "Take the pictures at the owner's size",
        200.,
        None,
    );
    s.child(
        Claude,
        me,
        "a2",
        None,
        "Read the release notes",
        900.,
        Some(300.),
    );
    s.child(
        Codex,
        review,
        "r1",
        None,
        "Audit the ranking table",
        240.,
        None,
    );
    s.run(
        "0ae18241-02f2-4048-be31-204ba55e4455",
        "sol",
        (Codex, "01a2a000-1111-7e00-8000-00000000501a"),
        "Quick ranking",
        lead,
        "## Build\n1. Read the scores\n2. Write the table\n3. Test both sizes\n",
        "- [x] 1. Read the scores\nThe scores are read. The table is next.\n",
    );
    s.run(
        "0ae18241-02f2-4048-be31-204ba55e4466",
        "bulk",
        (Agy, "9c1f0000-2222-4e00-8000-00000000b01c"),
        "Alias table",
        (Codex, review),
        "## Build\n1. Collect the names\n2. Merge them\n3. Check for doubles\n4. Report\n",
        "milestones done: 2\nMerged 212 names. Looking for doubles.\n",
    );
    s.say(
        lead,
        ItemKind::Task,
        "Check the search order against the last release",
        Some(if peer_leads { me } else { review }),
        1500.,
    );
    s.say(
        (Agy, scout),
        ItemKind::Decision,
        "The install page keeps one command",
        None,
        260.,
    );
    s.say(
        (Codex, review),
        ItemKind::Ask,
        "Do we keep the old order when two scores are equal?",
        Some(me),
        50.,
    );
    s.db.mute_session(ship, Some(now() + 0.7 * HOUR), now())
        .unwrap();
    write_json(
        &s.paths.keep.join("model-limits.json"),
        &json!({"on": true}),
    );
    write_json(
        &s.paths.keep.join("claude-usage.json"),
        &json!({"at": now() - 60., "scoped": [{"model": "Fable", "used": 92., "resets": now() + 86400.,
            "of_week": 46., "allowance": 50.}]}),
    );
    write_json(
        &s.paths.keep.join("agy-usage.json"),
        &json!({"at": now() - 60., "groups": [
            {"name": "Gemini Models", "buckets": [
                {"window": "weekly", "left": 0.71, "resets": now() + 86400.},
                {"window": "5h", "left": 0.99, "resets": now() + 7200.}]},
            {"name": "Codex", "buckets": [
                {"window": "weekly", "left": 0.64, "resets": now() + 200000.}]}]}),
    );
}
