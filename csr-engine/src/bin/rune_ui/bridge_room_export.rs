//! Scratch bridge rooms for the map's stills and tests, written through the real store into
//! a scratch home. `CSR_ROOMS=full,empty,one,nine,nolead,three` picks them; each line
//! `STATE room-<name> <home>` is what `tools/look.py` reads.
use super::super::native_cases::pane_home::{self, state_home, write_json, NOW};
use csr_engine::bridge::{
    agents::{AgentKey, AgentRecord},
    item::{Origin, Provider},
    scope,
    store::{self, BridgeStore},
};
use csr_engine::companion::paths::Paths;
use serde_json::json;
use std::time::{Duration, Instant};

#[path = "bridge_room_crew.rs"]
mod crew;
#[path = "bridge_page_tests.rs"]
mod page_tests;

const HOUR: f64 = 3600.;

/// The fixed clock of the stills, or the real one for a CPU run (`CSR_ROOM_NOW=1`), whose
/// panel reads the real clock.
fn now() -> f64 {
    if std::env::var_os("CSR_ROOM_NOW").is_none() {
        return NOW;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(NOW, |d| d.as_secs_f64())
}

pub(crate) struct Room {
    pub home: tempfile::TempDir,
    pub paths: Paths,
}

struct Scratch<'a> {
    db: &'a BridgeStore,
    paths: &'a Paths,
    room: String,
    pid: (u32, i64),
    threads: Vec<serde_json::Value>,
}

impl Scratch<'_> {
    fn join(&mut self, provider: Provider, sid: &str, name: &str, seen: f64) {
        let origin = Origin {
            provider,
            session: sid.into(),
            worktree: pane_home::repo().to_string_lossy().into_owned(),
        };
        store::explicit_join(self.db, &self.room, &origin, Some(self.pid), seen).unwrap();
        match provider {
            Provider::Claude => write_json(
                &self.paths.home.join(format!(".claude/sessions/{sid}.json")),
                &json!({"sessionId": sid, "name": name, "pid": self.pid.0}),
            ),
            Provider::Codex => self.threads.push(json!({"id": sid, "thread_name": name})),
            Provider::Pi => {}
            Provider::Agy => {}
        }
    }

    fn working(&self, provider: Provider, sid: &str, since: f64) {
        let origin = Origin {
            provider,
            session: sid.into(),
            worktree: pane_home::repo().to_string_lossy().into_owned(),
        };
        self.db
            .begin_turn(
                &self.room,
                &origin,
                "turn-1",
                Some("Working on the pane."),
                since,
            )
            .unwrap();
    }

    /// `quiet` is how long since the child last wrote; `done` how long ago it finished.
    #[allow(clippy::too_many_arguments)]
    fn child(
        &self,
        provider: Provider,
        parent: &str,
        id: &str,
        under: Option<&str>,
        desc: &str,
        age: f64,
        done: Option<f64>,
    ) {
        let key = AgentKey {
            parent_session: parent.into(),
            agent_id: id.into(),
        };
        let mut rec = AgentRecord::new(key.clone(), provider, &self.room, now() - age);
        rec.description = Some(desc.into());
        rec.model = Some(
            match provider {
                Provider::Claude => "claude-sonnet-5",
                Provider::Codex => "gpt-6-sol",
                Provider::Pi => "unknown",
                Provider::Agy => "gemini-4-neon",
            }
            .into(),
        );
        rec.parent_agent = under.map(str::to_owned);
        rec.depth = if under.is_some() { 2 } else { 1 };
        rec.last_seen = now() - done.unwrap_or(5.);
        assert!(self.db.upsert_agent(&rec).unwrap(), "{id} was not kept");
        if let Some(done) = done {
            assert!(self
                .db
                .finish_agent(&key, now() - done, Some("Done."))
                .unwrap());
        }
    }

    fn lead(&self, provider: Provider, sid: &str) {
        let origin = json!({"provider": provider, "session": sid,
            "worktree": pane_home::repo().to_string_lossy()});
        let file = self
            .paths
            .keep
            .join("bridge-leads")
            .join(blake3::hash(self.room.as_bytes()).to_hex().as_str());
        write_json(
            &file,
            &json!({"lead": origin, "info": null, "launchers": {}, "since": now() -HOUR,
                "ended": false, "closing_note": "", "handoff": "", "pending": false,
                "room": self.room}),
        );
    }
}

