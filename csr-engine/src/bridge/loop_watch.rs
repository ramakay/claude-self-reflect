//! Daemon tailer for enrolled, unmanaged Antigravity processes.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    item::{BodyKind, ItemKind, Origin, Provider, Trust},
    loop_guard::{Guard, Trip},
    run_state,
    schema::LoopLimits,
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use crate::{companion::private, import::agent_transcripts::loop_steps};

#[cfg(test)]
mod tests;

const MAX_READ: u64 = 2 * 1024 * 1024;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Source {
    stream: Option<PathBuf>,
    first_step: Option<i64>,
}

fn source_path(keep: &Path, sid: &str, pid: u32, start: i64) -> PathBuf {
    let key = format!("{sid}:{pid}:{start}");
    keep.join("bridge-loop-sources")
        .join(blake3::hash(key.as_bytes()).to_hex().as_str())
}

pub(super) fn declare(
    keep: &Path,
    session: &str,
    (pid, start): (u32, i64),
    stream: Option<&Path>,
    first_step: Option<u64>,
) -> Result<()> {
    if !scope::is_enabled(keep) || (stream.is_none() && first_step.is_none()) {
        return Ok(());
    }
    let path = source_path(keep, session, pid, start);
    let mut source: Source = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if let Some(stream) = stream {
        ensure!(
            stream.is_absolute() && stream.extension().is_some_and(|ext| ext == "jsonl"),
            "expected an absolute stream-json .jsonl path"
        );
        if source.stream.as_deref() != Some(stream) {
            source.stream = Some(stream.into());
        } else if source.first_step.is_some() || first_step.is_none() {
            return Ok(());
        }
    } else if source.first_step.is_some() {
        return Ok(());
    }
    source.first_step = source
        .first_step
        .or(first_step.and_then(|n| i64::try_from(n).ok()));
    private::write_atomic(&path, &serde_json::to_string(&source)?, keep)?;
    Ok(())
}

type Process = (String, u32, i64);

#[derive(Default)]
struct Tailers {
    db: Option<BridgeStore>,
    sessions: HashMap<Process, Tailer>,
}

struct Tailer {
    guard: Guard,
    stream: Option<PathBuf>,
    identity: Option<(u64, u64)>,
    offset: u64,
    oversized: bool,
    matches_session: bool,
    brain_step: Option<i64>,
    reported: HashSet<Option<u64>>,
    pending: Vec<Trip>,
}

impl Tailer {
    fn new(limits: LoopLimits, first_step: Option<i64>) -> Self {
        Self {
            guard: Guard::new(limits),
            stream: None,
            identity: None,
            offset: 0,
            oversized: false,
            matches_session: true,
            brain_step: first_step,
            reported: HashSet::new(),
            pending: Vec::new(),
        }
    }

