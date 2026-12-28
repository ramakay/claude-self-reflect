use super::*;
use serde_json::{json, Value};
use std::fs;

const NOW: f64 = 1_797_100_000.;
const AGY: &str = include_str!("../../../tests/fixtures/companion/neon-agy.sh");
const CODEX: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > ../codex-argv
cat > ../codex-stdin
echo '{"type":"thread.started","thread_id":"isolated"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"dream: none"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":11,"cached_input_tokens":3,"output_tokens":5}}'
"#;

struct Rig {
    _home: tempfile::TempDir,
    paths: Paths,
    cwd: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().to_owned());
        let cwd = home.path().join("workspace-a");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(paths.projects.join("a")).unwrap();
        fs::create_dir_all(paths.keep.join("neon")).unwrap();
        fs::create_dir_all(paths.home.join(".gemini/antigravity-cli/log")).unwrap();
        fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        let rig = Self {
            _home: home,
            paths,
            cwd,
        };
        rig.write("reader", "neon");
        rig.write(
            "bridge.json",
            r#"{"on":true,"vendors":["agy","claude","codex"]}"#,
        );
        rig.allow(&[Lane::AgyClaude, Lane::CodexSol, Lane::Host]);
        for (name, body) in [("agy", AGY), ("codex", CODEX)] {
            let bin = rig.paths.home.join(".local/bin").join(name);
            crate::exec_script::write_executable(&bin, body);
        }
        fs::write(rig.paths.projects.join("a/session-a.jsonl"), format!("{}\n", json!({
            "type":"user","message":{"content":"fixture-visible <private>fixture-private</private>\nAPI_TOKEN=synthetic-canary-secret"}
        }))).unwrap();
        rig
    }

    fn write(&self, relative: &str, data: &str) {
        fs::write(self.paths.keep.join(relative), data).unwrap();
    }

    fn allow(&self, lanes: &[Lane]) {
        self.write(CONSENT, &serde_json::to_string(lanes).unwrap());
    }

    fn agy(&self, at: f64, gemini: f64, partners: f64, reset: f64) {
        let group = |name, left| {
            json!({"name": name, "buckets": [
                {"window":"weekly", "left": left, "resets":reset},
                {"window":"five_hour", "left": 1.0, "resets":reset}
            ]})
        };
        self.write(
            agy::FILE,
            &json!({"at":at, "groups":[
                group("Gemini Models", gemini), group(AGY_PARTNERS, partners)
            ]})
            .to_string(),
        );
    }

    fn codex(&self, at: f64, used: f64, credits: bool) {
        let stamp = chrono::DateTime::from_timestamp(at as i64, 0).unwrap();
        let dir = self
            .paths
            .home
            .join(".codex/sessions")
            .join(stamp.format("%Y/%m/%d").to_string());
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rollout-test.jsonl");
        fs::write(
            &file,
            format!(
                "{}\n",
                json!({"type":"event_msg","timestamp":at,"payload":{
                    "type":"token_count","rate_limits":{"limit_id":"codex",
                    "credits":{"has_credits":credits,"unlimited":false},
                    "primary":{"window_minutes":300,"used_percent":3.0},
                    "secondary":{"window_minutes":10080,"used_percent":used,"resets_at":at + 3600.}}
                }})
            ),
        )
        .unwrap();
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs_f64(at))
            .unwrap();
    }

    fn lead(&self, cwd: &Path, provider: &str, model: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(2);
        scope::folder_rooms::add(&self.paths.keep, &self.paths.home, cwd, deadline).unwrap();
        let (room, _) = scope::resolve_room_in(&self.paths.keep, cwd, deadline).unwrap();
        let dir = self.paths.keep.join("bridge-leads");
        fs::create_dir_all(&dir).unwrap();
        let session = format!("lead-{room}");
        let origin = json!({"provider":provider,"session":session,"worktree":cwd});
        fs::write(dir.join(blake3::hash(room.as_bytes()).to_hex().as_str()), json!({
            "room":room, "lead":origin, "launchers":{}, "since":NOW, "ended":false,
            "closing_note":"", "handoff":"", "pending":false,
            "info":{"origin":origin,"harness":provider,"role":"lead","label":"fixture","model":model}
        }).to_string()).unwrap();
        let found = lead::room_roles(&self.paths.keep, &room)
            .0
            .expect("room lead fixture");
        assert_eq!(found.model.as_deref(), Some(model));
        session
    }

    fn plan(&self, at: f64) -> Plan {
        plan(self.paths.clone(), &self.cwd, "session-a", at, true)
    }

    fn status(&self) -> Value {
        history::status(&self.paths)
    }
}