pub(crate) fn room(name: &str) -> Room {
    let (home, paths) = state_home(if matches!(name, "chat" | "chat200") {
        "06-after"
    } else {
        "02-running"
    });
    scope::set_enabled(
        &paths.keep,
        true,
        "test",
        if matches!(name, "chat" | "chat200") {
            &[]
        } else {
            &[Provider::Claude, Provider::Codex, Provider::Agy]
        },
    )
    .unwrap();
    let (room, _) =
        scope::resolve_room(&pane_home::repo(), Instant::now() + Duration::from_secs(5)).unwrap();
    let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
    // A process that outlives this test, so no enrolled session is reaped: an own `sleep`,
    // gone by itself after `CSR_ROOM_LIVES` seconds.
    // Left to run on past this test, which ends first.
    #[allow(clippy::zombie_processes)]
    let sleeper = std::process::Command::new("/bin/sleep")
        .arg(std::env::var("CSR_ROOM_LIVES").unwrap_or_else(|_| "60".into()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("sleep");
    let info = scope::ancestor_chain(sleeper.id());
    let pid = (sleeper.id(), info.first().expect("sleeper").started_at_us);
    let mut s = Scratch {
        db: &db,
        paths: &paths,
        room,
        pid,
        threads: vec![],
    };
    use Provider::{Claude, Codex};
    let me = "sess-now";
    let crewed = matches!(name, "crew" | "crewpeer" | "crewunread" | "crowd");
    if crewed {
        crew::fill(&mut s, name == "crewpeer");
    }
    if name == "crewunread" {
        std::fs::remove_file(paths.keep.join("agy-usage.json")).unwrap();
    }
    if name == "crowd" {
        // Fourteen sessions: two more at work, the rest quiet or away.
        for i in 0..8 {
            let sid = format!("01a2b{i:03}-0000-7000-8000-000000000{i:03}");
            let seen = if i < 5 { 40. * i as f64 } else { 9. * HOUR };
            s.join(Codex, &sid, &format!("Lab run {}", i + 1), now() - seen);
            if i < 2 {
                s.working(Codex, &sid, now() - 300.);
            }
        }
    }
    if !matches!(name, "empty" | "real") && !crewed {
        s.join(Claude, me, "Rune panel", now() - 30.);
    }
    if !matches!(name, "empty" | "nolead" | "real") && !crewed {
        s.lead(Claude, me);
    }
    if matches!(name, "chat" | "chat200") {
        use csr_engine::bridge::item::{ItemKind, Trust};
        use csr_engine::bridge::store::PublishRequest;
        use Provider::Agy;
        s.join(Claude, me, "Release review", now() - 30.);
        s.join(Codex, "chat-codex", "Search tests", now() - 1800.);
        s.join(Agy, "chat-agy", "Docs scout", now() - 900.);
        s.child(
            Codex,
            "chat-codex",
            "chat-child",
            None,
            "Index audit",
            300.,
            None,
        );
        s.working(Claude, me, now() - 600.);
        s.working(Codex, "chat-codex", now() - 570.);
        let entries = [
            ((Codex, "chat-codex"), ItemKind::Ask, "Should the equal scores keep their original order?", Some(me), 4.),
            ((Claude, me), ItemKind::Answer, "Yes. Keep the original order when scores tie.", Some("chat-codex"), 14.),
            ((Claude, me), ItemKind::Decision, "Also keep the old aliases for this release. The longer version of the note covers the fallback when an index is missing, including records created before the change. The full note remains available when pressed.", None, 25.),
            ((Agy, "chat-agy"), ItemKind::Decision, "The install page now has one command.", None, 40.),
            ((Agy, "chat-agy"), ItemKind::Task, "Review the new screenshots in both themes.", None, 50.),
            ((Codex, "chat-codex"), ItemKind::Answer, "The ranking cases are green.", None, 65.),
            ((Codex, "chat-codex"), ItemKind::Decision, "I kept the stable sort.", None, 75.),
            ((Claude, me), ItemKind::Task, "Check the installer with a scratch home.", Some("chat-agy"), 95.),
            ((Agy, "chat-agy"), ItemKind::Answer, "I have the three vendor marks.", None, 250.),
            ((Agy, "chat-agy"), ItemKind::Decision, "The article needs a short caption.", None, 260.),
            ((Agy, "chat-agy"), ItemKind::Decision, "The old link still works.", None, 270.),
            ((Codex, "chat-codex"), ItemKind::Decision, "The fixture contains every input family.", None, 510.),
        ];
        for (from, kind, words, to, age) in entries {
            s.say(from, kind, words, to, age);
        }
        for i in 0..8 {
            let path = format!("src/ranking/case-{i}.rs");
            db.publish(PublishRequest {
                room: s.room.clone(),
                origin: Origin { provider: Codex, session: "chat-codex".into(), worktree: pane_home::repo().to_string_lossy().into_owned() },
                kind: ItemKind::FileChanged, summary: format!("Edited {path}"),
                data: json!({"path": path, "agent": {"id": "chat-child", "desc": "Index audit"}}),
                to: None, body: None, enforce_body_cap: true, trust: Trust::Observed,
                event_key: format!("chat-edit-{i}"), caused_by: None, observed_at: now() - 130. - i as f64, ttl_secs: None,
            }, Some(&paths.keep)).unwrap();
        }
        db.publish(
            PublishRequest {
                room: s.room.clone(),
                origin: Origin {
                    provider: Claude,
                    session: me.into(),
                    worktree: pane_home::repo().to_string_lossy().into_owned(),
                },
                kind: ItemKind::Decision,
                summary: "Lead moved from Codex to Claude".into(),
                data: json!({"lead_move": {"from_name": "Codex", "to_name": "Claude", "term": 3}}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "chat-lead-change".into(),
                caused_by: None,
                observed_at: now() - 450.,
                ttl_secs: None,
            },
            Some(&paths.keep),
        )
        .unwrap();
        if name == "chat200" {
            for i in 0..200 {
                s.say((Codex, "chat-codex"), ItemKind::Decision,
                    &format!("Ranking observation {i}: the test fixture keeps the complete input and its receipt."),
                    None, 1. + i as f64 / 3.);
            }
        }
    }
    if matches!(name, "full" | "nolead" | "nine" | "three" | "long") {
        s.join(
            Codex,
            "c0de-review",
            if name == "long" {
                "Review Carbon High brief for the next release of everything"
            } else {
                "Review Carbon"
            },
            now() - 20.,
        );
        s.join(Codex, "c0de-ship", "CSR 10.1.6", now() - 90.);
    }
    if matches!(name, "full" | "nolead" | "nine") {
        s.working(Claude, me, now() - 12. * 60.);
        s.working(Codex, "c0de-review", now() - 4. * 60.);
        for (id, desc, age) in [
            (
                "a1",
                "Build the Bridge node map and fix the card's padding",
                720.,
            ),
            ("a2", "Goals card and idle CPU", 540.),
            ("a3", "Read the Warp image map and write the report", 300.),
            ("a4", "Run the ghost scenarios", 60.),
        ] {
            s.child(Claude, me, id, None, desc, age, None);
        }
        for (id, desc, done) in [
            ("d1", "Check contrast on every surface", 500.),
            ("d2", "Film the menu at 60 frames", 900.),
            ("d3", "Count pixels after a split move", 1300.),
        ] {
            s.child(Claude, me, id, None, desc, done + 400., Some(done));
        }
        s.child(
            Claude,
            me,
            "g1",
            Some("a1"),
            "Measure the paddings in points",
            200.,
            None,
        );
        s.child(
            Claude,
            me,
            "g2",
            Some("a1"),
            "Draw the scratch room fixture",
            100.,
            None,
        );
        s.child(
            Codex,
            "c0de-review",
            "r1",
            None,
            "Audit the layout for crossing lines",
            240.,
            None,
        );
        s.child(
            Codex,
            "c0de-review",
            "r2",
            None,
            "Second read of the parity table",
            600.,
            Some(200.),
        );
    }
    if name == "three" {
        s.working(Claude, me, now() - 12. * 60.);
        for (id, desc) in [
            ("a1", "Map"),
            ("a2", "Goals"),
            ("a3", "Warp"),
            ("a4", "Ghosts"),
        ] {
            s.child(Claude, me, id, None, desc, 300., None);
        }
        s.child(Codex, "c0de-review", "r1", None, "Audit", 240., None);
        s.child(Codex, "c0de-review", "r2", None, "Parity", 200., None);
    }
    if matches!(name, "full" | "nolead" | "nine") {
        s.join(Codex, "c0de-away", "Carbon High brief", now() - 20. * HOUR);
    }
    if name == "nine" {
        for i in 4..9 {
            s.join(
                Codex,
                &format!("c0de-{i}"),
                &format!("Helper {i}"),
                now() - 100. * i as f64,
            );
        }
    }
    if let Some(n) = name
        .strip_prefix("members")
        .and_then(|n| n.parse::<usize>().ok())
    {
        for i in 1..n {
            let title = [
                "Review Carbon",
                "CSR 10.1.6",
                "Goals",
                "Warp report",
                "Parity",
                "Films",
            ];
            s.join(
                Codex,
                &format!("c0de-m{i}"),
                title[(i - 1) % title.len()],
                now() - 30. * i as f64,
            );
        }
        s.working(Claude, me, now() - 12. * 60.);
        s.child(Claude, me, "a1", None, "Map", 300., None);
        s.child(Claude, me, "a2", None, "Goals", 200., None);
    }
    // A copy of a real room's names and agent descriptions, when `CSR_REAL_ROOM` names one.
    // Its unfinished agents are drawn as working.
    if name == "real" {
        let file = std::env::var("CSR_REAL_ROOM").expect("CSR_REAL_ROOM");
        let room: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(file).expect("real room")).expect("json");
        let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
        for (n, member) in room.iter().enumerate() {
            let provider = if member["provider"] == "codex" {
                Codex
            } else {
                Claude
            };
            let sid = if n == 0 {
                me.to_owned()
            } else {
                text(&member["sid"])
            };
            let age = member["age"].as_f64().unwrap_or(0.);
            s.join(provider, &sid, &text(&member["name"]), now() - age);
            if n == 0 {
                s.lead(provider, &sid);
                s.working(provider, &sid, now() - 12. * 60.);
            }
            for a in member["agents"].as_array().into_iter().flatten() {
                s.child(
                    provider,
                    &sid,
                    &text(&a["id"]),
                    a["under"].as_str(),
                    &text(&a["desc"]),
                    a["age"].as_f64().unwrap_or(60.),
                    a["done"].as_f64(),
                );
            }
        }
    }
    // Words too long for two lines.
    if name == "long" {
        s.working(Claude, me, now() - 12. * 60.);
        s.child(
            Claude,
            me,
            "w1",
            None,
            "Rebuild the whole retrieval pipeline, rerun every benchmark set twice and write \
             down what each run changed against the last release",
            300.,
            None,
        );
    }
    let threads: Vec<String> = s.threads.iter().map(ToString::to_string).collect();
    std::fs::create_dir_all(paths.home.join(".codex")).unwrap();
    std::fs::write(
        paths.home.join(".codex/session_index.jsonl"),
        threads.join("\n") + "\n",
    )
    .unwrap();
    if matches!(name, "full" | "nolead" | "nine") {
        std::fs::write(paths.keep.join("reader"), "neon").unwrap();
    }
    Room { home, paths }
}

/// The details' button mutes the one session it names, and takes the mute back.
#[test]
fn the_map_mutes_one_session_and_takes_it_back() {
    use csr_engine::companion::bridge_view::toggle_mute;
    let room = room("three");
    let repo = pane_home::repo();
    let press = |session: &str| toggle_mute(&room.paths.keep, &repo, "sess-now", session, now());
    assert_eq!(press("c0de-ship").as_deref(), Some("Muted Codex for 1h."));
    let db = BridgeStore::open(&store::default_path(&room.paths.keep)).unwrap();
    let muted = |sid: &str| db.session_by_id(sid).unwrap().unwrap().muted_until;
    assert!(muted("c0de-ship").is_some_and(|until| until > now()));
    assert!(
        muted("c0de-review").is_none(),
        "the other peer is left alone"
    );
    assert_eq!(press("c0de-ship").as_deref(), Some("Unmuted Codex."));
    assert!(muted("c0de-ship").is_none());
    assert_eq!(
        press("sess-now"),
        None,
        "this session is not muted from here"
    );
}

#[test]
#[ignore = "writes scratch rooms for tools/look.py"]
fn export_bridge_rooms() {
    let wanted = std::env::var("CSR_ROOMS").unwrap_or_else(|_| "full".into());
    for name in wanted.split(',') {
        let room = room(name);
        let _ = &room.paths;
        println!("STATE room-{name} {}", room.home.keep().display());
    }
}
