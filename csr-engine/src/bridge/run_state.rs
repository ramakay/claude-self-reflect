use super::{
    gates::{self, Reading},
    item::{self, BodyKind, ItemKind, Origin, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use crate::companion::private;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Instant, SystemTime},
};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GuardIncident {
    pub reason: String,
    pub published: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoppedBy {
    pub at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<item::Provider>,
}

impl StoppedBy {
    pub(crate) fn description(&self) -> String {
        match (&self.session, self.provider) {
            (Some(session), Some(provider)) => {
                format!("stopped by {}:{session}", provider.as_str())
            }
            _ => "stopped by an unattributed shell".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    #[serde(default)]
    pub supervisor: Option<(u32, i64)>,
    pub id: String,
    pub lane: String,
    pub worktree: PathBuf,
    pub directory: PathBuf,
    pub label: String,
    pub room: String,
    pub lead: Origin,
    pub task_key: String,
    pub conversation: Option<String>,
    pub provider: item::Provider,
    pub model: String,
    pub created: f64,
    pub pid: u32,
    pub start: i64,
    pub argv: String,
    pub state: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<StoppedBy>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) sandbox_bypasses: BTreeSet<String>,
    pub last_item: String,
    pub grants: Vec<String>,
    #[serde(default)]
    pub unguarded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_incident: Option<GuardIncident>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) budget: Option<super::budget::Budget>,
    pub before: Vec<Reading>,
    pub after: Vec<Reading>,
    /// When this attempt ran, for the quota delta (see `gate_delta`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<super::gate_delta::RunWindow>,
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seat: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub lead_term: u64,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

pub(crate) fn env_run_id() -> Option<String> {
    std::env::var("CSR_BRIDGE_RUN")
        .ok()
        .or_else(|| std::env::var("CSR_BRIDGE_SEAT").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
pub(crate) fn supervisor_terminal(state: &str) -> bool {
    state == "stopped" || state.starts_with("looping, ") || state.starts_with("budget, ")
}

pub fn registry(keep: &Path) -> PathBuf {
    keep.join("bridge-control")
}
pub fn lock(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?)
}
pub fn control(keep: &Path, id: &str) -> Result<PathBuf> {
    let uuid = Uuid::parse_str(id)?;
    Ok(registry(keep).join(uuid.to_string()))
}
fn read_state(file: &Path, id: &str) -> Result<Run> {
    Ok(serde_json::from_slice(
        &fs::read(file).with_context(|| format!("read run {id}"))?,
    )?)
}

pub fn read(keep: &Path, id: &str) -> Result<Run> {
    let mut run = read_state(&control(keep, id)?.join("state.json"), id)?;
    match super::lead::route(keep, &run) {
        Ok(Some(lead)) => run.lead = lead,
        Ok(None) => {}
        Err(e) => eprintln!("bridge: using the stored run lead: {e}"),
    }
    Ok(run)
}
pub fn save(keep: &Path, r: &Run) -> Result<()> {
    let dir = control(keep, &r.id)?;
    let mut value = serde_json::to_value(r)?;
    value["argv"] = json!(if r.argv.is_empty() || r.argv.starts_with("blake3:") {
        r.argv.clone()
    } else {
        argv_digest(&r.argv)
    });
    let clean = |s: &mut Value| -> Result<()> {
        if let Some(text) = s.as_str() {
            *s = json!(super::sanitize::scrub_bridge_text(text)?.0);
        }
        Ok(())
    };
    for key in ["detail", "label"] {
        clean(&mut value[key])?;
    }
    if let Some(incident) = value.get_mut("guard_incident").filter(|v| v.is_object()) {
        clean(&mut incident["reason"])?;
    }
    for readings in [&r.before, &r.after].into_iter().zip(["before", "after"]) {
        for (i, reading) in readings.0.iter().enumerate() {
            value[readings.1][i]["message"] =
                json!(super::sanitize::scrub_bridge_text(&reading.message)?.0);
        }
    }
    let data = serde_json::to_string_pretty(&value)?;
    private::write_atomic(&dir.join("state.json"), &data, &dir)?;
    private::write_atomic(&r.directory.join("state.json"), &data, &r.directory)?;
    if let Err(err) = super::helper_assignment::update(keep, r) {
        tracing::debug!(error = %store::safe_err(&err), "helper assignment update skipped");
    }
    Ok(())
}
pub fn update<T>(keep: &Path, id: &str, f: impl FnOnce(&mut Run) -> Result<T>) -> Result<T> {
    let guard = lock(&control(keep, id)?.join("state.lock"))?;
    fs2::FileExt::lock_exclusive(&guard)?;
    let _guard = super::HeldFlock(guard);
    update_locked(keep, id, f)
}

pub(super) fn update_locked<T>(
    keep: &Path,
    id: &str,
    f: impl FnOnce(&mut Run) -> Result<T>,
) -> Result<T> {
    let mut r = read(keep, id)?;
    let ret = f(&mut r)?;
    save(keep, &r)?;
    Ok(ret)
}
/// One list reads each room lead once. The lead record is atomic and contains every run's
/// launcher, so all adopted runs in a room get a consistent routing decision.
fn route_list(keep: &Path, runs: &mut [Run]) {
    let mut leads = HashMap::<String, Option<super::lead::RoomLead>>::new();
    for run in runs {
        let lead = leads.entry(run.room.clone()).or_insert_with(|| {
            match super::lead::record(keep, &run.room) {
                Ok(record) => record,
                Err(e) => {
                    eprintln!("bridge: using the stored run lead: {e}");
                    None
                }
            }
        });
        if let Some(lead) = lead.as_ref().filter(|l| l.launchers.contains_key(&run.id)) {
            run.lead = lead.lead.clone();
        }
    }
}

fn state_files(keep: &Path) -> Result<Vec<(String, PathBuf, fs::Metadata)>> {
    let read = match fs::read_dir(registry(keep)) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut files = Vec::new();
    for e in read {
        let entry = e?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let file = entry.path().join("state.json");
        let metadata = match fs::metadata(&file) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let id = entry.file_name();
        let id = id.to_str().context("invalid run directory")?;
        // Keep the validated canonical UUID path used by read(). Normally that is exactly
        // the directory we just inspected, so no second metadata call is needed.
        let canonical = control(keep, id)?.join("state.json");
        let metadata = if canonical == file {
            metadata
        } else {
            fs::metadata(&canonical)?
        };
        files.push((id.to_owned(), canonical, metadata));
    }
    Ok(files)
}

pub fn list(keep: &Path) -> Result<Vec<Run>> {
    let mut runs: Vec<Run> = state_files(keep)?
        .iter()
        .map(|(id, file, _)| read_state(file, id))
        .collect::<Result<_>>()?;
    route_list(keep, &mut runs);
    runs.sort_by(|a, b| a.created.total_cmp(&b.created));
    Ok(runs)
}

/// One frame's runs and their observed registry mtimes. Used by the team to age out ended
/// sessions without statting files the frame has just inspected.
#[derive(Default)]
pub(crate) struct ViewRuns {
    rows: Vec<Run>,
    pub(crate) modified: HashMap<String, Option<SystemTime>>,
}

impl std::ops::Deref for ViewRuns {
    type Target = [Run];
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

/// Per-pane cache of raw registry files. It never retains a routing decision or a liveness
/// reading, and validates the file identity on every frame. The bound limits memory when owners
/// retain a large amount of run history. Files outside the cache are still read and displayed.
#[derive(Default)]
pub(crate) struct ViewCache {
    entries: HashMap<PathBuf, (crate::companion::gate::Stamp, Run)>,
    #[cfg(test)]
    reads: usize,
}

impl ViewCache {
    const MAX_FILES: usize = 512;

    pub(crate) fn list(&mut self, keep: &Path) -> Result<ViewRuns> {
        let files = state_files(keep)?;
        let mut previous = std::mem::take(&mut self.entries);
        let mut view = ViewRuns {
            rows: Vec::with_capacity(files.len()),
            modified: HashMap::with_capacity(files.len()),
        };
        for (id, file, metadata) in files {
            let stamp = crate::companion::gate::Stamp::from_metadata(&metadata);
            let run = match previous.remove(&file) {
                Some((old, run)) if stamp == old => run,
                _ => {
                    #[cfg(test)]
                    {
                        self.reads += 1;
                    }
                    read_state(&file, &id)?
                }
            };
            if self.entries.len() < Self::MAX_FILES {
                self.entries.insert(file, (stamp, run.clone()));
            }
            view.modified.insert(id, metadata.modified().ok());
            view.rows.push(run);
        }
        route_list(keep, &mut view.rows);
        view.rows.sort_by(|a, b| a.created.total_cmp(&b.created));
        Ok(view)
    }
}

pub fn valid_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && !name.starts_with(['-', '.'])
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "invalid name {name:?}"
    );
    Ok(())
}
pub fn input(file: &Path) -> Result<String> {
    if file == Path::new("-") {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        Ok(s)
    } else {
        fs::read_to_string(file).map_err(|e| {
            let raw = file.display().to_string();
            let hint = if e.kind() == std::io::ErrorKind::NotFound && raw.contains(' ') {
                ". `--message` takes a file. Use `--text` for the message itself."
            } else {
                ""
            };
            anyhow::anyhow!("read message file {raw}: {e}{hint}")
        })
    }
}
pub fn write(r: &Run, relative: &str, text: &str) -> Result<()> {
    let (text, _) = super::sanitize::scrub_bridge_text(text)?;
    private::write_atomic(&r.directory.join(relative), &text, &r.directory)?;
    Ok(())
}
pub(super) fn scrub_git_repo_env(cmd: &mut Command) -> &mut Command {
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_LITERAL_PATHSPECS",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

pub fn git(w: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(w).args(args);
    scrub_git_repo_env(&mut cmd);
    gates::output(&mut cmd)
}
pub fn identity(w: &Path, keep: &Path, explicit: Option<&str>) -> Result<(String, Origin)> {
    let db = BridgeStore::open(&store::default_path(keep))?;
    identity_with_store(w, &db, explicit)
}

pub fn identity_with_store(
    w: &Path,
    db: &BridgeStore,
    explicit: Option<&str>,
) -> Result<(String, Origin)> {
    identity_inner(w, db, explicit, false)
}

pub fn identity_read_only(
    w: &Path,
    db: &BridgeStore,
    explicit: Option<&str>,
) -> Result<(String, Origin)> {
    identity_inner(w, db, explicit, true)
}

fn identity_inner(
    w: &Path,
    db: &BridgeStore,
    explicit: Option<&str>,
    read_only: bool,
) -> Result<(String, Origin)> {
    let (room, worktree) = scope::resolve_room(w, Instant::now() + crate::process::GIT_TIMEOUT)
        .context("worktree has no bridge room")?;
    let origin = if let Some(spec) = explicit {
        let (provider, session) = spec.split_once(':').context("expected provider:session")?;
        valid_name(session)?;
        let origin = Origin {
            provider: item::Provider::parse(provider).context("unknown lead provider")?,
            session: session.into(),
            worktree,
        };
        if let Some(existing) = db.session_by_id(session)? {
            ensure!(
                existing.room == room,
                "lead session {session} is in room {}, not this repository's room ({room})",
                existing.room
            );
            ensure!(
                existing.provider == origin.provider,
                "lead session {session} is enrolled as {}, not {}",
                existing.provider.as_str(),
                origin.provider.as_str()
            );
            ensure!(
                existing.left_at.is_none(),
                "lead session {session} already left room ({room})"
            );
        } else {
            bail!(
                "lead session {session} is not enrolled in this repository's room ({room}); start a session in this repository or run `csr-engine companion bridge join`"
            );
        }
        origin
    } else {
        let bind = if read_only {
            scope::lookup_mcp(db)
        } else {
            scope::bind_mcp(db)
        };
        match bind {
            scope::BindResult::Bound(b) if b.room == room => b.origin,
            _ => anyhow::bail!(
                "no enrolled provider ancestor in this room; specify --lead provider:session"
            ),
        }
    };
    Ok((room, origin))
}
pub fn run_id(room: &str, lead: &Origin, key: &str) -> String {
    let item = item::item_id(room, &lead.session, ItemKind::Task, key);
    Uuid::new_v5(&Uuid::NAMESPACE_OID, item.as_bytes()).to_string()
}
pub fn emit(keep: &Path, r: &Run, kind: ItemKind, text: &str, agent: bool) -> Result<String> {
    emit_numbered(keep, r, kind, text, agent, None)
}

pub fn emit_numbered(
    keep: &Path,
    r: &Run,
    kind: ItemKind,
    text: &str,
    agent: bool,
    question: Option<usize>,
) -> Result<String> {
    ensure!(scope::is_enabled(keep), "bridge disabled");
    let _guard = super::lead::room_lock(keep, &r.room, false)?;
    emit_locked(keep, r, kind, text, agent, question)
}

pub(super) fn emit_locked(
    keep: &Path,
    r: &Run,
    kind: ItemKind,
    text: &str,
    agent: bool,
    question: Option<usize>,
) -> Result<String> {
    publish_locked(keep, r, kind, text, agent, question, None)
}

pub(super) fn emit_sandbox_bypass(
    keep: &Path,
    r: &Run,
    step: u64,
    command: &str,
    fingerprint: &str,
) -> Result<String> {
    let _guard = super::lead::room_lock(keep, &r.room, false)?;
    publish_locked(
        keep,
        r,
        ItemKind::ContextState,
        &format!("agy sandbox bypass: run {} step {step} · {command}", r.id),
        true,
        None,
        Some((
            format!("sandbox-bypass:{}:{fingerprint}", r.id),
            json!({"run": r.id, "step": step, "command": command, "sandbox_bypass": true}),
        )),
    )
}

fn publish_locked(
    keep: &Path,
    r: &Run,
    kind: ItemKind,
    text: &str,
    agent: bool,
    question: Option<usize>,
    observed: Option<(String, Value)>,
) -> Result<String> {
    ensure!(scope::is_enabled(keep), "bridge disabled");
    let room = super::lead::record(keep, &r.room)?;
    let assignment = (!r.seat)
        .then_some(room.as_ref())
        .flatten()
        .filter(|room| room.launchers.contains_key(&r.id));
    let lead = assignment.map_or(&r.lead, |room| &room.lead);
    let launcher = assignment.map_or(&r.lead, |room| &room.launchers[&r.id]);
    let peer = Origin {
        provider: r.provider,
        session: r
            .conversation
            .clone()
            .context("waiting for conversation id")?,
        worktree: r.worktree.to_string_lossy().into_owned(),
    };
    let db = BridgeStore::open(&store::default_path(keep))?;
    if kind == ItemKind::Task {
        store::explicit_join(
            &db,
            &r.room,
            &peer,
            Some((r.pid, r.start)),
            store::now_secs(),
        )?;
    }
    let (origin, to) = if agent {
        (peer, &lead.session)
    } else {
        let from_launcher = kind == ItemKind::Task
            || super::lead::verified_origin(keep, &r.room)
                .is_some_and(|caller| caller.session == launcher.session);
        (
            if from_launcher {
                launcher.clone()
            } else {
                lead.clone()
            },
            &peer.session,
        )
    };
    let task = item::item_id(&r.room, &launcher.session, ItemKind::Task, &r.task_key);
    let caused_by =
        (agent || (kind != ItemKind::Task && origin.session != launcher.session)).then_some(task);
    let summary = item::truncate_utf8(
        text.lines()
            .find(|s| !s.trim().is_empty())
            .unwrap_or(kind.as_str()),
        super::MAX_SUMMARY_BYTES,
    )
    .to_owned();
    let (event_key, mut data, trust) = match observed {
        Some((key, data)) => (key, data, Trust::Observed),
        None => (
            if kind == ItemKind::Task {
                r.task_key.clone()
            } else {
                Uuid::new_v4().to_string()
            },
            question.map_or_else(|| json!({}), |n| json!({"question": n})),
            Trust::AgentReported,
        ),
    };
    if !agent {
        let env_term = super::lead::lead_term_env()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let rec_term = room
            .as_ref()
            .map_or(0, |rec| super::lead::effective_term(&db, &r.room, rec));
        let term = env_term.max(rec_term);
        if term > 0 {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("lead_term".into(), json!(term));
            }
        }
    }
    let outcome = db.publish(
        PublishRequest {
            room: r.room.clone(),
            origin,
            kind,
            summary,
            data,
            to: Some(to.clone()),
            body: Some((BodyKind::File, text.to_owned())),
            enforce_body_cap: false,
            trust,
            event_key,
            caused_by,
            observed_at: store::now_secs(),
            ttl_secs: None,
        },
        Some(keep),
    )?;
    ensure!(
        outcome.item.data["bridge_run"] == r.id,
        "published item linked to another run"
    );
    if kind == ItemKind::Task {
        super::runs::set_roles(
            &db,
            &r.id,
            lead,
            r.provider,
            r.conversation.as_deref().unwrap(),
        )?;
    }
    Ok(outcome.item.id)
}
pub fn alive(r: &Run) -> bool {
    r.pid > 0 && scope::proc_info(r.pid).is_some_and(|p| p.started_at_us == r.start)
}
pub fn argv(pid: u32) -> Result<String> {
    gates::output(Command::new("ps").args(["-ww", "-p", &pid.to_string(), "-o", "command="]))
}
/// A test child's command line once its exec is done. On Linux `spawn` can return before the
/// kernel publishes the new argv, so `ps` reads `[comm]` or the parent's argv for a moment.
#[cfg(test)]
pub(crate) fn argv_after_exec(pid: u32, ready: impl Fn(&str) -> bool) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let seen = argv(pid).unwrap_or_default();
        if ready(&seen) {
            return seen;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pid {pid} argv: {seen:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
fn argv_digest(argv: &str) -> String {
    format!("blake3:{}", blake3::hash(argv.as_bytes()))
}
pub(super) fn same_process(pid: u32, start: i64, expected: &str) -> bool {
    let alive = || pid > 0 && scope::proc_info(pid).is_some_and(|p| p.started_at_us == start);
    alive()
        && !expected.is_empty()
        && argv(pid).is_ok_and(|s| s == expected || argv_digest(&s) == expected)
        && alive()
}
pub fn stop(r: &Run) -> Result<()> {
    ensure!(
        same_process(r.pid, r.start, &r.argv),
        "refusing stop: pid start time or argv changed"
    );
    ensure!(
        unsafe { libc::kill(i32::try_from(r.pid)?, libc::SIGTERM) } == 0,
        "signal failed: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

pub(super) fn stop_by_caller(keep: &Path, id: &str) -> Result<String> {
    let (line, receipt, directory) = update(keep, id, |run| {
        let _room = super::lead::room_lock(keep, &run.room, false)?;
        let ctl = super::lead::require_run_control(keep, run)?;
        ensure!(run.state != "stopped", "run already stopped");
        let caller = super::lead::verified_origin(keep, &run.room);
        stop(run)?;
        let actor = StoppedBy {
            at: store::now_secs(),
            provider: caller.as_ref().map(|origin| origin.provider),
            session: caller.map(|origin| origin.session),
        };
        run.detail = actor.description();
        run.state = "stopped".into();
        let line = format!("run {} {}", run.id, run.detail);
        let receipt = json!({
            "run": run.id,
            "state": run.state,
            "lead_term": ctl.term,
            "stopped_by": actor,
            "message": line
        });
        run.stopped_by = Some(actor);
        Ok((line, receipt, run.directory.clone()))
    })?;
    if let Err(e) = private::append(
        &directory.join("log/supervisor.log"),
        &format!("{receipt}\n"),
        &directory,
    ) {
        eprintln!("bridge: recording stop of {id} in supervisor log: {e}");
    }
    Ok(line)
}
pub fn holder(w: &Path) -> Result<super::HeldFlock> {
    let dir = git(w, &["rev-parse", "--path-format=absolute", "--git-dir"])?;
    let mut file = lock(&Path::new(&dir).join("csr-bridge.lock"))?;
    if fs2::FileExt::try_lock_exclusive(&file).is_err() {
        let mut s = String::new();
        file.read_to_string(&mut s)?;
        anyhow::bail!("worktree locked by {s}")
    }
    Ok(super::HeldFlock::new(file))
}
pub fn mark_holder(file: &mut File, r: &Run) -> Result<()> {
    file.set_len(0)?;
    write!(file, "{}", json!({"run":r.id,"pid":r.pid,"start":r.start}))?;
    file.sync_data()?;
    Ok(())
}

#[cfg(test)]
mod view_cache_tests {
    use super::*;

    fn write_run(keep: &Path, n: usize, room: &str) -> Run {
        let id = Uuid::from_u128(n as u128 + 1).to_string();
        let dir = control(keep, &id).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let run: Run = serde_json::from_value(json!({
            "id": id, "lane": "codex", "worktree": dir, "directory": dir,
            "label": "test run", "room": room,
            "lead": {"provider":"claude","session":"original","worktree":"/tmp"},
            "task_key": "task", "conversation": null, "provider": "codex",
            "model": "test-model", "created": n as f64, "pid": 0, "start": 0,
            "argv": "", "state": "done", "detail": "", "last_item": "",
            "grants": [], "before": [], "after": [], "attempt": 1
        }))
        .unwrap();
        fs::write(dir.join("state.json"), serde_json::to_vec(&run).unwrap()).unwrap();
        run
    }

    fn write_lead(keep: &Path, room: &str, lead: &str, ids: &[&str]) {
        let launches: HashMap<_, _> = ids
            .iter()
            .map(|id| {
                (
                    *id,
                    json!({"provider":"claude","session":"original","worktree":"/tmp"}),
                )
            })
            .collect();
        let state = json!({
            "lead": {"provider":"codex","session":lead,"worktree":"/tmp"},
            "launchers": launches, "since": 1., "ended": false,
            "closing_note": "", "handoff": "", "pending": false
        });
        let leads = keep.join("bridge-leads");
        fs::create_dir_all(&leads).unwrap();
        fs::write(
            leads.join(blake3::hash(room.as_bytes()).to_hex().as_str()),
            state.to_string(),
        )
        .unwrap();
    }

    #[test]
    fn pane_registry_cache_reads_unchanged_runs_once_and_routes_every_frame() {
        let temp = tempfile::tempdir().unwrap();
        let keep = temp.path();
        let fixture: Vec<_> = (0..100).map(|i| write_run(keep, i, "room-a")).collect();
        let other = write_run(keep, 100, "room-b");
        let adopted: Vec<_> = fixture.iter().map(|r| r.id.as_str()).collect();
        write_lead(keep, "room-a", "first", &adopted);
        write_lead(keep, "room-b", "other", &[]);
        let mut cache = ViewCache::default();
        let start = Instant::now();
        for _ in 0..20 {
            let runs = cache.list(keep).unwrap();
            assert_eq!(runs.len(), 101);
            assert_eq!(runs[0].lead.session, "first");
            assert_eq!(runs[100].lead.session, "original", "unadopted run");
        }
        let cached = start.elapsed();
        assert_eq!(
            cache.reads, 101,
            "20 frames read only 101 unique state files"
        );
        let start = Instant::now();
        for _ in 0..20 {
            let runs = list(keep).unwrap();
            assert_eq!(runs[0].lead.session, "first");
        }
        eprintln!(
            "20 registry frames with 101 runs: cached {cached:?}, uncached {:?}",
            start.elapsed()
        );

        // An unchanged state file uses the new lead on the very next frame.
        write_lead(keep, "room-a", "second", &adopted);
        assert_eq!(cache.list(keep).unwrap()[0].lead.session, "second");
        assert_eq!(cache.reads, 101);
        // Only an atomically replaced state is parsed again, and deleted entries are removed.
        let mut updated = fixture[0].clone();
        updated.state = "stopped".into();
        let aside = updated.directory.join("new-state");
        fs::write(&aside, serde_json::to_vec(&updated).unwrap()).unwrap();
        fs::rename(&aside, updated.directory.join("state.json")).unwrap();
        fs::remove_file(other.directory.join("state.json")).unwrap();
        let runs = cache.list(keep).unwrap();
        assert_eq!(runs.len(), 100);
        assert_eq!(runs[0].state, "stopped");
        assert_eq!(runs[0].lead.session, "second");
        assert_eq!(cache.entries.len(), 100);
        assert_eq!(cache.reads, 102);
        // Corrupt data is never silently returned from the cache. Recovery is immediate.
        fs::write(updated.directory.join("state.json"), "bad state").unwrap();
        assert!(cache.list(keep).is_err());
        fs::write(
            updated.directory.join("state.json"),
            serde_json::to_vec(&updated).unwrap(),
        )
        .unwrap();
        assert_eq!(cache.list(keep).unwrap()[0].state, "stopped");
        assert_eq!(read(keep, &updated.id).unwrap().lead.session, "second");
    }

    #[test]
    #[ignore = "isolated Studio measurement"]
    fn measure_twenty_rosters() {
        let temp = tempfile::tempdir().unwrap();
        let keep = temp.path();
        let fixture: Vec<_> = (0..410).map(|i| write_run(keep, i, "room-test")).collect();
        let adopted = fixture
            .iter()
            .take(100)
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>();
        write_lead(keep, "room-test", "live", &adopted);
        let start = Instant::now();
        for _ in 0..20 {
            for _ in 0..2 {
                let mut rows: Vec<_> = state_files(keep)
                    .unwrap()
                    .into_iter()
                    .map(|(id, _, _)| read(keep, &id).unwrap())
                    .collect();
                rows.sort_by(|a, b| a.created.total_cmp(&b.created));
                assert_eq!(rows[0].lead.session, "live");
                assert_eq!(rows.len(), 410);
            }
        }
        let baseline = start.elapsed();
        let mut views: Vec<_> = (0..20).map(|_| ViewCache::default()).collect();
        for stage in ["cold", "warm"] {
            let start = Instant::now();
            for view in &mut views {
                let rows = view.list(keep).unwrap();
                assert_eq!(rows[0].lead.session, "live");
                assert_eq!(rows.len(), 410);
            }
            eprintln!(
                "roster48 twenty panes two old reads {baseline:?} {stage} one shared read {:?}",
                start.elapsed()
            );
        }
    }
}