#[tokio::test]
async fn reported_outage_reaches_approved_agy_then_codex_and_recovers() {
    let r = Rig::new();
    r.lead(&r.cwd, "codex", "gpt-6-astra");
    r.agy(NOW, 0.139, 1., NOW + 3600.);
    r.codex(NOW, 4., false);
    crate::companion::forecast::record(
        &r.paths.keep,
        NOW,
        &json!({
            "seven_day":{"used_percentage":85.0,"resets_at":NOW + 3600.}
        }),
    );
    let first = r.plan(NOW);
    assert_eq!(first.lane, Some(Lane::AgyClaude));
    let remote = first.remote.clone().unwrap();
    assert!(first.record(true).unwrap());
    remote
        .seat
        .read_routed("session-a", "Read fixture", NOW, &remote, None)
        .await
        .unwrap();
    let agy_argv = fs::read_to_string(r.paths.keep.join("neon/argv")).unwrap();
    assert!(agy_argv.contains("claude-opus-5-5-high"));
    assert!(agy_argv.contains("\"useG1Credits\":false"));
    assert!(r
        .paths
        .keep
        .join("neon/agy-claude/sessions/session-a.json")
        .is_file());
    assert!(!r.paths.keep.join("neon/sessions/session-a.json").exists());

    // An exhausted second pool forces the plan-backed Codex reader, even with a GPT lead.
    r.agy(NOW + 181., 0.139, 0.11, NOW + 3600.);
    let next = r.plan(NOW + 181.);
    assert_eq!(next.lane, Some(Lane::CodexSol));
    let remote = next.remote.clone().unwrap();
    assert!(next.record(true).unwrap());
    let reply = remote
        .seat
        .read_routed("session-a", "Read fixture", NOW + 181., &remote, None)
        .await
        .unwrap();
    assert_eq!(reply["usage"]["input_tokens"], 8);
    let codex_argv = fs::read_to_string(r.paths.keep.join("neon/codex-argv")).unwrap();
    for arg in [
        "gpt-6.2-sol",
        "read-only",
        "forced_login_method=\"chatgpt\"",
        "--ephemeral",
    ] {
        assert!(codex_argv.lines().any(|line| line == arg), "{arg}");
    }
    for output in ["stdin", "codex-stdin"] {
        let sent = fs::read_to_string(r.paths.keep.join("neon").join(output)).unwrap();
        assert!(sent.contains("fixture-visible"));
        assert!(!sent.contains("fixture-private"));
        assert!(!sent.contains("synthetic-canary-secret"));
    }
    assert!(!r.plan(NOW + 182.).record(true).unwrap());
    r.agy(NOW + 362., 0.95, 1., NOW + 7200.);
    let recovered = r.plan(NOW + 362.);
    assert_eq!(recovered.lane, Some(Lane::Neon));
    assert!(recovered.record(true).unwrap());
    let status = r.status();
    let transitions = status["transitions"].as_array().unwrap();
    assert_eq!(transitions.len(), 3);
    assert_eq!(transitions[0]["from_family"], "gemini");
    assert_eq!(transitions[0]["to_family"], "claude");
    assert!((transitions[0]["quota"][0]["left_pct"].as_f64().unwrap() - 13.9).abs() < 1e-6);
    assert!(!status.to_string().contains("session-a"));
}

