//! What the old panel says on each page, as plain facts for the new panel's own pages: the session
//! line, who works, what needs a person, the limits, the context, the changes and the work. Every
//! word and number comes from the function the old page calls, so the two never disagree. Nothing
//! is read here but the last known limit of a vendor whose meter is silent (`limits`): the rest is
//! built from the composition of the frame.
use super::{
    array, csr_status, dashboard::needs_you, first_sentence, mark, payback, short, string,
    time_label, turn_line, usage_page, Composition,
};
use crate::bridge::item::Provider;
use crate::bridge::team;
use crate::companion::{
    agents,
    bridge_view::{
        map::{Act, MapCount, MapData},
        BridgeRow, BridgeRunDetail,
    },
    contract, masthead, session_title, vendor_copy,
};
use std::path::Path;
pub(super) mod limits;
pub mod usage_balancer;
pub mod usage_lanes;
pub use limits::{Outlook, Reading, Source, Usage, Week, Window};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub session: Session,
    /// Who is in the room: the Bridge page's own count.
    pub count: MapCount,
    pub crew: Crew,
    /// The background service does not run, or fails.
    pub service: Option<Need>,
    /// What else is wrong.
    pub needs: Vec<Need>,
    /// The newest thing that waits for this session, and the newest note of the room.
    pub ask: Option<Turn>,
    pub news: Option<Turn>,
    pub work: Work,
    pub changes: Vec<Change>,
    pub usage: Usage,
    /// Every plan as a lane: used, the days ahead, and which agent to use.
    pub lanes: usage_lanes::Lanes,
    pub context: Option<Context>,
}

