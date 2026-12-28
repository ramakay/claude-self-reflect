pub mod admin_cost;
pub mod agents;
pub mod agy;
pub(crate) mod agy_login;
pub mod api_credit;
pub mod api_setup;
pub mod app;
mod bell;
pub mod breakdown;
pub mod bridge_view;
pub mod brief;
pub mod card;
pub mod carry;
pub mod claude_compact;
pub mod claude_quota;
pub mod cli;
pub mod clipboard;
pub mod coach;
pub mod codex_compact;
pub mod codex_runs;
pub mod compact;
pub mod compact_press;
mod compaction_scan;
pub mod console_balance;
pub mod console_setup;
pub mod contract;
pub mod csr_use;
pub mod db;
pub mod dormant;
pub mod dream_score;
pub mod dream_verdict;
pub mod dream_verdict_queue;
pub mod dreams;
#[cfg(feature = "rune-native")]
pub mod duck_score;
pub(crate) mod duck_window;
#[cfg(feature = "rune-native")]
pub mod duck_words;
mod envelopes;
pub mod faults;
pub mod feed;
pub mod flight;
pub mod forecast;
pub mod forecast_head;
pub mod gate;
mod goal_courier;
#[cfg(feature = "rune-native")]
pub mod goal_yes;
pub mod goals;
pub mod gpu_files;
pub mod handed;
pub mod handoff;
pub mod herdr_events;
pub mod hook_json;
pub mod infinite;
pub mod info;
pub mod layout;
pub mod lease;
pub mod live_eval;
pub mod lost;
pub mod lostmain;
pub mod masthead;
pub mod memo;
pub mod native_warn;
pub mod neon;
pub mod note;
pub mod pages;
pub mod pane;
mod pane_keys;
pub mod panel;
pub mod paste;
pub mod paths;
pub mod phone;
mod pid_file;
pub mod png;
pub mod private;
pub mod pyfmt;
pub mod readings;
pub mod recall;
pub mod relay;
pub mod render;
pub mod repo_recap;
pub mod retire;
pub mod same_page;
pub mod send;
pub mod session;
mod session_title;
pub mod session_value;
pub mod shiftmap;
pub mod sleep_log;
pub mod sources;
pub mod stands;
pub mod start;
pub mod store;
pub mod story;
mod tail;
pub mod terminal_pace;
pub mod threads;
pub mod usage;
pub mod value;
pub mod vendor_copy;
pub mod vendor_meter;
pub mod wake;
pub mod wake_input;
pub mod watch;
pub mod work_name;
pub mod ysk;
/// Borrow an array, treating missing or differently typed values as empty.
fn array(v: &serde_json::Value) -> &[serde_json::Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
/// Read a number, treating missing or differently typed values as zero.
fn num(v: &serde_json::Value) -> f64 {
    v.as_f64().unwrap_or(0.)
}
/// Borrow a string, treating missing or differently typed values as empty.
fn string(v: &serde_json::Value) -> &str {
    v.as_str().unwrap_or("")
}

fn truthy(v: &serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(_) => num(v) != 0.,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