    fn tail_stream(&mut self, path: &Path, sid: &str, limits: LoopLimits) -> Result<()> {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(meta.is_file(), "stream-json input must be a regular file");
        let identity = Some((meta.dev(), meta.ino()));
        if self.stream.as_deref() != Some(path)
            || self.identity != identity
            || self.offset > meta.len()
        {
            self.stream = Some(path.into());
            self.identity = identity;
            self.offset = 0;
            self.oversized = false;
            self.matches_session = true;
            self.guard = Guard::new(limits);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let start = self.offset;
        while self.offset - start < MAX_READ {
            line.clear();
            let read = (&mut reader).take(MAX_READ).read_until(b'\n', &mut line)?;
            if line.last() != Some(&b'\n') {
                // An incomplete ordinary record will be reread when completed.
                // An oversized record is skipped in bounded chunks.
                if self.oversized || read as u64 == MAX_READ {
                    self.oversized = true;
                    self.offset += read as u64;
                }
                break;
            }
            self.offset += read as u64;
            if std::mem::take(&mut self.oversized) {
                continue;
            }
            let Ok(event) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if let Some(seen) = event["conversation_id"]
                .as_str()
                .or_else(|| event["step_update"]["conversation_id"].as_str())
                .or_else(|| event["result"]["conversation_id"].as_str())
            {
                // A declared path can be rotated to a different conversation.
                if self.matches_session != (seen == sid) {
                    self.guard = Guard::new(limits);
                }
                self.matches_session = seen == sid;
            }
            if !self.matches_session {
                continue;
            }
            if let Some(trip) = self.guard.event(Provider::Agy, &event) {
                self.observe(trip);
            }
        }
        Ok(())
    }

    fn tail_brain(&mut self, file: &Path) -> Result<()> {
        loop_steps(file, self.brain_step, |index, text| {
            self.brain_step = Some(index);
            if let Ok(index) = u64::try_from(index) {
                if self.reported.contains(&Some(index)) {
                    return;
                }
                if let Some(trip) = self.guard.snapshot(index, text) {
                    self.observe(trip);
                }
            }
        })
    }

    fn observe(&mut self, trip: Trip) {
        if self.reported.insert(trip.step) {
            self.pending.push(trip);
        }
    }
}

impl Tailers {
    fn tick(&mut self, keep: &Path, brain: &Path) -> Result<()> {
        let path = store::default_path(keep);
        if !scope::is_enabled(keep) || !path.is_file() {
            self.sessions.clear();
            self.db = None;
            return Ok(());
        }
        if self.db.is_none() {
            self.db = Some(BridgeStore::open(&path)?);
        }
        let db = self.db.as_ref().unwrap();
        let sessions = db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT session, agent_pid, agent_started_at, room, worktree FROM bridge_sessions
                 WHERE provider='agy' AND left_at IS NULL
                   AND agent_pid IS NOT NULL AND agent_started_at IS NOT NULL",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        (row.get(0)?, row.get(1)?, row.get(2)?),
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<(Process, String, String)>>>()?;
            Ok(rows)
        })?;
        if sessions.is_empty() {
            self.sessions.clear();
            return Ok(());
        }
        let managed: HashSet<_> = run_state::list(keep)?
            .into_iter()
            .map(|run| (run.pid, run.start))
            .collect();
        let limits = owner_limits(keep);
        let mut live = HashSet::new();
        for ((sid, pid, start), room, worktree) in sessions {
            if managed.contains(&(pid, start))
                || !scope::is_agent_process_alive(pid, Some(start))
                || !crate::companion::paths::valid_id(&sid)
            {
                continue;
            }
            let source: Source = fs::read(source_path(keep, &sid, pid, start))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let key = (sid.clone(), pid, start);
            live.insert(key.clone());
            let tailer = self
                .sessions
                .entry(key)
                .or_insert_with(|| Tailer::new(limits, source.first_step));
            let transcript = brain.join(format!("{sid}.db"));
            if let Some(stream) = &source.stream {
                if let Err(e) = tailer.tail_stream(stream, &sid, limits) {
                    tracing::debug!(%e, "bridge agy stream unavailable");
                }
            } else if transcript.is_file() {
                if let Err(e) = tailer.tail_brain(&transcript) {
                    tracing::debug!(%e, "bridge agy transcript unavailable");
                }
            }
            let origin = Origin {
                provider: Provider::Agy,
                session: sid,
                worktree,
            };
            tailer.pending.retain(|trip| {
                match publish(db, keep, &room, &origin, pid, start, trip) {
                    Ok(()) => false,
                    Err(e) => {
                        tracing::warn!(%e, "bridge agy loop blocker will retry");
                        true
                    }
                }
            });
        }
        self.sessions.retain(|key, _| live.contains(key));
        Ok(())
    }
}

fn owner_limits(keep: &Path) -> LoopLimits {
    fs::read_to_string(keep.join("bridge.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Value>().ok())
        .and_then(|cfg| cfg.get("safety")?.get("loop_guard").cloned())
        .and_then(|value| value.try_into::<LoopLimits>().ok())
        .filter(|limits| {
            limits.output_tokens > 0 && limits.input_tokens > 0 && limits.repeated_lines > 0
        })
        .unwrap_or_default()
}

fn publish(
    db: &BridgeStore,
    keep: &Path,
    room: &str,
    origin: &Origin,
    pid: u32,
    start: i64,
    trip: &Trip,
) -> Result<()> {
    if !scope::is_enabled(keep) {
        return Ok(());
    }
    let lead = super::lead::record(keep, room)?.map(|record| record.lead.session);
    let report = trip.report(
        &format!("session agy:{}", origin.session),
        pid,
        "looping, lead action needed",
    );
    // A room blocker reaches all active room peers, including the room lead,
    // with one durable item. The daemon never signals unmanaged processes.
    db.publish(PublishRequest {
        room: room.into(), origin: origin.clone(), kind: ItemKind::Blocker,
        summary: report.lines().next().unwrap_or("looping").into(),
        data: json!({"pid":pid, "step":trip.step, "output_tokens":trip.tokens, "input_tokens":trip.input_tokens, "lead_session":lead}),
        to: None, body: Some((BodyKind::ToolOutput, report)), enforce_body_cap: false,
        trust: Trust::Observed, event_key: format!("agy-loop:{pid}:{start}:{:?}", trip.step),
        caused_by: None, observed_at: store::now_secs(), ttl_secs: None,
    }, Some(keep))?;
    Ok(())
}

pub(crate) fn watch(
    keep: PathBuf,
    home: PathBuf,
    shutdown: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    let brain = home.join(".gemini/antigravity-cli/conversations");
    tokio::task::spawn_blocking(move || {
        let mut tailers = Tailers::default();
        while !shutdown.load(Ordering::Acquire) {
            if let Err(e) = tailers.tick(&keep, &brain) {
                tracing::debug!(%e, "bridge agy loop pass will retry");
            }
            std::thread::sleep(crate::runtime::loop_tick(1).max(Duration::from_millis(20)));
        }
    })
}