/// The title bar: whose session this is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    /// The conversation's title, or empty.
    pub title: String,
    /// The name of its work, where that says something the title does not.
    pub name: String,
    /// The full session id.
    pub id: String,
    /// What reaches it in its Bridge room, and with which tool; empty outside a room.
    pub address: String,
    pub percent: Option<u8>,
    /// 0 is quiet, 1 is worth a look, 2 is close to full: the old header's two limits.
    pub level: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    Working,
    #[default]
    Quiet,
    Done,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Worker {
    pub provider: String,
    pub name: String,
    pub state: String,
    pub note: String,
    pub stage: Stage,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Crew {
    /// The subagents of this session, from its own record and from the Bridge.
    pub mine: Vec<Worker>,
    /// The Bridge's workers in this room.
    pub runs: Vec<Worker>,
    /// The unfinished subagents of the other sessions in the room.
    pub others: Vec<Worker>,
    /// API workers that run on this computer outside the room.
    pub api: usize,
    pub bridge: bool,
}

/// One thing that is wrong, and the step that clears it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Need {
    pub what: String,
    pub step: String,
    pub service: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Turn {
    pub id: String,
    pub provider: String,
    /// "Codex asks", "agy decided".
    pub who: String,
    pub text: String,
    pub when: String,
}

/// Where the work stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Work {
    pub brief: String,
    pub story: String,
    pub age: String,
    pub kept: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sign {
    Added,
    Removed,
    Risk,
    #[default]
    Changed,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub sign: Sign,
    pub place: String,
    pub now: String,
    pub was: String,
    /// The commit that proves it, or none: nobody checked it.
    pub commit: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// "192k of 1M".
    pub used: String,
    pub percent: u8,
    pub left: String,
    /// Name, tokens in words, and the share of the whole window.
    pub parts: Vec<(&'static str, String, f32)>,
    pub turn: String,
    pub cache: String,
    pub payback: String,
}

/// `keep` is where the companion keeps the readings of the limits.
pub fn build(c: &Composition, map: &MapData, keep: &Path) -> Facts {
    // The service that is down has a line of its own at the top of Home and Usage.
    let (service, needs): (Vec<Need>, Vec<Need>) = needs(c).into_iter().partition(|n| n.service);
    let quota = limits::reads(c, keep);
    Facts {
        session: session(c),
        count: map.room.count,
        crew: crew(c, map),
        service: service.into_iter().next(),
        needs,
        ask: (c.bridge.card.waiting_rows.first())
            .and_then(|&i| c.bridge.rows.get(i))
            .map(|r| turn(r, c.now)),
        news: (c.bridge.card.recent.iter())
            .filter_map(|&i| c.bridge.rows.get(i))
            .find(|r| r.kind != "context_state")
            .map(|r| turn(r, c.now)),
        work: work(c),
        changes: c.shifts.iter().map(change).collect(),
        usage: limits::usage(c, &quota),
        lanes: usage_lanes::read(c, keep, quota),
        context: context(c),
    }
}

fn session(c: &Composition) -> Session {
    let me = c.bridge.team.iter().find(|m| m.you);
    let tokens = c.figure["ctx"]["tokens"].as_f64().filter(|n| *n > 0.);
    let percent = me
        .and_then(|m| m.ctx_percent)
        .or_else(|| contract::context(c).and_then(|f| team::percent_of(f.used, f.max)));
    let level = match tokens {
        Some(n) => u8::from(n >= masthead::ctx_amber()) + u8::from(n >= masthead::ctx_red()),
        None => percent.map_or(0, |p| u8::from(p >= 75) + u8::from(p >= 90)),
    };
    let title = me.map_or("", session_title::title);
    // An invitation is there only for a session that is itself in the live room.
    let joined = me.filter(|_| c.bridge.team_invitation.is_some());
    Session {
        title: title.to_owned(),
        name: me.map_or("", |m| session_title::work(m, title)).to_owned(),
        id: me.map(|m| m.session.clone()).unwrap_or_default(),
        address: joined.map(session_title::address).unwrap_or_default(),
        percent: percent.map(|p| p.min(100) as u8),
        level,
    }
}
impl Session {
    /// What the copy icon puts on the clipboard.
    pub fn to_paste(&self) -> String {
        session_title::to_paste(&self.title, &self.name, &self.id, &self.address)
    }
}

fn of_agent(a: &agents::Agent, now: f64) -> Worker {
    let since = |ms: f64| super::age_span(now - ms / 1000.);
    let tools = match a.tools {
        0 => String::new(),
        1 => "1 tool".into(),
        n => format!("{n} tools"),
    };
    let (state, stage) = if let Some(done) = &a.completion {
        (format!("finished {} ago", since(done.at)), Stage::Done)
    } else if agents::stalled(a, now) {
        (format!("stalled for {}", since(a.last_at)), Stage::Quiet)
    } else if agents::is_active(a, now) {
        let age = a.started.map(|at| format!(" · {}", since(at)));
        let word = if a.status == "running" {
            "working"
        } else {
            &a.status
        };
        (format!("{word}{}", age.unwrap_or_default()), Stage::Working)
    } else if matches!(a.status.as_str(), "waiting" | "idle") {
        (a.status.clone(), Stage::Quiet)
    } else {
        (a.status.clone(), Stage::Done)
    };
    Worker {
        provider: "claude".into(),
        name: a.description.trim().to_owned(),
        state,
        note: tools,
        stage,
    }
}

/// The run a session is the worker of.
fn run_of<'a>(c: &'a Composition, key: &str) -> Option<&'a BridgeRunDetail> {
    let card = &c.bridge.card;
    let nodes = card.unfolded.iter().chain(&card.nodes);
    nodes
        .filter(|n| n.sessions.iter().any(|s| team::bare(s) == key))
        .find_map(|n| n.run.as_ref())
}