#[test]
fn rooms_use_current_model_family_and_share_transition_history() {
    let r = Rig::new();
    let other = r.paths.home.join("workspace-b");
    fs::create_dir_all(&other).unwrap();
    r.lead(&r.cwd, "codex", "gpt-6-astra");
    r.lead(&other, "agy", "claude-opus-5-5-high");
    r.agy(NOW, 0.139, 1., NOW + 3600.);
    r.codex(NOW, 4., false);
    std::thread::scope(|s| {
        let a = s.spawn(|| {
            let plan = r.plan(NOW);
            assert_eq!(plan.session.lead, Some(Family::Gpt));
            assert_eq!(plan.lane, Some(Lane::AgyClaude));
            plan.record(true).unwrap();
        });
        let b = s.spawn(|| {
            let plan = plan(r.paths.clone(), &other, "session-b", NOW, true);
            assert_eq!(plan.session.lead, Some(Family::Claude));
            assert_eq!(plan.lane, Some(Lane::CodexSol), "{}", json!(plan.quota));
            plan.record(true).unwrap();
        });
        a.join().unwrap();
        b.join().unwrap();
    });
    let agy_lead = r.lead(&r.cwd, "agy", "claude-opus-5-5-high");
    let changed = r.plan(NOW + 181.);
    assert_eq!(changed.lane, Some(Lane::CodexSol));
    assert!(changed.record(true).unwrap());
    assert!(r.plan(NOW + 182.).record(false).unwrap());
    let status = r.status();
    let transitions = status["transitions"].as_array().unwrap();
    assert_eq!(transitions.len(), 3);
    assert_ne!(transitions[0]["room"], transitions[1]["room"]);
    assert_ne!(transitions[0]["session"], transitions[1]["session"]);
    assert_eq!(transitions[2]["reason"], "lead family changed");

    r.allow(&[Lane::AgyClaude]);
    assert_eq!(r.plan(NOW + 364.).lane, Some(Lane::AgyClaude));

    // A model switch inside the same AGY lead session changes the family immediately.
    r.allow(&[Lane::AgyClaude, Lane::CodexSol]);
    let db_path = crate::bridge::store::default_path(&r.paths.keep);
    crate::bridge::store::BridgeStore::open(&db_path).unwrap();
    rusqlite::Connection::open(db_path)
        .unwrap()
        .execute(
            "INSERT INTO bridge_session_models (session,model) VALUES (?1,?2)",
            rusqlite::params![agy_lead, "gpt-6.2-sol"],
        )
        .unwrap();
    let changed_model = r.plan(NOW + 364.);
    assert_eq!(changed_model.session.lead, Some(Family::Gpt));
    assert_eq!(changed_model.lane, Some(Lane::AgyClaude));
}

