//! Tail per-response usage receipts from the bound Codex worker rollout.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::PathBuf,
    time::{Duration, Instant},
};

use serde_json::Value;

use super::{Guard, Trip};
use crate::bridge::{codex, item::Provider, run_state::Run, store};

const POLL: Duration = Duration::from_secs(1);
const READ_BYTES: u64 = 2 * 1024 * 1024;
/// File times are stamped from a coarse kernel clock that can lag `now_secs()` by a tick, and
/// some file systems keep whole seconds. A rollout the worker writes right after the spawn can
/// therefore read as older than `since`. The session id and each receipt's own timestamp still
/// decide what counts, so this only widens the file lookup.
const MTIME_SLACK_SECS: f64 = 2.;

struct Source {
    path: PathBuf,
    inode: u64,
    offset: u64,
    skipping_line: bool,
}

impl Source {
    fn open(&self) -> Option<(File, u64)> {
        let file = File::open(&self.path).ok()?;
        let meta = file.metadata().ok()?;
        (meta.ino() == self.inode && meta.len() >= self.offset).then_some((file, meta.len()))
    }
}

struct SeenResponse {
    step: u64,
    input_seen: bool,
    output_seen: bool,
}

pub(in crate::bridge) struct CodexUsage {
    sessions: PathBuf,
    sid: Option<String>,
    since: f64,
    source: Option<Source>,
    next: Instant,
    responses: HashMap<String, SeenResponse>,
}

impl CodexUsage {
    pub(in crate::bridge) fn before_start(run: &Run) -> Option<Self> {
        if run.provider != Provider::Codex {
            return None;
        }
        let home = dirs::home_dir()?;
        let sessions = crate::hooks::install_codex::codex_home(&home).join("sessions");
        let sid = run.conversation.clone();
        let source = sid.as_deref().and_then(|sid| {
            let (path, meta) = codex::worker_rollout(&sessions, sid, 0.)?;
            Some(Source {
                path,
                inode: meta.ino(),
                offset: meta.len(),
                skipping_line: false,
            })
        });
        Some(Self {
            sessions,
            sid,
            since: store::now_secs(),
            source,
            next: Instant::now(),
            responses: HashMap::new(),
        })
    }

    pub(super) fn bind(&mut self, event: &Value) {
        if self.sid.is_none() && event["type"] == "thread.started" {
            self.sid = event["thread_id"].as_str().map(str::to_owned);
            self.next = Instant::now();
        }
    }

    pub(super) fn poll(&mut self, guard: &Guard, tick: Instant, finished: bool) -> Option<Trip> {
        if !finished && tick < self.next {
            return None;
        }
        self.next = tick + POLL;
        let sid = self.sid.as_deref()?;
        let (file, end) = if let Some(open) = self.source.as_ref().and_then(Source::open) {
            open
        } else {
            self.source = None;
            let (path, meta) =
                codex::worker_rollout(&self.sessions, sid, self.since - MTIME_SLACK_SECS)?;
            let source = Source {
                path,
                inode: meta.ino(),
                offset: 0,
                skipping_line: false,
            };
            let open = source.open()?;
            self.source = Some(source);
            open
        };
        let source = self.source.as_mut()?;
        // Live work stays bounded. At exit, drain through the length sampled at open.
        let available = end - source.offset;
        let mut remaining = if finished {
            available
        } else {
            available.min(READ_BYTES)
        };
        if remaining == 0 {
            return None;
        }
        let mut reader = BufReader::new(file);
        reader.seek(SeekFrom::Start(source.offset)).ok()?;
        let mut row = Vec::new();
        while remaining > 0 {
            row.clear();
            // Read a whole row when it crosses the live budget, up to one extra batch.
            let bytes = reader
                .by_ref()
                .take(READ_BYTES.min(end - source.offset))
                .read_until(b'\n', &mut row)
                .ok()? as u64;
            let complete = row.ends_with(b"\n");
            if bytes == 0 || (!complete && bytes < READ_BYTES) {
                break;
            }
            source.offset += bytes;
            remaining = remaining.saturating_sub(bytes);
            if !complete {
                source.skipping_line = true;
                continue;
            }
            if std::mem::take(&mut source.skipping_line) {
                continue;
            }
            let Ok(value) = serde_json::from_slice::<Value>(&row) else {
                continue;
            };
            if let Some(trip) = observe(guard, sid, self.since, &value, &mut self.responses) {
                return Some(trip);
            }
        }
        None
    }
}

fn observe(
    guard: &Guard,
    sid: &str,
    since: f64,
    row: &Value,
    responses: &mut HashMap<String, SeenResponse>,
) -> Option<Trip> {
    // Codex 0.172 emits a paired token_count snapshot. Only the response
    // receipt counts as a step, so the pair cannot be counted twice.
    if row["type"] != "token_usage_record" || row["payload"]["thread_id"] != sid {
        return None;
    }
    let at = chrono::DateTime::parse_from_rfc3339(row["timestamp"].as_str()?).ok()?;
    if (at.timestamp_millis() as f64 / 1000.) < since {
        return None;
    }
    let payload = &row["payload"];
    let usage = &payload["usage"];
    let input = usage["input_tokens"].as_u64();
    let output = usage["output_tokens"].as_u64();
    if input.is_none() && output.is_none() {
        return None;
    }
    let step = responses.len() as u64 + 1;
    let response = responses
        .entry(payload["response_id"].as_str()?.into())
        .or_insert(SeenResponse {
            step,
            input_seen: false,
            output_seen: false,
        });
    // A partial receipt must not suppress a later sample for the missing metric.
    let input = input.filter(|_| !std::mem::replace(&mut response.input_seen, true));
    let output = output.filter(|_| !std::mem::replace(&mut response.output_seen, true));
    let step = Some(response.step);
    // The per-response input count includes cached_input_tokens.
    input
        .and_then(|tokens| guard.input_ceiling(step, tokens))
        .or_else(|| output.and_then(|tokens| guard.output_ceiling(step, tokens)))
}
