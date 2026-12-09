//! "What Self-Reflect used" in words: the popup a tap on the Self-Reflect row opens, drawn by the
//! sectioned renderer "What CSR told Claude" uses (handed.rs `View`), and the same words as data.
use super::{Tokens, TITLE};
use crate::companion::handed::{Look, Row, Section, View};
use crate::companion::render::instrument::Composition;
use crate::companion::render::observation::{self, Detail, ObsCard, PopupAt};
use crate::companion::{array, contract, num, string};
use serde_json::{json, Value};

/// The words under the title: what the marks mean.
pub const CAPTION: &str =
    "M measured · E estimated, its basis given · \"not recorded\" is never 0. Each vendor in its own week; nothing is summed across vendors.";

fn row(label: &str, text: String) -> Row {
    Row {
        label: Some(label.to_owned()),
        text,
    }
}

fn plain(text: String) -> Row {
    Row { label: None, text }
}

fn tokens(v: &Value) -> Option<Tokens> {
    Tokens::of_json(v).filter(|t| t.fresh + t.cached + t.out > 0)
}

fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Each vendor's own week as the usage page reads it: "Claude 20% · Codex 48% · Gemini unknown".
fn kicker(c: &Composition) -> String {
    let limits = contract::limits(c);
    let mut parts = vec![];
    for (code, name) in [
        ("7D", "Claude"),
        ("CX", "Codex"),
        ("AGY-GEMINI-7D", "Gemini"),
    ] {
        if let Some(l) = limits.iter().find(|l| l.code == code) {
            parts.push(format!("{name} {}", contract::used_text(l)));
        }
    }
    if parts.is_empty() {
        "No vendor's weekly meter was read".into()
    } else {
        format!("{} of each one's week", parts.join(" · "))
    }
}

fn dreamer(u: &Value) -> Section {
    let d = &u["dreamer"];
    let claude = &d["claude"];
    let looks = num(&claude["looks"]) as i64;
    let called = num(&claude["called"]) as i64;
    let lump = num(&claude["lump_tokens"]);
    let lump = if lump > 0. {
        format!(
            " · {} more as one total, not split (M)",
            crate::companion::pyfmt::short(lump)
        )
    } else {
        String::new()
    };
    let claude_text = match tokens(&claude["tokens"]) {
        Some(t) if called > 0 => format!(
            "{}, {} called a model · {} (M){lump}",
            plural(looks, "look", "looks"),
            called,
            t.words()
        ),
        _ if called > 0 => format!(
            "{}, {called} called a model{lump}",
            plural(looks, "look", "looks")
        ),
        _ => format!(
            "{}, none called a model (M)",
            plural(looks, "look", "looks")
        ),
    };
    let neon = &d["neon"];
    let neon_looks = num(&neon["looks"]) as i64;
    let neon_text = if neon_looks == 0 {
        "No Neon looks this Gemini week (M)".to_owned()
    } else {
        let t = tokens(&neon["tokens"])
            .map(|t| format!(" · {} (M)", t.words()))
            .unwrap_or_else(|| " · tokens not recorded".into());
        format!("{}{t}", plural(neon_looks, "look", "looks"))
    };
    Section {
        heading: "Dreamer".into(),
        meta: "primary role".into(),
        look: Look::Lead,
        rows: vec![
            row("Claude reader", claude_text),
            row("Neon on Gemini", neon_text),
        ],
    }
}

fn pane_runner() -> Section {
    Section {
        heading: "Pane runner".into(),
        meta: "primary role".into(),
        look: Look::Lead,
        rows: vec![
            row(
                "This pane",
                "Draws on this Mac. No model calls (M: the pane starts no model).".into(),
            ),
            plain("A Shift Map refresh asks for a story; it counts under Narratives.".into()),
        ],
    }
}

