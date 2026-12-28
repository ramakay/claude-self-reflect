//! The pane contract: the cards the herdr pane draws, worded once, for any other pane to draw.
//!
//! `companion pane --json` carries `schema`; `--json --cards` adds `cards`, the context and the
//! CSR row as data, and `herdr_pane_live`. Every word here comes from the functions the herdr pane's own renderers call:
//! the instrument's card helpers, `forecast`'s headline, `same_page`'s numbers and words. Where the
//! herdr painter built a string inline, the string-building lives here now and the painter calls
//! it, so the two panes cannot word a card differently.
use super::render::instrument::{
    self, shift_row, story_title, Batch, Composition, SHOULD_BE_TITLE,
};
use super::{agents, array, num, pyfmt::short, string};
use serde::Serialize;

/// The `--json` shape's major version. A consumer that meets a higher one draws what it can.
pub const SCHEMA: u32 = 1;

/// One line of a card: its words and how they are drawn.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Line {
    pub text: String,
    /// `body`, `dim`, `gold`, `mint`, `code` or `caption`.
    pub style: &'static str,
}

/// A bar of a card: what it measures, how full (0..1), its figure in words, and its state.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub label: String,
    pub value: f64,
    pub text: String,
    /// `ok`, `amber` or `red`.
    pub tone: String,
}

/// The dreamer's token budget: spent of cap, and whether a look runs now (the ring turns).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Ring {
    pub spent: f64,
    pub cap: f64,
    pub turning: bool,
}

/// One finished card, in the herdr pane's words.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Card {
    /// `dreamer`, `same_page`, `should_be`, `story`, `limits`, `agents`.
    pub id: &'static str,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    pub lines: Vec<Line>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Row>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ring: Option<Ring>,
}

fn line(text: impl Into<String>, style: &'static str) -> Line {
    Line {
        text: text.into(),
        style,
    }
}

// ---- words the herdr painter used to build inline -------------------------------------------------

/// The dreamer card's title.
pub fn dreamer_title(c: &Composition) -> &'static str {
    if c.offer {
        "Dreams are off"
    } else if c.dream.state == Batch::Ready {
        if c.asked_away {
            "The dreamer asks · asked while you were away"
        } else {
            "The dreamer asks"
        }
    } else {
        "Self-Reflect's dreamer"
    }
}

/// The dreamer's state on its title row, in the dreamer's colour; none with a question up.
pub fn dreamer_tag(c: &Composition) -> Option<&'static str> {
    match c.dream.state {
        Batch::Ready => None,
        _ if c.offer => None,
        _ if super::dreams::says_stopped(&c.offer_notice) => Some(super::dreams::STOPPED_TAG),
        Batch::Dreaming => Some("Dreaming"),
        _ => Some("Looks as you work"),
    }
}

/// The limits card's headline and its state: the forecast's sentence, or the API credit's when it
/// runs out within days and warns at least as loudly.
pub fn headline(c: &Composition) -> Option<(String, String)> {
    let g = &c.figure;
    let mut head = g["outlook"]["headline"]["text"].as_str().map(|text| {
        (
            text.to_owned(),
            string(&g["outlook"]["headline"]["sev"]).to_owned(),
        )
    });
    let rank = |sev: &str| match sev {
        "red" => 2,
        "amber" => 1,
        _ => 0,
    };
    if let Some((text, sev)) = c.credit.as_ref().and_then(|credit| credit.headline()) {
        if head.as_ref().is_none_or(|(_, had)| rank(sev) >= rank(had)) {
            head = Some((text, sev.to_owned()));
        }
    }
    head
}

/// One vendor's status line inside the multi-vendor usage card head.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HeadLine {
    pub vendor: String,
    pub text: String,
    pub sev: String,
}

/// Multi-vendor usage card head: one line per read vendor plus a work-routing direction.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UsageHead {
    pub lines: Vec<HeadLine>,
    pub direction: String,
    pub direction_sev: String,
    pub sev: String,
    /// `Left: plan 16 · agyC 82 · agyG 88 · Cx 31 · API $200`: where work can go
    /// (`bridge::capacity`). When the plan is under its floor the direction already says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_models: Option<String>,
}

fn head_sev_rank(sev: &str) -> u8 {
    match sev {
        "red" => 3,
        "amber" => 2,
        "ok" => 1,
        _ => 0,
    }
}

