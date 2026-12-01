//! Opt-in reader for the Claude companion relay.
use super::{
    paths::{folders, now, read_json, Paths},
    private,
};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::PathBuf};

pub(crate) mod reasons;
mod seat;
mod view;
pub(crate) use seat::READER_BUSY;
pub(crate) use view::clean;
pub const MODEL: &str = "gemini-4-neon-high";
const GOOGLE_NOTICE: &str =
    "The Neon reader sends scrubbed Claude Code and Codex session text to Google through agy.";

#[derive(Debug, clap::Args)]
pub struct ReaderArgs {
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, clap::Subcommand)]
enum Action {
    Host,
    Neon,
    Status,
    #[command(hide = true)]
    Probe {
        #[arg(long)]
        session: String,
    },
}

pub(super) fn selected(paths: &Paths) -> bool {
    std::env::var("CSR_NO_NEON").as_deref() != Ok("1")
        && std::env::var_os("CSR_READER")
            .map(|s| s.to_string_lossy().into_owned())
            .or_else(|| std::fs::read_to_string(paths.keep.join("reader")).ok())
            .is_some_and(|s| s.trim() == "neon")
}

pub(crate) fn claude_dream_writer(paths: &Paths) -> bool {
    std::env::var_os("CSR_DREAM_WRITER")
        .map(|v| v.to_string_lossy().into_owned())
        .or_else(|| std::fs::read_to_string(paths.keep.join("dream-writer")).ok())
        .is_some_and(|s| s.trim() == "claude")
}

/// A quiet look made no reader attempt. It leaves the last attempt's result in force.
pub(super) fn pane_reader(paths: &Paths, sid: &str, records: &[Value]) -> Value {
    let outcome = records.iter().rev().find_map(|row| {
        let outcome = row["outcome"].as_str()?;
        (row["session"] == sid
            && row["kind"] == "look"
            && !matches!(outcome, "quiet" | "started" | "dreaming"))
        .then_some(outcome)
    });
    let neon = selected(paths);
    let denied_or_err =
        outcome.filter(|s| s.starts_with("neon-denied") || s.starts_with("neon-error"));
    let mut reader = json!({
        "neon": neon,
        "denied": outcome.is_some_and(|s| s.starts_with("neon-denied")),
    });
    if let Some(reason) = denied_or_err {
        reader["denied_reason"] = json!(reason);
    }
    if neon && claude_dream_writer(paths) {
        reader["split"] = json!(true);
    }
    reader
}

fn meter(paths: &Paths) -> (Option<f64>, Value) {
    let reading = read_json(&paths.keep.join(super::agy::FILE));
    let group = super::array(&reading["groups"])
        .iter()
        .find(|g| g["name"] == "Gemini Models")
        .cloned()
        .unwrap_or(Value::Null);
    (reading["at"].as_f64(), group)
}

fn weekly_left(group: &Value, now: f64) -> Option<f64> {
    let bucket = super::array(&group["buckets"])
        .iter()
        .find(|b| b["window"] == "weekly")?;
    let left = bucket["left"]
        .as_f64()
        .filter(|n| (0.0..=1.0).contains(n))?;
    match bucket["resets"].as_f64().filter(|r| *r > 0.) {
        Some(r) if r <= now => Some(1.),
        _ => Some(left),
    }
}

pub fn run(args: &ReaderArgs) -> anyhow::Result<()> {
    let paths = Paths::from_env();
    if let Some(word) = match args.action.as_ref() {
        Some(Action::Host) => Some("host"),
        Some(Action::Neon) => Some("neon"),
        None | Some(Action::Status) => None,
        Some(Action::Probe { session }) => return probe(paths, session),
    } {
        if word == "neon" {
            eprintln!("{GOOGLE_NOTICE}");
        }
        private::write_atomic(&paths.keep.join("reader"), word, &paths.keep)?;
    }
    let (at, group) = meter(&paths);
    let ids: BTreeSet<_> = ["neon/sessions", "neon/looks"]
        .into_iter()
        .flat_map(|dir| folders(&paths.keep.join(dir)))
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| p.file_stem()?.to_str().map(str::to_owned))
        .collect();
    let sessions: Vec<_> = ids
        .iter()
        .filter_map(|sid| {
            let state = read_json(&paths.kept_file("neon/sessions", sid)?);
            Some(json!({"session":sid,"thread":state["thread"]["id"],"last_look":last(&paths,sid)}))
        })
        .collect();
    let latest = sessions
        .iter()
        .map(|s| &s["last_look"])
        .filter(|look| look["at"].is_number())
        .max_by(|a, b| super::num(&a["at"]).total_cmp(&super::num(&b["at"])));
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"reader":if selected(&paths) {"neon"} else {"host"},
        "gemini_meter":group,"weekly_left":weekly_left(&group, now()),"meter_age_seconds":at.map(|v| now()-v),"last_neon_look":latest,"sessions":sessions}))?
    );
    Ok(())
}

fn probe(paths: Paths, session: &str) -> anyhow::Result<()> {
    use super::app::dreamer::text::{neon_dream_prompt, parse_sections, reading_prompt};
    let seat = Seat::selected(paths).ok_or_else(|| anyhow::anyhow!("Neon reader is off"))?;
    let prompt = if claude_dream_writer(&seat.paths) {
        reading_prompt(&[])
    } else {
        neon_dream_prompt("", &[], &[], &[], "", &[])
    };
    let reply = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(seat.read(session, &prompt, now()))
        .map_err(anyhow::Error::msg)?;
    let sections = parse_sections(reply["text"].as_str().unwrap_or_default());
    println!(
        "{}",
        json!({
            "duration_seconds": reply["duration_seconds"], "usage": reply["usage"],
            "same_page_parsed": sections["same_page"].is_object(),
            "confusing_claude": super::array(&sections["confusing_claude"]).len(),
            "should_be": super::array(&sections["should_be"]).len(),
        })
    );
    Ok(())
}

#[derive(Clone)]
pub struct Seat {
    pub paths: Paths,
    pub binary: PathBuf,
}

impl Seat {
    pub fn selected(paths: Paths) -> Option<Self> {
        selected(&paths).then(|| {
            let binary = super::agy::binary(&paths.home).unwrap_or_else(|| PathBuf::from("agy"));
            Self { paths, binary }
        })
    }
}

pub(super) fn last(paths: &Paths, sid: &str) -> Value {
    paths
        .kept_file("neon/looks", sid)
        .map_or(Value::Null, |p| read_json(&p))
}

pub(crate) fn record(paths: &Paths, row: &Value) -> std::io::Result<()> {
    if matches!(
        row["outcome"].as_str(),
        Some("spent" | "skip" | "budget" | "quiet")
    ) {
        return Ok(());
    }
    if let Some(p) = row["session"]
        .as_str()
        .and_then(|s| paths.kept_file("neon/looks", s))
    {
        let mut receipt = json!({"at":row["at"],"session":row["session"],"outcome":row["outcome"],"tokens":row["tokens"],"usage":row["usage"],"duration_seconds":row["duration_seconds"]});
        if let Some(retry) = row.get("reader_retry") {
            receipt["reader_retry"] = retry.clone();
        }
        private::write_atomic(&p, &receipt.to_string(), &paths.keep)?;
    }
    Ok(())
}
