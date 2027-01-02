//! Lost and found on the main page: the section of threads that went quiet or wait on you, and
//! the answers under a row (pane.py's `lost_sections`, `lost_rows`; `lost_asks` and the click are
//! in `threads.rs` and `pane.rs`). The threads are `s["lost"]`, which `carry.rs` fills.
use super::{array, num, recall::date, string, threads, truthy};
use serde_json::{json, Value};

/// On a phone, where the pane is the whole screen and tall, a section shows this many times the
/// items it caps.
pub const PHONE_MORE: usize = 2;

const WHEN: &str = "%m-%d %H:%M";

/// The threads Lost and found shows: not set aside, and lost or open (a thread's rank is its kind).
fn shown(s: &Value) -> Vec<&Value> {
    array(&s["lost"])
        .iter()
        .filter(|t| !truthy(&t["hidden"]) && t["rank"].as_u64().unwrap_or(9) < 3)
        .collect()
}

/// The Lost and found section: the top `most` threads that went quiet or wait on you, once there
/// is any.
pub fn lost_sections(s: &Value, now: f64, most: usize) -> Vec<Value> {
    let every = array(&s["lost"]);
    let shown = shown(s);
    let mut items = vec![];
    for (k, t) in shown.iter().take(most).enumerate() {
        let asks = threads::lost_asks(t);
        let state = string(&t["state"]);
        let times = t["times"].as_u64().unwrap_or(0);
        let lead = if state == "carried" {
            format!("from {}", string(&t["came_from"]))
        } else if state == "lost" {
            format!("quiet {}", super::pages::stamp(num(&t["last_seen"]), now))
        } else {
            "open".to_owned()
        };
        let meta = [
            lead,
            if times > 0 {
                format!("{times}×")
            } else {
                String::new()
            },
        ]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let flag = if truthy(&t["unlinked"]) {
            "handoff not linked"
        } else if truthy(&t["failed_at"]) {
            "its subagent failed"
        } else if truthy(&t["waiting"]) {
            "waiting on you"
        } else {
            ""
        };
        let why = if truthy(&t["why"]) {
            string(&t["why"]).to_owned()
        } else {
            format!(
                "First appeared {}, last {}, carried through {times} {}.",
                date(num(&t["first_seen"]), WHEN),
                date(num(&t["last_seen"]), WHEN),
                if times == 1 {
                    "compaction"
                } else {
                    "compactions"
                }
            )
        };
        let mut detail = vec![why];
        detail.extend(
            array(&t["detail"])
                .iter()
                .take(3)
                .map(|d| string(d).to_owned()),
        );
        items.push(json!({
            "key": format!("lost:{}", string(&t["key"])),
            "title": t["text"],
            "lines": 2,
            "meta": meta,
            "lost": t["key"],
            "top": k == 0,
            "flag": flag,
            "asks": asks,
            "thread": t,
            "send": asks["side"],
            "detail": detail,
        }));
    }
    if items.is_empty() {
        return vec![];
    }
    let top = &shown[..shown.len().min(most)];
    let at = top.iter().map(|t| num(&t["last_seen"])).fold(0., f64::max);
    vec![json!({
        "name": "lost",
        "title": "Lost and found",
        "right": format!("{} quiet · f all {}", shown.len(), every.len()),
        "items": items,
        "empty": "",
        "count": shown.len(),
        "at": if at > 0. { json!(at) } else { Value::Null },
        "waits": top.iter().any(|t| truthy(&t["waiting"])),
        "brief": format!("{} quiet", shown.len()),
    })]
}

/// The default view's Lost and found: the same rows, headed "Left over", with how many wait on you.
pub fn left_over(s: &Value, now: f64) -> Option<Value> {
    let mut section = lost_sections(s, now, 3).into_iter().next()?;
    let every = array(&s["lost"]);
    let waiting = every
        .iter()
        .filter(|t| !truthy(&t["hidden"]) && truthy(&t["waiting"]))
        .count();
    section["title"] = json!("Left over");
    section["right"] = json!(format!("{waiting} waiting · f all {}", every.len()));
    Some(section)
}

/// A thread's answers under its row (the top thread's always, any other's once opened): one
/// block per row, so a click knows the thread and, by its column, the answer. A row with no act
/// has a null one.
pub fn answer_blocks(
    item: &Value,
    width: usize,
    at: usize,
    sent: &Value,
    is_open: bool,
) -> Vec<(Vec<String>, Value)> {
    answer_blocks_for(
        item,
        width,
        at,
        sent,
        is_open,
        crate::bridge::item::Provider::Claude,
    )
}

/// Vendor-aware thread answers under a Lost and found row.
pub fn answer_blocks_for(
    item: &Value,
    width: usize,
    at: usize,
    sent: &Value,
    is_open: bool,
    provider: crate::bridge::item::Provider,
) -> Vec<(Vec<String>, Value)> {
    if !truthy(&item["lost"]) || !(item["top"] == true || is_open) {
        return vec![];
    }
    threads::lost_rows_for(item, width, at, sent, provider)
        .into_iter()
        .map(|(row, act)| (vec![row], act.unwrap_or(Value::Null)))
        .collect()
}