/// The multi-vendor usage head when two or more vendors have current readings.
pub fn usage_head(c: &Composition) -> Option<UsageHead> {
    let h = &c.figure["outlook"]["head"];
    if !h.is_object() {
        return None;
    }
    let mut lines: Vec<HeadLine> = array(&h["lines"])
        .iter()
        .filter_map(|item| {
            let text = string(&item["text"]);
            if text.is_empty() {
                return None;
            }
            Some(HeadLine {
                vendor: string(&item["vendor"]).to_owned(),
                text: text.to_owned(),
                sev: string(&item["sev"]).to_owned(),
            })
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    let direction = string(&h["direction"]).to_owned();
    let direction_sev = string(&h["direction_sev"]).to_owned();
    let mut sev = string(&h["sev"]).to_owned();
    if let Some((text, credit_sev)) = c.credit.as_ref().and_then(|credit| credit.headline()) {
        lines.push(HeadLine {
            vendor: "API credit".into(),
            text,
            sev: credit_sev.to_owned(),
        });
        if head_sev_rank(credit_sev) > head_sev_rank(&sev) {
            sev = credit_sev.to_owned();
        }
    }
    let claude_models = h["claude_models"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(UsageHead {
        lines,
        direction,
        direction_sev,
        sev,
        claude_models,
    })
}

/// One limit window as the limits card draws it: a column of its group's chart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Limit {
    pub code: String,
    pub name: String,
    pub used: f64,
    pub sev: String,
    pub tick: Option<f64>,
    /// The words under the chart; empty when the group's other column already says it.
    pub line: String,
    /// The chart's group ("Claude", "Codex", "agy Gemini") and the column's own short label.
    pub group: String,
    pub label: String,
    /// Named parts of `used`, stacked from the bottom (a model's share of the week).
    pub parts: Vec<(String, f64)>,
    /// Epoch seconds when this limit reading was observed (`None` when unknown).
    pub at: Option<f64>,
    /// The vendor's meter has no current reading: `used` means nothing and is drawn as "?",
    /// never as 0 (vendor_meter.rs).
    pub unknown: bool,
    /// Why there is no reading, when CSR knows: "signed out" (agy_login.rs).
    pub why: String,
}

/// What a column says of itself: its percent, why there is none, or "unknown".
pub fn used_text(l: &Limit) -> String {
    if l.unknown && !l.why.is_empty() {
        l.why.clone()
    } else if l.unknown {
        "unknown".into()
    } else {
        format!("{:.0}%", l.used.round())
    }
}

/// A window's state from its percent used: red from 90, amber from 75.
pub fn sev_for(used: f64) -> String {
    if used >= 90. {
        "red"
    } else if used >= 75. {
        "amber"
    } else {
        "ok"
    }
    .to_owned()
}

/// The limits card's windows: Claude's (with each model's own weekly share, claude_quota.rs), the
/// Codex week, then the Antigravity CLI's groups when it has a reading (agy.rs).
pub fn limits(c: &Composition) -> Vec<Limit> {
    let mut out = claude_limits(c);
    super::claude_quota::fold_at(
        &mut out,
        &c.figure["scoped"],
        c.figure["scoped_at"].as_f64().filter(|t| *t > 0.),
        c.now,
    );
    let vendors = array(&c.figure["vendors"]);
    let meter = |code: &str| vendors.iter().find(|v| v["code"] == code);
    match codex(c) {
        Some((n, line)) => {
            let mut limit = Limit {
                code: "CX".into(),
                name: "Codex 7D".into(),
                used: n,
                sev: sev_for(n),
                line,
                group: "Codex".into(),
                label: "Weekly".into(),
                at: c.codex_week["at"].as_f64().filter(|t| *t > 0.),
                ..Limit::default()
            };
            if let Some(v) = meter("CX").filter(|v| v["known"] == true) {
                // The pace and the projected tick are the forecast's, worded as Claude's are.
                limit.tick = v["tick"].as_f64();
                limit.sev = string(&v["sev"]).to_owned();
                limit.line = format!("Codex · {}", string(&v["line"]));
            }
            out.push(limit);
        }
        // No rollout reading this frame: the history's, when its week is still running.
        None => out.extend(meter("CX").map(|v| match v["used"].as_f64() {
            Some(used) => Limit {
                code: "CX".into(),
                name: "Codex 7D".into(),
                used,
                sev: string(&v["sev"]).to_owned(),
                tick: v["tick"].as_f64(),
                line: format!("Codex · {}", string(&v["line"])),
                group: "Codex".into(),
                label: "Weekly".into(),
                at: v["at"].as_f64(),
                ..Limit::default()
            },
            None => unknown_limit(v, "Codex", "Codex 7D", c.now),
        })),
    }
    let mut agy = super::agy::limits(&c.figure["agy"], c.now);
    if agy.is_empty() {
        for v in vendors
            .iter()
            .filter(|v| string(&v["code"]).starts_with("AGY-") && v["known"] == false)
        {
            let vendor = string(&v["vendor"]);
            out.push(unknown_limit(
                v,
                &format!("agy {vendor}"),
                &format!("agy {vendor} 7D"),
                c.now,
            ));
        }
    }
    for limit in &mut agy {
        let Some(v) = meter(&limit.code).filter(|v| v["known"] == true) else {
            continue;
        };
        limit.tick = v["tick"].as_f64();
        if v["tick"].is_number() {
            limit.sev = string(&v["sev"]).to_owned();
        }
    }
    // The group's one line (on its tightest column) adds where its week is headed.
    for limit in agy.iter_mut().filter(|l| !l.line.is_empty()) {
        let week = format!(
            "{}-7D",
            limit.code.trim_end_matches("-5H").trim_end_matches("-7D")
        );
        if let Some(at) = meter(&week).and_then(|v| v["at_reset"].as_f64()) {
            if meter(&week).is_some_and(|v| v["runs_out"].is_number()) {
                limit
                    .line
                    .push_str(" · on pace to run out before its weekly reset");
            } else {
                limit.line.push_str(&format!(
                    " · on pace for ~{}% by its weekly reset",
                    at.min(100.).round() as i64
                ));
            }
        }
    }
    out.extend(agy);
    // A vendor this home has that was never read: unknown too, never left out.
    let installed = &c.csr_cost.uses["installed"];
    for (key, code, group, name) in [
        ("codex", "CX", "Codex", "Codex 7D"),
        ("agy", "AGY-GEMINI-7D", "agy Gemini", "agy Gemini 7D"),
    ] {
        let read = out
            .iter()
            .any(|l| l.group == group || (key == "agy" && l.group.starts_with("agy")));
        if installed[key] == true && !read {
            out.push(unknown_limit(
                &serde_json::json!({"code": code}),
                group,
                name,
                c.now,
            ));
        }
    }
    // One sign-in serves all of agy's groups, so the first one says how to put it right.
    let login = array(&c.figure["agy_login"]);
    if let [why, fix] = login.iter().map(string).collect::<Vec<_>>()[..] {
        let unread = out
            .iter_mut()
            .filter(|l| l.unknown && l.group.starts_with("agy"));
        for (i, limit) in unread.enumerate() {
            limit.why = why.to_owned();
            limit.line = if i == 0 {
                format!("Gemini: {why} · {fix}")
            } else {
                String::new()
            };
        }
    }
    out
}

/// A vendor installed (or seen before) whose meter has no current reading: a column that says
/// "unknown", never a 0.
fn unknown_limit(v: &serde_json::Value, group: &str, name: &str, now: f64) -> Limit {
    Limit {
        code: string(&v["code"]).to_owned(),
        name: name.to_owned(),
        used: 0.,
        sev: "quiet".into(),
        line: format!(
            "{group} · {}",
            super::vendor_meter::unknown_line(v["at"].as_f64(), now)
        ),
        group: group.to_owned(),
        label: "Weekly".into(),
        at: v["at"].as_f64(),
        unknown: true,
        ..Limit::default()
    }
}

/// Claude's windows: the forecast's, or with no outlook the bare quotas, with no pace.
fn claude_limits(c: &Composition) -> Vec<Limit> {
    let g = &c.figure;
    let claude_at = g["at"]
        .as_f64()
        .or_else(|| g["outlook"]["at"].as_f64())
        .or_else(|| g["ctx"]["at"].as_f64())
        .filter(|t| *t > 0.);
    // A window read apart from the others carries its own time in the quota.
    let own_at = |code: &serde_json::Value| {
        let quota = array(&g["quotas"]).iter().find(|q| q["code"] == *code)?;
        quota["at"].as_f64().filter(|t| *t > 0.)
    };
    if let Some(windows) = g["outlook"]["windows"].as_array() {
        return windows
            .iter()
            .map(|w| Limit {
                code: string(&w["code"]).to_owned(),
                name: string(&w["name"]).to_owned(),
                used: num(&w["used"]),
                sev: string(&w["sev"]).to_owned(),
                tick: w["tick"].as_f64(),
                line: string(&w["line"]).to_owned(),
                group: "Claude".into(),
                label: string(&w["name"]).to_owned(),
                at: own_at(&w["code"]).or(claude_at),
                ..Limit::default()
            })
            .collect();
    }
    let mut quotas: Vec<_> = array(&g["quotas"])
        .iter()
        .filter(|q| q["used"].is_number())
        .collect();
    quotas.sort_by_key(|q| if q["code"] == "5H" { 0 } else { 1 });
    quotas
        .into_iter()
        .map(|q| {
            let used = num(&q["used"]);
            let left = q["resets"]
                .as_f64()
                .map(|at| format!(" · resets in {}", super::forecast::until(at - c.now)))
                .unwrap_or_default();
            let name = if q["code"] == "5H" {
                "5 Hour"
            } else {
                "Weekly"
            };
            Limit {
                code: string(&q["code"]).to_owned(),
                name: name.to_owned(),
                used,
                sev: sev_for(used),
                line: format!("{}% used{left}", used.round() as i64),
                group: "Claude".into(),
                label: name.to_owned(),
                at: q["at"].as_f64().filter(|t| *t > 0.).or(claude_at),
                ..Limit::default()
            }
        })
        .collect()
}

/// The Codex weekly bar: its percent and its line.
pub fn codex(c: &Composition) -> Option<(f64, String)> {
    c.codex_week["percent"].as_f64().map(|n| {
        let left = c.codex_week["resets_at"]
            .as_f64()
            .filter(|at| *at > c.now)
            .map(|at| format!(" · resets in {}", super::forecast::until(at - c.now)))
            .unwrap_or_default();
        (n, format!("Codex weekly limit{left}"))
    })
}

/// What Self-Reflect did for this session, one part a measured value: (number, label, fill).
pub fn csr_parts(c: &Composition) -> Vec<(String, String, Option<f64>)> {
    let claude =
        super::vendor_copy::composition_provider(c) == crate::bridge::item::Provider::Claude;
    csr_parts_for_session(c, claude)
}

/// The session rings shared with the work sheet. Its non-Claude sessions can still use recalls.
pub(super) fn csr_parts_for_session(
    c: &Composition,
    claude: bool,
) -> Vec<(String, String, Option<f64>)> {
    let mut out = vec![];
    if let Some(n) = c.tally["by_csr"].as_u64().filter(|n| claude && *n > 0) {
        out.push((
            n.to_string(),
            format!("{n} compaction{}", if n == 1 { "" } else { "s" }),
            None,
        ));
    }
    if let Some(n) = c.tally["payback"].as_f64().filter(|n| claude && *n > 0.) {
        // The tally is requests saved times the per-request saving, minus the compaction's own
        // cost (compact_story). It models the cache; it is not a count, so it says est.
        out.push((
            format!("~{}", short(n)),
            format!("~{} tokens saved (est.)", short(n)),
            None,
        ));
    }
    if let Some(n) = c.figure["asks"].as_u64().filter(|n| *n > 0) {
        out.push((
            n.to_string(),
            format!("{n} recall{} used", if n == 1 { "" } else { "s" }),
            None,
        ));
    }
    if let Some(share) = c.csr_cost.share.filter(|s| claude && *s > 0.) {
        // The share of Claude's weekly limit is a real fraction of a real ring. It is the week's,
        // not this session's, so its words name their own scope; never "pts" (10.1.3 T3.2).
        out.push((
            format!("{}%", c.csr_cost.share_label()),
            // est.: CSR's narratives and looks at list price over this Mac's spend (the popup).
            format!("{} of Claude's week (est.)", c.csr_cost.week_label()),
            Some(share / 100.),
        ));
    }
    if out.is_empty() && c.csr_cost.uses.is_object() {
        // Nothing measured for the session yet: the row still opens what Self-Reflect used.
        out.push(("→".into(), "What it used, by role".into(), None));
    }
    out
}

/// The CSR row's lead words.
pub const CSR_LEAD: &str = "Self-Reflect this session:";

/// The agents row: how many run and how many stalled; none when none runs.
pub fn agents_line(c: &Composition) -> Option<String> {
    let active: Vec<_> = c
        .agents
        .agents
        .iter()
        .filter(|a| agents::is_active(a, c.now))
        .collect();
    (!active.is_empty()).then(|| {
        format!(
            "{} in flight · {} stalled",
            active.len(),
            active.iter().filter(|a| agents::stalled(a, c.now)).count()
        )
    })
}

// ---- the cards -----------------------------------------------------------------------------------

fn dreamer(c: &Composition) -> Card {
    let mut lines = vec![];
    if c.dream.state == Batch::Ready {
        lines.push(line(c.question(), "body"));
    }
    // The meta row's parts, the budget aside: it is the ring.
    let meta = instrument::meta(c);
    let rest: Vec<&str> = meta
        .split(" · ")
        .filter(|p| !p.is_empty() && !p.starts_with("dreamer "))
        .collect();
    if !rest.is_empty() {
        lines.push(line(rest.join(" · "), "caption"));
    }
    if c.dream.state != Batch::Ready {
        let status = instrument::status_line(c);
        if !status.is_empty() {
            lines.push(line(status, "dim"));
        }
    }
    let budget = &c.dream.budget;
    let ring = budget["spent"]
        .as_f64()
        .zip(budget["cap"].as_f64())
        .map(|(spent, cap)| Ring {
            spent,
            cap: cap.max(0.),
            turning: c.dream.state == Batch::Dreaming,
        });
    Card {
        id: "dreamer",
        title: dreamer_title(c).into(),
        tag: dreamer_tag(c).map(str::to_owned),
        tone: None,
        lines,
        rows: vec![],
        ring,
    }
}

/// The confusing list as the herdr pane draws it: "Same page?" (numbers, then the model's words)
/// once the dreamer has read the session.
fn same_page(c: &Composition) -> Option<Card> {
    let first = c.confusing.first()?;
    if first["same_page"] != true {
        return None;
    }
    let mut lines = vec![line(string(&first["numbers"]), "body")];
    let words = string(&first["words"]);
    if !words.is_empty() {
        lines.push(line(words, "dim"));
    }
    Some(Card {
        id: "same_page",
        title: super::same_page::TITLE.into(),
        tag: None,
        tone: None,
        lines,
        rows: vec![],
        ring: None,
    })
}

fn should_be(c: &Composition) -> Option<Card> {
    if c.should_be.is_empty() {
        return None;
    }
    Some(Card {
        id: "should_be",
        title: SHOULD_BE_TITLE.into(),
        tag: Some(format!("1 of {}", c.should_be.len())),
        tone: None,
        lines: c
            .should_be
            .iter()
            .map(|item| {
                line(
                    super::vendor_copy::observation_text_for(
                        item,
                        true,
                        super::vendor_copy::composition_provider(c),
                    ),
                    "body",
                )
            })
            .collect(),
        rows: vec![],
        ring: None,
    })
}

fn story(c: &Composition) -> Option<Card> {
    if c.story.is_empty() && c.shifts.is_empty() {
        return None;
    }
    let mut lines = vec![];
    if !c.story.is_empty() {
        lines.push(line(c.story_preview(), "body"));
    }
    if !c.learnt.is_empty() {
        lines.push(line(c.learnt.join(" · "), "mint"));
    }
    for v in c.shifts.iter().take(3) {
        lines.push(line(shift_row(v, false), "code"));
    }
    Some(Card {
        id: "story",
        title: story_title(c).into(),
        tag: (!c.story_age.is_empty()).then(|| c.story_age.clone()),
        tone: None,
        lines,
        rows: vec![],
        ring: None,
    })
}

fn head_line_style(sev: &str) -> &'static str {
    match sev {
        "red" => "body",
        "amber" => "gold",
        "ok" => "mint",
        _ => "dim",
    }
}

fn limits_card(c: &Composition) -> Option<Card> {
    // Every window, the Codex week among them (`limits`).
    let windows = limits(c);
    let multi = usage_head(c);
    let head = headline(c);
    if windows.is_empty() && multi.is_none() && head.is_none() {
        return None;
    }
    let rows: Vec<Row> = windows
        .iter()
        .map(|w| Row {
            label: w.name.clone(),
            value: if w.unknown {
                0.
            } else {
                (w.used / 100.).clamp(0., 1.)
            },
            text: used_text(w),
            tone: w.sev.clone(),
        })
        .collect();
    let (title, tone, lines) = if let Some(uh) = multi {
        let mut lines: Vec<Line> = uh
            .lines
            .into_iter()
            .map(|l| line(l.text, head_line_style(&l.sev)))
            .collect();
        lines.extend(
            windows
                .iter()
                .filter(|w| !w.line.is_empty())
                .map(|w| line(w.line.clone(), "caption")),
        );
        (uh.direction, Some(uh.sev), lines)
    } else {
        let lines: Vec<Line> = windows
            .iter()
            .filter(|w| !w.line.is_empty())
            .map(|w| line(w.line.clone(), "caption"))
            .collect();
        let (title, tone) = head.map_or((String::new(), None), |(t, s)| (t, Some(s)));
        (title, tone, lines)
    };
    Some(Card {
        id: "limits",
        title,
        tag: None,
        tone,
        lines,
        rows,
        ring: None,
    })
}

fn agents_card(c: &Composition) -> Option<Card> {
    let head = agents_line(c)?;
    let mut lines = vec![line(head, "body")];
    lines.extend(
        instrument::agent_lines(c)
            .into_iter()
            .map(|l| line(l, "dim")),
    );
    Some(Card {
        id: "agents",
        title: String::new(),
        tag: None,
        tone: None,
        lines,
        rows: vec![],
        ring: None,
    })
}

/// The finished cards in the herdr pane's order.
pub fn cards(c: &Composition) -> Vec<Card> {
    let mut out = vec![dreamer(c)];
    out.extend(same_page(c));
    out.extend(should_be(c));
    out.extend(story(c));
    out.extend(limits_card(c));
    out.extend(agents_card(c));
    out
}

// ---- stage 2: the context window and Self-Reflect's row as data -----------------------------------

/// The Context card's parts with the engine's names, each with its ink (`setup`, `messages`,
/// `tools`, `csr`, `inuse`), and whether they are estimated (from the breakdown) or measured.
pub fn context_parts(c: &Composition) -> (Vec<(&'static str, f64, &'static str)>, bool) {
    let g = &c.figure;
    let tokens = g["ctx"]["tokens"].as_f64().filter(|n| *n > 0.);
    let b = &g["breakdown"];
    if b.is_object() {
        let messages = num(&b["text"]) + num(&b["you"]);
        let parts = [
            (
                super::breakdown::floor_name(b["floor_name"] == "Summary + setup"),
                num(&b["floor"]),
                "setup",
            ),
            ("Messages", messages, "messages"),
            ("Tool results", num(&b["tool"]), "tools"),
            ("CSR injected", num(&b["csr"]), "csr"),
        ];
        return (parts.into_iter().filter(|p| p.1 > 0.).collect(), true);
    }
    match tokens {
        Some(tokens) => (vec![("In use", tokens, "inuse")], false),
        None => (vec![], false),
    }
}

/// One part of the context window.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Part {
    pub name: &'static str,
    pub tokens: f64,
    pub ink: &'static str,
}