fn crew(c: &Composition, map: &MapData) -> Crew {
    let stage = |act: Act, done: bool| match (act, done) {
        (_, true) => Stage::Done,
        (Act::Working, _) => Stage::Working,
        _ => Stage::Quiet,
    };
    let mut mine: Vec<Worker> = vec![];
    let mut others: Vec<Worker> = vec![];
    let mut ids: Vec<&str> = vec![];
    let own = &c.agents.agents;
    for node in &map.nodes {
        for child in &node.agents {
            // The session's own record counts the tools; the Bridge does not.
            let tools = own.iter().find(|a| a.id == child.id).map(|a| a.tools);
            let bits = [
                if node.you {
                    String::new()
                } else {
                    format!("for {}", node.name)
                },
                child.model.clone(),
                tools
                    .filter(|n| *n > 0)
                    .map(|n| format!("{n} tool{}", if n == 1 { "" } else { "s" }))
                    .unwrap_or_default(),
                child.note.clone().unwrap_or_default(),
            ];
            let one = Worker {
                provider: node.provider.clone(),
                name: child.desc.clone(),
                state: child.state.clone(),
                note: join(&bits),
                stage: stage(child.act, child.finished),
            };
            if node.you {
                ids.push(&child.id);
                mine.push(one);
            } else if !child.finished {
                others.push(one);
            }
        }
    }
    let rest = own.iter().filter(|a| !ids.contains(&a.id.as_str()));
    mine.extend(rest.map(|a| of_agent(a, c.now)));
    let mut runs: Vec<Worker> = c
        .bridge
        .team
        .iter()
        .filter_map(|m| {
            let run = m.run.as_ref()?;
            let key = team::bare(&m.session);
            let node = map.node(key);
            let detail = run_of(c, key);
            let step = detail.and_then(|r| {
                let step = r.current_milestone.clone()?;
                Some(match r.done_count {
                    Some(done) => format!("{step} · {done} of {} done", r.milestones.len()),
                    None => step,
                })
            });
            // The model's own word; "lane" is a word of the settings file.
            let model = node.map(|n| n.model.clone()).unwrap_or_default();
            let over = m.state == "ended"
                || detail.is_some_and(|r| r.lost_since.is_some() || r.ended_since.is_some());
            Some(Worker {
                provider: m.provider.clone(),
                name: if run.label.is_empty() {
                    m.name.clone()
                } else {
                    run.label.clone()
                },
                state: node.map_or_else(|| m.state.clone(), |n| n.state.clone()),
                note: join(&[model, step.unwrap_or_default()]),
                stage: stage(node.map(|n| n.act).unwrap_or_default(), over),
            })
        })
        .collect();
    for list in [&mut mine, &mut runs, &mut others] {
        list.sort_by_key(|w| w.stage as u8);
    }
    // An API worker with a run in the room is in `runs` already.
    let listed = c.bridge.team.iter().filter_map(|m| m.run.as_ref());
    let listed = listed.filter(|r| crate::bridge::api_lane::is_api_label(&r.label));
    let live = c.credit.as_ref().filter(|cr| !cr.unconfigured);
    let api = live.map_or(0, |cr| cr.active.saturating_sub(listed.count()));
    Crew {
        mine,
        runs,
        others,
        api,
        bridge: c.bridge.enabled,
    }
}

fn join(bits: &[String]) -> String {
    let said: Vec<&str> = bits
        .iter()
        .map(|b| b.trim())
        .filter(|b| !b.is_empty())
        .collect();
    said.join(" · ")
}

