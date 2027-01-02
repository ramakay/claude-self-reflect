//! The band's tests: the removed TypeScript companion's, one for one by name,
//! and the rest of what the band does. The two that need a dream on screen
//! (`the_dim_4_on_a_dream...`, `a_dream_waits_while_you_should_know_asks...`) live with the
//! dreamer's rig, `dreamer/tests.rs`, which has the dreamer to make the dream.

pub(crate) mod kit;

use super::*;
use crate::companion::{
    app::{
        state::show,
        touch::{self, Files, NoteSource},
    },
    relay::{
        dispatch::testing::{fixture_in, Fixture},
        host::fake::World,
    },
    store::MACHINE,
};
use kit::{band, gear, press, row, Gear, CLAUDE_MD};

fn note() -> Value {
    json!({
        "id": "shift:src/hooks/mod.rs:ca5655a841fb:d8fe3a96",
        "kind": "shift",
        "file": "src/hooks/mod.rs",
        "line": "`dispatch_hook` in mod.rs changed in ca5655a on 09-17, after your 09-14 session \
            worked on it.",
        "title": "Your 09-14 work on dispatch_hook has changed since",
        "text": "On 09-14 you asked “switch to main”. That session worked on `dispatch_hook`.",
        "sketch": ["09-14  ● your session", "09-17  ▲ ca5655a  dispatch_hook"],
        "symbol": "dispatch_hook",
        "oid": "ca5655a841fb",
        "conversation": "d8fe3a96-e6f8",
        "at": 1,
    })
}

fn term_note() -> Value {
    json!({
        "id": "term:quokka", "kind": "term", "file": "",
        "line": "You said “quokka” in 2 sessions and Claude looked it up each time. \
            Define it once?",
        "title": "Define “quokka” once",
        "text": "- quokka: said in 2 sessions, each time Claude looked it up (e.g. “call quokka \
            now”). Edit this line to say what you mean.",
        "sketch": [], "symbol": null, "oid": null, "conversation": "", "at": 1,
    })
}

/// A disk with nothing on it: an edit's file was not there.
struct Bare;

impl Files for Bare {
    fn stat(&self, _path: &str) -> Option<(bool, u64)> {
        None
    }

    fn read(&self, _path: &str) -> Option<String> {
        None
    }
}

struct Rig {
    fx: Fixture,
    table: Table,
    gear: Gear,
}

fn rig_in(world: World) -> Rig {
    let source: NoteSource = Arc::new(move |_file, _sid, _payload| {
        Box::pin(async { Some(json!({ "notes": [note()], "candidates": 1 })) })
    });
    let gear = gear();
    let mut table = Table::new();
    register_with(&mut table, gear.seams.clone());
    touch::register_with(&mut table, source, Arc::new(Bare));
    register_late(&mut table);
    Rig {
        fx: fixture_in(world, "sess-1"),
        table,
        gear,
    }
}

fn rig() -> Rig {
    rig_in(World::default())
}

impl Rig {
    fn cx(&self) -> Ctx {
        self.fx.cx.clone()
    }

    fn view(&self) -> Option<Value> {
        row(&self.fx, "view")
    }

    async fn band(&self) -> kit::Drawn {
        band(&self.table, &self.fx.cx).await
    }

    async fn press(&self, label: &str) {
        assert!(
            press(&self.table, &self.fx.cx, label).await,
            "a button {label}"
        );
    }

    fn toasts(&self) -> Vec<String> {
        self.fx.host.seen.lock().unwrap().toasts.clone()
    }

    fn answers(&self) -> Vec<String> {
        let list = row_of(&self.fx, MACHINE, "answers");
        let rows = list.as_array().cloned().unwrap_or_default();
        rows.iter()
            .map(|r| r["answer"].as_str().unwrap_or("").to_string())
            .collect()
    }
}

fn row_of(fx: &Fixture, sid: &str, key: &str) -> Value {
    fx.cx.store.get(sid, key).unwrap().unwrap_or(Value::Null)
}

// ---------------------------------------------------------------- the coaching note

async fn coached(r: &Rig) {
    show(&r.cx(), &term_note(), "Coaching").unwrap();
    assert!(r.band().await.has("You said “quokka”"));
}

#[tokio::test]
async fn the_coaching_note_writes_one_line_under_terms_only_when_the_person_presses_1() {
    let r = rig();
    r.gear
        .machine
        .put(CLAUDE_MD, "# Prefs\n\n## Core\n- be brief\n");
    coached(&r).await;
    let shown = r.band().await;
    assert_eq!(shown.labels(), ["Add to CLAUDE.md", "Dismiss"]);
    assert!(r.gear.machine.writes().is_empty(), "shown is not written");

    r.press("Add to CLAUDE.md").await;
    let want = format!(
        "# Prefs\n\n## Core\n- be brief\n\n## Terms\n{}\n",
        term_note()["text"].as_str().unwrap()
    );
    assert_eq!(r.gear.machine.text(CLAUDE_MD), Some(want));
    assert!(r.toasts().iter().any(|text| text.contains("CLAUDE.md")));
    assert!(r.view().is_none());
    assert_eq!(r.answers(), ["shown", "added"]);
}
