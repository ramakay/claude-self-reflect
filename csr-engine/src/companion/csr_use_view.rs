//! "What Self-Reflect used" in words: the popup a tap on the Self-Reflect row opens, drawn by the
//! sectioned renderer "What CSR told Claude" uses (handed.rs `View`), and the same words as data.
use super::{Tokens, TITLE};
use crate::companion::handed::{Look, Row, Section, View};
use crate::companion::render::instrument::Composition;
use crate::companion::render::observation::{self, Detail, ObsCard, PopupAt};
use crate::companion::{array, contract, num, string};
use serde_json::{json, Value};

/// The words under the title: what the marks mean.
pub const CAPTION: &str = "M measured · E estimated · Billing windows and recent activity";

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

fn claude_window(u: &Value) -> &'static str {
    match u["starts"]["claude_rolling"].as_bool() {
        Some(true) => "Claude · last 7 days",
        Some(false) => "Claude's week",
        None => "Claude",
    }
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
    use crate::companion::neon::routing::Lane;
    let d = &u["dreamer"];
    let activity = &u["activity"];
    let coverage = match (
        activity["usage_recorded"].as_u64(),
        activity["looks"]["latest"].as_u64(),
    ) {
        (Some(recorded), Some(looks)) => format!("{recorded}/{looks} finished look records (M)"),
        _ => "unknown".into(),
    };
    let mut rows = vec![
        row("7d usage coverage", coverage),
        row(
            if u["starts"]["claude_rolling"] == true {
                "Claude reader · last 7 days"
            } else {
                "Claude reader"
            },
            reader_usage(&d["claude"]),
        ),
        row("Neon on Gemini", reader_usage(&d["neon"])),
    ];
    let followup = &d["claude_followup"];
    if let Some(calls) = followup["calls"].as_u64().filter(|calls| *calls > 0) {
        let recorded = count_or_unknown(&followup["recorded"]);
        let mut text = format!("{recorded}/{calls} calls with usage (M)");
        if let Some(t) = Tokens::of_json(&followup["tokens"]) {
            text.push_str(&format!(" · {}", t.words()));
        }
        let label = if u["starts"]["claude_rolling"] == true {
            "Claude follow-up · last 7 days"
        } else {
            "Claude follow-up"
        };
        rows.push(row(label, text));
    }
    for lane in [Lane::AgyClaude, Lane::AgyGpt, Lane::CodexSol] {
        if let Some(tally) = d["fallbacks"].get(lane.slug()) {
            rows.push(row(lane.label(), reader_usage(tally)));
        }
    }
    Section {
        heading: "Dreamer".into(),
        meta: "primary role".into(),
        look: Look::Lead,
        rows,
    }
}

fn reader_usage(usage: &Value) -> String {
    if usage.is_null() {
        return "usage unknown".into();
    }
    let mut text = match (usage["looks"].as_u64(), usage["look_usage"].as_u64()) {
        (Some(looks), Some(recorded)) => {
            format!("{recorded}/{looks} finished look records with usage (M)")
        }
        _ => "finished look history unknown".into(),
    };
    if let Some(dreams) = usage["relay_usage"].as_i64().filter(|n| *n > 0) {
        let receipts = plural(dreams, "relay dream record", "relay dream records");
        text.push_str(&format!(" · {receipts} with usage (M)"));
    }
    if let Some(t) = Tokens::of_json(&usage["tokens"]) {
        text.push_str(&format!(" · {}", t.words()));
    }
    if let Some(lump) = usage["lump_tokens"].as_i64().filter(|n| *n > 0) {
        let lump = crate::companion::pyfmt::short(lump as f64);
        text.push_str(&format!(" · {lump} tokens without breakdown"));
    }
    text
}

fn count_or_unknown(n: &Value) -> String {
    n.as_u64()
        .map_or_else(|| "unknown".into(), |n| n.to_string())
}

fn comparison(counts: &Value) -> String {
    let latest = count_or_unknown(&counts["latest"]);
    let previous = count_or_unknown(&counts["previous"]);
    let change = counts["change"]
        .as_i64()
        .map_or_else(|| "change unknown".into(), |n| format!("change {n:+}"));
    format!("{latest} / {previous} · {change}")
}

fn activity(u: &Value) -> Section {
    Section {
        heading: "Recorded activity".into(),
        meta: "last 7d / prior 7d".into(),
        look: Look::Plain,
        rows: vec![
            row("Finished look records", comparison(&u["activity"]["looks"])),
            row(
                "Distinct dreams offered",
                comparison(&u["activity"]["dreams"]),
            ),
            row("Lost & Found · guessed done", comparison(&u["lost_found"])),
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
        Some(sites) if sites.is_empty() => vec![plain("No narrative calls recorded (M)".into())],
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
        meta: format!("claude -p · {}", claude_window(u)),
        look: Look::Lead,
        rows,
    }
}

fn compactions(u: &Value, payback: Option<f64>) -> Section {
    let k = &u["compactions"];
    let count = num(&k["count"]) as i64;
    let mut rows = vec![];
    if k["count"].is_null() {
        rows.push(plain("Compaction history unknown".into()));
    } else if count == 0 {
        rows.push(plain("None recorded (M)".into()));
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
        meta: claude_window(u).into(),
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
        meta: claude_window(u).into(),
        look: Look::Lead,
        rows,
    }
}

fn lookups(u: &Value) -> Section {
    let rows: Vec<Row> = match u["lookups"].as_array() {
        None => vec![plain("not recorded: the database could not be read".into())],
        Some(p) if p.is_empty() => vec![plain("No lookups recorded (M)".into())],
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
        meta: format!("CSR's own searches · {}", claude_window(u)),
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
    let starts = &u["starts"];
    let unknown: Vec<_> = [
        ("codex", "Codex"),
        ("gemini", "Gemini"),
        ("agy_partners", "Claude/GPT via AGY"),
    ]
    .into_iter()
    .filter_map(|(key, label)| starts[key].is_null().then_some(label))
    .collect();
    if rows.is_empty() {
        let empty = if unknown.is_empty() {
            "No bridge runs in the reported windows (M)"
        } else {
            "Bridge run totals unknown"
        };
        rows.push(plain(empty.into()));
    }
    if starts.is_object() && !unknown.is_empty() {
        rows.push(row("Weekly windows unknown", unknown.join(", ")));
    }
    rows.push(plain(
        "The user's work, launched on a lane: not Self-Reflect's overhead. Its share of each vendor's week: not measured (no vendor says how tokens map to its %).".into(),
    ));
    Section {
        heading: "Routed by CSR".into(),
        meta: if starts["claude_rolling"] == true {
            "load balancing · Claude last 7 days".into()
        } else {
            "load balancing".into()
        },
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
            activity(u),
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
    let u = &c.csr_cost.uses;
    json!({
        "title": TITLE,
        "kicker": v.kicker,
        "caption": v.caption,
        "metrics": {
            "starts": u["starts"], "dreamer": u["dreamer"],
            "activity": u["activity"], "lost_found": u["lost_found"],
        },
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