fn needs(c: &Composition) -> Vec<Need> {
    let status = csr_status(&c.figure);
    needs_you::items_for(
        c.credit.as_ref(),
        status.as_ref().map(|s| s.0.as_str()),
        &c.fault_lines,
        vendor_copy::composition_provider(c),
    )
    .iter()
    .map(|item| need(item))
    .collect()
}
/// One item of the old strip in plain words: what is wrong, then the step that clears it.
fn need(item: &str) -> Need {
    const SERVICE: &str = "Self-Reflect's background service";
    let (what, step) = item.split_once(". ").unwrap_or((item, ""));
    let what = what.trim_end_matches('.');
    let (said, service) = if what == "The CSR daemon is down" {
        (format!("{SERVICE} is not running."), true)
    } else if let Some(why) = what.strip_prefix("Daemon failing ") {
        (format!("{SERVICE} is failing: {why}."), true)
    } else if what == "Claude 7d row missing" {
        ("Claude's weekly limit has no reading.".into(), false)
    } else if let Some(age) =
        (what.strip_prefix("Claude 7d feed ")).or_else(|| what.strip_prefix("Claude 7d missing ("))
    {
        let age = age.trim_end_matches(')');
        (
            format!("The reading of Claude's weekly limit is {age}."),
            false,
        )
    } else if let Some(age) = what.strip_prefix("Codex weekly ") {
        (
            format!("The reading of Codex's weekly limit is {age}."),
            false,
        )
    } else if let Some(age) = what
        .strip_prefix("agy usage ")
        .filter(|a| a.ends_with("old"))
    {
        (format!("The reading of agy's limits is {age}."), false)
    } else {
        (format!("{what}."), false)
    };
    Need {
        what: said,
        // The agent that is told so must know what to start.
        step: step.replace("start the CSR daemon", "start the Self-Reflect service"),
        service,
    }
}

fn turn(row: &BridgeRow, now: f64) -> Turn {
    let said = row
        .headline
        .strip_prefix(&row.origin_label)
        .map_or(row.headline.as_str(), str::trim_start);
    // "asked Claude: Do we keep it?" is "asks" and the question.
    let (verb, text) = match said.split_once(": ") {
        Some((head, rest)) if head.len() < 60 => (head, rest),
        _ => ("", said),
    };
    let who = match row.kind.as_str() {
        // "Duck sent Claude a dream" asks nothing of the person.
        "ask" if verb.starts_with("sent ") => "Dream sent".to_owned(),
        "ask" if verb.starts_with("queued ") => "Dream queued".to_owned(),
        "ask" if verb.starts_with("unconfirmed ") => "Not confirmed".to_owned(),
        "ask" => format!("{} asks", row.origin_label),
        _ if verb.is_empty() => row.origin_label.clone(),
        _ => format!("{} {verb}", row.origin_label),
    };
    Turn {
        id: row.id.clone(),
        provider: row.origin_label.to_ascii_lowercase(),
        who,
        text: text.to_owned(),
        when: time_label(row.observed_at, now),
    }
}

fn work(c: &Composition) -> Work {
    let kept = c.learnt.join(" · ");
    let brief = if !c.story.is_empty() {
        c.story_preview().to_owned()
    } else if let Some(newest) = c.shifts.first() {
        first_sentence(string(&newest["now"])).to_owned()
    } else {
        kept.clone()
    };
    Work {
        brief,
        story: c.story.clone(),
        age: c.story_age.clone(),
        kept,
    }
}

fn change(v: &serde_json::Value) -> Change {
    let sym = string(&v["sym"]);
    let place = string(&v["scope"]);
    let commit = array(&v["receipts"])
        .iter()
        .filter_map(|r| r.as_str()?.strip_prefix("oid:"))
        .map(|id| id.chars().take(8).collect::<String>())
        .find(|id| !id.is_empty());
    Change {
        sign: match mark(v) {
            "+" => Sign::Added,
            "-" => Sign::Removed,
            "!" => Sign::Risk,
            _ => Sign::Changed,
        },
        place: if sym.is_empty() {
            place.to_owned()
        } else {
            format!("{place} · {sym}")
        },
        now: string(&v["now"]).to_owned(),
        was: string(&v["was"]).to_owned(),
        commit: commit.or_else(|| {
            let kept = string(&v["receipt"]).trim_start_matches('⌗');
            (!kept.is_empty()).then(|| kept.to_owned())
        }),
    }
}