/// The tools / context / other shares and their one word, as the Context card's donut has them.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Mix {
    pub shares: [f64; 3],
    pub verdict: &'static str,
}

/// The context window as the herdr pane's Context card reads it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContextFacts {
    pub used: f64,
    pub max: f64,
    pub free: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buffer: Option<f64>,
    pub parts: Vec<Part>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mix: Option<Mix>,
}

/// The context window: the bar spans the window Claude Code compacts to, its last part the buffer.
pub fn context(c: &Composition) -> Option<ContextFacts> {
    let g = &c.figure;
    let used = g["ctx"]["tokens"].as_f64().filter(|n| *n > 0.)?;
    let native = g["ctx"]["window"].as_f64().filter(|w| *w > 0.);
    let max = native.or(g["ctx"]["size"].as_f64().filter(|n| *n > 0.))?;
    let buffer = native.map(|w| super::app::compactor::rules::NATIVE_UNDER.min(w));
    let (named, _) = context_parts(c);
    let ink = [0u8; 4];
    let tagged: Vec<(&'static str, f64, [u8; 4])> =
        named.iter().map(|(n, v, _)| (*n, *v, ink)).collect();
    let mix = instrument::session_mix(&tagged).map(|(shares, verdict)| Mix { shares, verdict });
    Some(ContextFacts {
        used,
        max,
        free: (max - used - buffer.unwrap_or(0.)).max(0.),
        buffer,
        parts: named
            .into_iter()
            .map(|(name, tokens, ink)| Part { name, tokens, ink })
            .collect(),
        mix,
    })
}

/// "Self-Reflect this session:" and its measured parts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CsrRow {
    pub lead: &'static str,
    pub parts: Vec<String>,
}

