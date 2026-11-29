//! Tail per-response usage receipts from the bound Codex worker rollout.

use std::{
    collections::HashSet,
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

struct Source {
    path: PathBuf,
    inode: u64,
    offset: u64,
}

pub(in crate::bridge) struct CodexUsage {
    sessions: PathBuf,
    sid: Option<String>,
    since: f64,
    source: Option<Source>,
    next: Instant,
    step: u64,
    responses: HashSet<String>,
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
            })
        });
        Some(Self {
            sessions,
            sid,
            since: store::now_secs(),
            source,
            next: Instant::now(),
            step: 0,
            responses: HashSet::new(),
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
        if self.source.is_none() {
            let (path, meta) = codex::worker_rollout(&self.sessions, sid, self.since)?;
            self.source = Some(Source {
                path,
                inode: meta.ino(),
                offset: 0,
            });
        }
        let source = self.source.as_mut()?;
        let Ok(file) = File::open(&source.path) else {
            self.source = None;
            return None;
        };
        let meta = file.metadata().ok()?;
        if meta.ino() != source.inode || meta.len() < source.offset {
            self.source = None;
            return None;
        }
        if meta.len() == source.offset {
            return None;
        }
        let mut reader = BufReader::new(file);
        reader.seek(SeekFrom::Start(source.offset)).ok()?;
        let mut remaining = READ_BYTES;
        let mut row = Vec::new();
        while remaining > 0 {
            row.clear();
            // Bound individual lines as well as the total work per tick.
            let bytes = reader
                .by_ref()
                .take(READ_BYTES)
                .read_until(b'\n', &mut row)
                .ok()?;
            if bytes == 0 || (bytes < READ_BYTES as usize && !row.ends_with(b"\n")) {
                break;
            }
            source.offset += bytes as u64;
            remaining = remaining.saturating_sub(bytes as u64);
            if !row.ends_with(b"\n") {
                continue;
            }
            let Ok(value) = serde_json::from_slice::<Value>(&row) else {
                continue;
            };
            if let Some(trip) = observe(
                guard,
                sid,
                self.since,
                &value,
                &mut self.responses,
                &mut self.step,
            ) {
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
    responses: &mut HashSet<String>,
    step: &mut u64,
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
    let input = payload["usage"]["input_tokens"].as_u64()?;
    if !responses.insert(payload["response_id"].as_str()?.into()) {
        return None;
    }
    *step += 1;
    // The per-response input count includes cached_input_tokens.
    guard.input_ceiling(Some(*step), input)
}