fn context(c: &Composition) -> Option<Context> {
    let f = contract::context(c)?;
    let g = &c.figure;
    let cache = g["cache"]["long"]
        .as_str()
        .filter(|l| *l != "--" && !l.is_empty())
        .map(|l| {
            let words = l.replacen("WARM", "warm", 1).replacen("COLD", "cold", 1);
            format!("Cache {words}")
        });
    let back = payback(g);
    let back = back.trim_start_matches(['♻', '◷', ' ']);
    Some(Context {
        used: format!("{} of {}", short(f.used), short(f.max)),
        percent: (f.used / f.max * 100.).clamp(0., 100.).round() as u8,
        left: short(f.free),
        parts: f
            .parts
            .iter()
            .map(|p| {
                (
                    p.name,
                    short(p.tokens),
                    (p.tokens / f.max).clamp(0., 1.) as f32,
                )
            })
            .collect(),
        turn: turn_line(g).unwrap_or_default(),
        cache: cache
            .or_else(|| usage_page::cache_reuse(c))
            .unwrap_or_default(),
        payback: match back {
            "" | "--" => String::new(),
            now if now.starts_with("Compacting") => now.to_owned(),
            after => {
                let after = after.replacen('>', "more than ", 1);
                format!("Compacting now pays for itself after {after}")
            }
        },
    })
}