#[test]
fn stale_reset_consent_and_disabled_reader_fail_closed() {
    let r = Rig::new();
    r.agy(NOW - 601., 1., 1., NOW + 3600.);
    r.allow(&[]);
    assert!(r.plan(NOW).denied.contains("Gemini meter unavailable"));
    r.agy(NOW - 1., 1., 1., NOW);
    assert!(r.plan(NOW).denied.contains("reset"));
    r.agy(NOW, 1., 1., NOW + 3600.);
    assert_eq!(r.plan(NOW).lane, Some(Lane::Neon));
    r.agy(NOW, 0.139, 1., NOW + 3600.);
    r.allow(&[Lane::AgyClaude]);
    r.write("bridge.json", r#"{"on":true,"vendors":["agy","codex"]}"#);
    let missing_consent = r.plan(NOW);
    assert_eq!(missing_consent.lane, None);
    assert!(missing_consent.record(false).unwrap());
    assert_eq!(effective(&r.paths, &r.cwd, "session-a").unwrap().0, None);
    r.write("reader", "host");
    assert_eq!(r.plan(NOW + 181.).lane, None);

    r.write("reader", "neon");
    r.agy(NOW, 1., 1., NOW + 3600.);
    fs::write(
        r.paths.home.join(".gemini/antigravity-cli/settings.json"),
        r#"{"modelProvider":"gemini"}"#,
    )
    .unwrap();
    assert_eq!(r.plan(NOW + 181.).lane, None);
}

#[test]
fn simultaneous_attempts_produce_one_transition_and_one_start() {
    let r = Rig::new();
    r.agy(NOW, 0.139, 1., NOW + 3600.);
    let a = r.plan(NOW);
    let b = r.plan(NOW);
    let starts = std::thread::scope(|s| {
        let a = s.spawn(|| a.record(true).unwrap());
        let b = s.spawn(|| b.record(true).unwrap());
        usize::from(a.join().unwrap()) + usize::from(b.join().unwrap())
    });
    assert_eq!(starts, 1);
    assert_eq!(r.status()["transitions"].as_array().unwrap().len(), 1);
}

#[test]
fn exhausted_five_hour_capacity_blocks_an_otherwise_healthy_lane() {
    let r = Rig::new();
    r.allow(&[Lane::AgyClaude]);
    r.write(
        agy::FILE,
        &json!({"at":NOW,"groups":[{
            "name":AGY_PARTNERS,"buckets":[
                {"window":"weekly","left":1.,"resets":NOW + 3600.},
                {"window":"five_hour","left":0.02,"resets":NOW + 1000.}
            ]
        }]})
        .to_string(),
    );
    let plan = r.plan(NOW);
    assert_eq!(plan.lane, None);
    let partners = plan
        .quota
        .iter()
        .find(|reading| reading.lane == Lane::AgyClaude)
        .unwrap();
    assert_eq!(partners.status, "five-hour quota floor");
    assert_eq!(partners.five_hour_left_pct, Some(2.));
}

fn assert_native_agy_short_window(lane: Lane) {
    let r = Rig::new();
    let reset = NOW + 1000.;
    let bucket = |window, left, reset: f64| {
        let reset = chrono::DateTime::from_timestamp(reset as i64, 0).unwrap();
        json!({
            "window": window,
            "remaining_fraction": left,
            "reset_time": reset.to_rfc3339(),
        })
    };
    let cases = [
        (
            vec![bucket("5h", 0.02, reset)],
            ("five-hour quota floor", Some(2.), Some(reset)),
        ),
        (
            vec![bucket("5h", 0.02, NOW)],
            ("awaiting reset sample", Some(2.), Some(NOW)),
        ),
        (
            vec![bucket("5h", 0.8, reset)],
            ("available", Some(80.), Some(reset)),
        ),
        (
            vec![bucket("five_hour", 0.8, reset), bucket("5h", 0.02, reset)],
            ("five-hour quota floor", Some(2.), Some(reset)),
        ),
        (
            vec![bucket("five_hour", 0.8, reset), bucket("5h", 0.02, NOW)],
            ("awaiting reset sample", Some(2.), Some(NOW)),
        ),
        (
            vec![bucket("five_hour", 0.02, reset), bucket("5h", 0.8, reset)],
            ("available", Some(80.), Some(reset)),
        ),
        (
            vec![bucket("five_hour", 0.02, reset)],
            ("five-hour quota floor", Some(2.), Some(reset)),
        ),
        (vec![], ("available", None, None)),
    ];
    for (mut buckets, expected) in cases {
        buckets.push(bucket("weekly", 1., NOW + 3600.));
        let usage = json!({"groups": [{"name": lane.group(), "buckets": buckets}]});
        let normalized = agy::reading(&usage, None, NOW);
        r.write(agy::FILE, &normalized.to_string());

        let q = quota(&r.paths, lane, None, NOW);
        assert_eq!(q.left_pct, Some(100.));
        assert_eq!(
            (
                q.status.as_str(),
                q.five_hour_left_pct,
                q.five_hour_resets_at,
            ),
            expected,
            "{lane:?} with {normalized}"
        );
    }
}

#[test]
fn native_agy_short_window_for_gemini() {
    assert_native_agy_short_window(Lane::Neon);
}

#[test]
fn native_agy_short_window_for_claude_and_gpt() {
    assert_native_agy_short_window(Lane::AgyClaude);
    assert_native_agy_short_window(Lane::AgyGpt);
}

#[tokio::test]
async fn codex_reader_discards_tool_events_instead_of_using_the_reply() {
    let r = Rig::new();
    r.agy(NOW, 0.1, 0.1, NOW + 3600.);
    r.codex(NOW, 4., false);
    let plan = r.plan(NOW);
    let remote = plan.remote.expect("Codex reader available");
    assert_eq!(remote.lane, Lane::CodexSol);
    let fixture = CODEX.replace(
        "echo '{\"type\":\"thread.started\",\"thread_id\":\"isolated\"}'",
        "echo '{\"type\":\"item.started\",\"item\":{\"type\":\"command_execution\"}}'",
    );
    assert_ne!(fixture, CODEX);
    fs::write(&remote.seat.binary, fixture).unwrap();
    let outcome = remote
        .seat
        .read_routed("session-a", "Read fixture", NOW, &remote, None)
        .await;
    assert_eq!(outcome, Err("reader-error:Codex attempted a tool"));
}

#[tokio::test]
async fn revoking_reader_consent_after_planning_prevents_dispatch() {
    let r = Rig::new();
    r.agy(NOW, 0.1, 1., NOW + 3600.);
    let remote = r.plan(NOW).remote.expect("AGY reader available");
    assert_eq!(remote.lane, Lane::AgyClaude);
    r.allow(&[]);
    let reply = remote
        .seat
        .read_routed("session-a", "Read fixture", NOW, &remote, None)
        .await;
    assert_eq!(reply, Err("neon-denied:reader switched off"));
    assert!(!r.paths.keep.join("neon/calls").exists());
}

#[test]
fn codex_fallback_stays_off_when_the_account_can_spend_credits() {
    let r = Rig::new();
    r.allow(&[Lane::CodexSol]);
    r.agy(NOW, 0.1, 1., NOW + 3600.);
    r.codex(NOW, 4., true);
    let plan = r.plan(NOW);
    assert_eq!(plan.lane, None);
    assert!(plan.quota.iter().any(|reading| {
        reading.lane == Lane::CodexSol && reading.status == "paid credits available"
    }));
}