/// Self-Reflect's row, or none when nothing was measured.
pub fn csr_row(c: &Composition) -> Option<CsrRow> {
    let parts: Vec<String> = csr_parts(c).into_iter().map(|p| p.1).collect();
    (!parts.is_empty()).then_some(CsrRow {
        lead: CSR_LEAD,
        parts,
    })
}

/// Whether the herdr pane runs for this session: its pid file names a live process.
pub fn herdr_pane_live(paths: &super::paths::Paths, sid: &str) -> bool {
    paths
        .kept_file("panes", sid)
        .and_then(|p| super::paths::read_json(&p)["pid"].as_u64())
        .is_some_and(|pid| crate::codemap::session::pid_alive(pid as u32))
}

/// The keys only `--json --cards` adds. Plain `--json` is the summary and `schema`.
pub const CARD_KEYS: [&str; 5] = ["cards", "csr_row", "context", "herdr_pane_live", "csr_use"];
/// And, for a Codex session only, its compactor's state (`codex_compact::view`).
pub const CODEX_COMPACT: &str = "codex_compact";

/// What the contract adds to `--json`.
#[derive(Debug, Serialize)]
pub struct Contract {
    pub schema: u32,
    pub cards: Vec<Card>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csr_row: Option<CsrRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub herdr_pane_live: Option<bool>,
    /// "What Self-Reflect used": the Self-Reflect row's tap-through as data (csr_use.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csr_use: Option<serde_json::Value>,
    /// A Codex session's compactor, its actions with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_compact: Option<serde_json::Value>,
}