fn narratives(u: &Value) -> Section {
    let rows: Vec<Row> = match u["narratives"].as_array() {
        None => vec![plain("not recorded: the database could not be read".into())],
        Some(sites) if sites.is_empty() => vec![plain("No narrative calls this week (M)".into())],
        Some(sites) => sites
            .iter()
            .map(|s| {
                let calls = plural(num(&s["calls"]) as i64, "call", "calls");
                let t =
                    tokens(&s["tokens"]).map_or_else(String::new, |t| format!(" · {}", t.words()));
                row(string(&s["site"]), format!("{calls}{t} (M)"))
            })
            .collect(),
    };
    Section {
        heading: "Narratives".into(),
        meta: "claude -p, Claude's week".into(),
        look: Look::Lead,
        rows,
    }
}

fn compactions(u: &Value, payback: Option<f64>) -> Section {
    let k = &u["compactions"];
    let count = num(&k["count"]) as i64;
    let mut rows = vec![];
    if count == 0 {
        rows.push(plain("None this week (M)".into()));
    } else {
        // Why each ran (ceiling, unattended, countdown); an older record that does not say is
        // left out of the breakdown, not named.
        let by: Vec<String> = k["by"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter(|(why, _)| !why.is_empty())
                    .map(|(why, n)| format!("{} {why}", num(n) as i64))
                    .collect()
            })
            .unwrap_or_default();
        let by = if by.is_empty() {
            String::new()
        } else {
            format!("{} · ", by.join(", "))
        };
        rows.push(row(
            &plural(count, "compaction", "compactions"),
            format!(
                "{by}{} of context before (M)",
                crate::companion::pyfmt::short(num(&k["ctx_before"]))
            ),
        ));
        let recorded = num(&k["recorded"]) as i64;
        rows.push(row(
            "Summarizer",
            match tokens(&k["tokens"]) {
                Some(t) if recorded == count => format!("{} (M)", t.words()),
                Some(t) => format!(
                    "{} for {recorded} of {count} (M); not recorded for the rest",
                    t.words()
                ),
                None => "not recorded (kept from 10.1.3 on)".into(),
            },
        ));
    }
    if let Some(n) = payback.filter(|n| *n > 0.) {
        rows.push(row(
            "Saved",
            format!(
                "~{} tokens this session (E: requests saved × the per-request saving)",
                crate::companion::pyfmt::short(n)
            ),
        ));
    }
    Section {
        heading: "Compactions CSR started".into(),
        meta: "Claude's week".into(),
        look: Look::Lead,
        rows,
    }
}

fn injections(u: &Value) -> Section {
    let i = &u["injections"];
    let mut rows = vec![];
    if i.is_null() {
        rows.push(plain(
            "not recorded: the hooks' log could not be read".into(),
        ));
    } else {
        let floor = if i["partial"] == true {
            "at least "
        } else {
            ""
        };
        for (key, label, what) in [
            ("recap", "Session start", "recap"),
            ("memory", "Prompt memory", "prompt"),
        ] {
            let n = num(&i[key]["count"]) as i64;
            let bytes = num(&i[key]["bytes"]);
            rows.push(row(
                label,
                format!(
                    "{floor}{} · ~{} tokens (E: 4 bytes a token)",
                    plural(n, what, &format!("{what}s")),
                    crate::companion::pyfmt::short(bytes / super::BYTES_PER_TOKEN)
                ),
            ));
        }
        rows.push(plain(
            "What re-reading them on later turns cost: not recorded".into(),
        ));
    }
    Section {
        heading: "Injections".into(),
        meta: "into Claude's turns".into(),
        look: Look::Lead,
        rows,
    }
}

fn lookups(u: &Value) -> Section {
    let rows: Vec<Row> = match u["lookups"].as_array() {
        None => vec![plain("not recorded: the database could not be read".into())],
        Some(p) if p.is_empty() => vec![plain("No lookups this week (M)".into())],
        Some(phases) => {
            let mut rows: Vec<Row> = phases
                .iter()
                .map(|p| {
                    let name = match string(&p["phase"]) {
                        "mcp_search" => "MCP searches",
                        "prompt_submit" => "Prompt recall",
                        "session_start" => "Session start",
                        other => other,
                    };
                    row(
                        name,
                        format!(
                            "{} returned in {} (M)",
                            plural(num(&p["items"]) as i64, "memory", "memories"),
                            plural(num(&p["sessions"]) as i64, "session", "sessions")
                        ),
                    )
                })
                .collect();
            rows.push(plain("Result sizes: not recorded".into()));
            rows
        }
    };
    Section {
        heading: "Lookups".into(),
        meta: "CSR's own searches".into(),
        look: Look::Lead,
        rows,
    }
}