/// The provider a vendor's word stands for, for its mark.
pub fn provider_of(vendor: &str) -> &'static str {
    match Provider::parse(&vendor.to_ascii_lowercase()) {
        Some(Provider::Claude) => "claude",
        Some(Provider::Codex) => "codex",
        Some(Provider::Pi) => "pi",
        Some(Provider::Agy) => "agy",
        None if vendor.eq_ignore_ascii_case("gemini") => "gemini",
        None => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: f64 = 1_792_320_000.;

    fn row(kind: &str, headline: &str) -> BridgeRow {
        serde_json::from_value(json!({
            "id": "b1", "room": "r", "origin_session": "s", "origin_label": "Codex",
            "kind": kind, "headline": headline, "caption": "", "threaded_reply": false,
            "has_body": false, "body_kind": null, "body_bytes": 0, "observed_at": NOW - 90.,
        }))
        .unwrap()
    }

    #[test]
    fn a_turn_says_who_and_what_apart() {
        let ask = turn(&row("ask", "Codex asked Claude: Keep it: yes or no?"), NOW);
        assert_eq!(ask.who, "Codex asks");
        assert_eq!(ask.text, "Keep it: yes or no?");
        assert_eq!(ask.when, "1 min ago");
        let note = turn(&row("decision", "Codex decided: One command"), NOW);
        assert_eq!((&*note.who, &*note.text), ("Codex decided", "One command"));
        let edit = turn(&row("file_changed", "Codex edited pane.rs"), NOW);
        assert_eq!((&*edit.who, &*edit.text), ("Codex", "edited pane.rs"));
        let mut dream = row("ask", "Duck sent Codex a dream: What if: it were quiet?");
        dream.origin_label = "Duck".into();
        let dream = turn(&dream, NOW);
        assert_eq!(
            (&*dream.who, &*dream.text),
            ("Dream sent", "What if: it were quiet?")
        );
    }

    #[test]
    fn a_change_with_no_commit_is_unproved() {
        let seen = change(
            &json!({"kind": "risk", "scope": "a.rs", "sym": "f", "now": "N",
            "was": "W", "receipts": []}),
        );
        assert_eq!(seen.sign, Sign::Risk);
        assert_eq!(seen.place, "a.rs · f");
        assert_eq!((&*seen.now, &*seen.was), ("N", "W"));
        assert_eq!(seen.commit, None);
        let kept = change(&json!({"scope": "a.rs", "receipts": ["oid:7625eed7aa"]}));
        assert_eq!(kept.commit.as_deref(), Some("7625eed7"));
    }

    #[test]
    fn the_own_record_alone_still_names_the_agents() {
        let mut c = Composition::build(&json!({}), &json!({"id": "s"}), NOW);
        let start = (NOW - 300.) * 1000.;
        c.agents = serde_json::from_value(json!({"agents": [
            {"id": "a1", "parent": null, "description": "Read the table", "type": null,
             "model": null, "status": "running", "started": start, "first_seen": start,
             "last_at": NOW * 1000., "tools": 3, "tokens": 0, "edits": [], "edits_omitted": 0,
             "overlaps": [], "overlaps_omitted": 0, "last": "", "last_tool": null,
             "current_turn": null, "completion": null, "listed": true}],
            "omitted_agents": 0, "at": null}))
        .unwrap();
        let crew = crew(&c, &MapData::default());
        assert_eq!(crew.mine.len(), 1);
        assert_eq!(crew.mine[0].name, "Read the table");
        assert_eq!(crew.mine[0].state, "working · 5m");
        assert_eq!(crew.mine[0].note, "3 tools");
        assert_eq!(crew.mine[0].stage, Stage::Working);
    }

    #[test]
    fn a_healthy_machine_needs_nobody() {
        let c = Composition::build(&json!({}), &json!({"id": "s"}), NOW);
        let facts = build(&c, &MapData::default(), Path::new("/nowhere"));
        assert!(facts.needs.is_empty() && facts.service.is_none());
        assert!(facts.ask.is_none() && facts.news.is_none());
        assert_eq!(facts.count, MapCount::default());
    }

    #[test]
    fn a_fault_is_said_in_plain_words() {
        let down = need("The CSR daemon is down. Tell Claude: start the CSR daemon.");
        assert!(down.service);
        assert_eq!(
            down.what,
            "Self-Reflect's background service is not running."
        );
        let step = "Tell Claude: start the Self-Reflect service.";
        assert_eq!(down.step, step);
        let failing = need("Daemon failing 2 m (no access). Run: csr-engine status --deep");
        assert!(failing.service && failing.step.ends_with("status --deep"));
        let old = need("Codex weekly 3 h old. Reopen the pane.");
        assert_eq!(old.what, "The reading of Codex's weekly limit is 3 h old.");
        assert!(!old.service);
        for said in [&down, &failing, &old] {
            assert!(!said.what.contains("CSR") && !said.what.contains("daemon"));
        }
    }

    /// Four sessions, two workers, three subagents, as the Bridge page counts them.
    #[test]
    fn the_room_is_counted_by_kind_and_by_vendor() {
        use crate::companion::bridge_view::map::{MapAgent, MapNode, MapRun};
        let node = |key: &str, provider: &str, live: usize, done: usize| MapNode {
            key: key.into(),
            provider: provider.into(),
            agents: (0..live + done)
                .map(|i| MapAgent {
                    finished: i >= live,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let worker = |key: &str, provider: &str| MapNode {
            run: Some(MapRun::default()),
            ..node(key, provider, 0, 0)
        };
        let mut c = Composition::build(&json!({}), &json!({"id": "s"}), NOW);
        c.bridge.card.waiting_rows = vec![0];
        let nodes = [
            node("me", "claude", 2, 1),
            node("p1", "codex", 1, 0),
            node("p2", "codex", 0, 2),
            node("p3", "agy", 0, 0),
            worker("w1", "codex"),
            worker("w2", "agy"),
            node("loose-0", "neon", 0, 0),
        ];
        let all = MapCount::of(&c.bridge, &nodes);
        assert_eq!(all.people(), "4 sessions · 2 workers · 3 subagents");
        assert_eq!(all.waits().as_deref(), Some("1 waits for you"));
        assert_eq!(all.vendors(), "Claude 3 · Codex 4 · agy 2");
        assert_eq!(all.by_vendor.iter().sum::<usize>(), 4 + 2 + 3);
        // No worker, no subagent: neither is said.
        c.bridge = Default::default();
        let two = [node("me", "claude", 0, 1), node("p1", "codex", 0, 0)];
        let two = MapCount::of(&c.bridge, &two);
        assert_eq!(two.people(), "2 sessions");
        assert_eq!(
            (two.waits(), two.vendors()),
            (None, "Claude 1 · Codex 1".into())
        );
    }
}