/// The contract for a composition.
pub fn contract(c: &Composition) -> Contract {
    Contract {
        schema: SCHEMA,
        cards: cards(c),
        csr_row: csr_row(c),
        context: context(c),
        herdr_pane_live: None,
        csr_use: None,
        codex_compact: None,
    }
}

/// `companion pane --json`: the summary and `schema`, as cheap as the summary alone. With
/// `--cards` and a session id, the contract joins it: the herdr pane's own composition (one
/// composing pass on the pane's data, nothing drawn, no week's spend added up), worded into
/// cards, on the one database both read. "What Self-Reflect used" (`csr_use`) is the one a live
/// pane last kept (csr_use.rs `kept`), read from a small file, not gathered here.
pub fn pane_json(
    paths: &super::paths::Paths,
    args: &super::cli::PaneArgs,
    sid: &str,
    now: f64,
) -> serde_json::Value {
    let mut pane =
        (args.cards && !sid.is_empty()).then(|| super::pane::Pane::new(paths.clone(), args));
    let composed = pane.as_mut().and_then(|pane| {
        pane.build_frame(160, 60, now);
        let mut composition = pane.composition.take()?;
        // The composing pass reads no week: the tap-through's figures are a live pane's last.
        if !composition.csr_cost.uses.is_object() {
            composition.csr_cost.uses = super::csr_use::kept(paths, now);
        }
        let mut out = contract(&composition);
        out.herdr_pane_live = Some(herdr_pane_live(paths, sid));
        out.csr_use = Some(super::csr_use::data(&composition));
        let compact = super::codex_compact::view(paths, sid, now);
        if compact.is_object() {
            out.cards.push(super::codex_compact::card(&compact));
            out.codex_compact = Some(compact);
        }
        Some(out)
    });
    let opened;
    let db = match &pane {
        Some(pane) => pane.db.as_ref(),
        None => {
            opened = super::db::Db::open(paths).ok();
            opened.as_ref()
        }
    };
    let summary = super::hook_json::pane_json_in(paths, db, &args.repo, sid, args.limit, now);
    let mut out = serde_json::to_value(summary).unwrap_or_default();
    if let Some(map) = out.as_object_mut() {
        map.insert("schema".into(), SCHEMA.into());
        if let Some(serde_json::Value::Object(fields)) =
            composed.and_then(|c| serde_json::to_value(c).ok())
        {
            map.extend(fields);
        }
    }
    out
}

#[cfg(test)]
#[path = "contract_tests.rs"]
mod tests;