fn routed(u: &Value) -> Section {
    let lanes = array(&u["routed"]);
    let mut rows: Vec<Row> = lanes
        .iter()
        .map(|l| {
            let runs = plural(num(&l["runs"]) as i64, "run", "runs");
            let models = array(&l["models"])
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let n = num(&l["runs"]) as i64;
            let unread = num(&l["unread"]) as i64;
            // Runs that left no record make the figure a floor, said as one.
            let mark = if unread > 0 {
                format!(
                    "M for {} of {n}; {unread} left no record, so at least",
                    n - unread
                )
            } else {
                "M".into()
            };
            let t = match (tokens(&l["tokens"]), tokens(&l["high"])) {
                (Some(lo), Some(hi)) => format!(
                    " · {} to {} ({mark}; a range: runs with several logs)",
                    lo.words(),
                    hi.words()
                ),
                (Some(t), None) => format!(" · {} ({mark})", t.words()),
                _ => " · tokens not recorded".into(),
            };
            row(
                &format!("{} · {}", string(&l["lane"]), string(&l["vendor"])),
                format!("{runs} · {models}{t}"),
            )
        })
        .collect();
    if rows.is_empty() {
        rows.push(plain("No bridge runs in any vendor's week (M)".into()));
    }
    rows.push(plain(
        "The user's work, launched on a lane: not Self-Reflect's overhead. Its share of each vendor's week: not measured (no vendor says how tokens map to its %).".into(),
    ));
    Section {
        heading: "Routed by CSR".into(),
        meta: "load balancing".into(),
        look: Look::Lead,
        rows,
    }
}

fn claude_share(c: &Composition) -> Section {
    let text = match c.csr_cost.share {
        Some(_) => format!(
            "{} of Claude's week (E: CSR's own narratives and looks at list price, over this Mac's spend)",
            c.csr_cost.week_label()
        ),
        None => "not said: no plan week or no spend read yet".into(),
    };
    Section {
        heading: "Self-Reflect's share".into(),
        meta: "Claude's week".into(),
        look: Look::Lead,
        rows: vec![plain(text)],
    }
}

/// The popup's view for this frame.
pub fn view(c: &Composition) -> View {
    let u = &c.csr_cost.uses;
    let payback = c.tally["payback"].as_f64();
    let sections = if u.is_object() {
        vec![
            dreamer(u),
            pane_runner(),
            narratives(u),
            compactions(u, payback),
            injections(u),
            lookups(u),
            routed(u),
            claude_share(c),
        ]
    } else {
        // This frame read no week's figures: nothing is shown as a count of zero.
        vec![
            Section {
                heading: "Dreamer".into(),
                meta: "primary role".into(),
                look: Look::Lead,
                rows: vec![plain(
                    "not gathered yet: the figures come with the next frame".into(),
                )],
            },
            pane_runner(),
            claude_share(c),
        ]
    };
    View {
        kicker: kicker(c),
        caption: CAPTION.into(),
        sections,
    }
}

/// The view as data, for `--json --cards` and any other pane.
pub fn data(c: &Composition) -> Value {
    let v = view(c);
    json!({
        "title": TITLE,
        "kicker": v.kicker,
        "caption": v.caption,
        "sections": v.sections.iter().map(|s| json!({
            "heading": s.heading,
            "meta": s.meta,
            "rows": s.rows.iter().map(|r| json!({"label": r.label, "text": r.text})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// A popup's content: the observation card's, and for the Self-Reflect row's tap this view in
/// the sectioned renderer.
pub fn detail(c: &Composition, at: PopupAt) -> Option<Detail> {
    let mut d = observation::detail_for(
        c.items(at.card),
        at,
        crate::companion::vendor_copy::composition_provider(c),
    )?;
    if at.card == ObsCard::More && d.heading == TITLE {
        let v = view(c);
        d.copy = v.plain_titled(TITLE);
        d.handed = Some((v, at.scroll));
    }
    Some(d)
}
