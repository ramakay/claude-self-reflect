//! Claude's async Stop hook and agy's bounded, opt-in background wait.
use super::{
    claude, herdr_wake,
    item::{self, BridgeItem, Provider},
    pane_start, scope, standing,
    store::{self, BridgeStore, Mode, PublishOutcome, PublishRequest},
    wake_setting, HeldFlock,
};
use crate::{companion::private, hooks::HookInput};
use fs2::FileExt;
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_secs(1);
const CONFIRM: Duration = Duration::from_secs(2);
const WRAPPER_START: &str = "<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command \"Stop\": ";
const WRAPPER_END: &str = "\n\n</system-reminder>";

pub(crate) fn unwrap_prompt(prompt: &str) -> &str {
    prompt
        .strip_prefix(WRAPPER_START)
        .and_then(|rest| rest.strip_suffix(WRAPPER_END))
        .filter(|pointer| herdr_wake::wake_id(pointer).is_some())
        .unwrap_or(prompt)
}

pub(crate) fn is_rewake(prompt: Option<&str>) -> bool {
    prompt.is_some_and(|text| unwrap_prompt(text) != text)
}

fn enabled(keep: &Path) -> bool {
    scope::is_provider_enabled(keep, Provider::Claude) && wake_setting::enabled(keep)
}

// Persist eligibility with the item, so a Stop racing publish honors --no-wake
// and never turns a hook-produced item into an automatic request.
pub(super) fn migrate(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bridge_wait_candidates (
             item_id TEXT PRIMARY KEY REFERENCES bridge_items(id) ON DELETE CASCADE
         );",
    )?;
    Ok(())
}

impl BridgeStore {
    pub(super) fn publish_for_wait(
        &self,
        req: PublishRequest,
        keep: &Path,
        requested: bool,
    ) -> anyhow::Result<PublishOutcome> {
        let now = req.observed_at;
        self.publish_with_turn(
            req,
            Some(keep),
            None,
            false,
            now,
            requested && scope::is_enabled(keep) && wake_setting::enabled(keep),
        )
    }
}

fn outcome(item: BridgeItem) -> PublishOutcome {
    PublishOutcome {
        item,
        created: true,
        recipients: 1,
        redacted_secrets: 0,
    }
}

pub(super) fn record_candidate(
    conn: &Connection,
    item: &BridgeItem,
    requested: bool,
) -> anyhow::Result<()> {
    if requested && super::native_wake::automatic_candidate(&outcome(item.clone())) {
        conn.execute(
            "INSERT INTO bridge_wait_candidates (item_id) VALUES (?1)",
            [&item.id],
        )?;
    }
    Ok(())
}

pub(super) fn gap_candidate(
    conn: &Connection,
    session: &str,
    now: f64,
    codex_stop: bool,
) -> anyhow::Result<Option<PublishOutcome>> {
    let id: Option<String> = conn
        .query_row(
            "SELECT i.id FROM bridge_items i
             JOIN bridge_wait_candidates c ON c.item_id = i.id
             JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = ?1
             JOIN bridge_sessions s ON s.session = b.recipient AND s.room = i.room
             WHERE i.to_session = ?1 AND b.state = 'pending'
               AND i.origin_session != ?1 AND i.kind IN ('ask', 'task')
               AND s.left_at IS NULL AND (s.muted_until IS NULL OR s.muted_until <= ?2)
               AND (NOT ?3 OR s.provider = 'codex')
               AND i.observed_at <= ?2 AND i.expires_at > ?2
               AND NOT EXISTS (SELECT 1 FROM bridge_herdr_wakes w WHERE w.item_id = i.id)
             ORDER BY CASE WHEN ?3 AND json_type(i.data, '$.urgent') = 'true' THEN 0 ELSE 1 END,
                      i.seq LIMIT 1",
            params![session, now, codex_stop],
            |row| row.get(0),
        )
        .optional()?;
    match id {
        Some(id) => Ok(store::load_item_by_id(conn, &id)?.map(outcome)),
        None => Ok(None),
    }
}

fn claimed_pending(
    db: &BridgeStore,
    provider: Provider,
    session: &str,
    id: &str,
    now: f64,
) -> anyhow::Result<Option<PublishOutcome>> {
    db.with_conn(|conn| {
        let pending: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bridge_herdr_wakes w
             JOIN bridge_inbox b ON b.item_id = w.item_id AND b.recipient = w.recipient
             JOIN bridge_items i ON i.id = w.item_id
             JOIN bridge_sessions s ON s.session = w.recipient AND s.room = w.room
             WHERE w.item_id = ?1 AND w.recipient = ?2 AND w.provider = ?4 AND s.provider = ?4
               AND b.state = 'pending' AND i.expires_at > ?3 AND s.left_at IS NULL
               AND (s.muted_until IS NULL OR s.muted_until <= ?3))",
            params![id, session, now, provider.as_str()],
            |row| row.get(0),
        )?;
        if pending {
            Ok(store::load_item_by_id(conn, id)?.map(outcome))
        } else {
            Ok(None)
        }
    })
}

struct Files {
    dir: PathBuf,
    keep: PathBuf,
}

impl Files {
    fn new(keep: &Path, session: &str) -> Self {
        let hash = blake3::hash(session.as_bytes()).to_hex();
        Self {
            dir: keep.join("bridge-wait").join(&hash[..16]),
            keep: keep.to_owned(),
        }
    }

    fn generation(&self) -> PathBuf {
        self.dir.join("generation")
    }
    fn wake(&self) -> PathBuf {
        self.dir.join("wake")
    }
    fn taken(&self, id: &str) -> PathBuf {
        self.dir.join(format!("taken-{id}"))
    }

    fn lock(&self) -> io::Result<HeldFlock> {
        let file = private::open_private(&self.dir.join("lock"), true, &self.keep)?;
        let deadline = Instant::now() + Duration::from_millis(750);
        loop {
            match FileExt::try_lock_exclusive(&file) {
                Ok(()) => return Ok(HeldFlock::new(file)),
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn live(&self) -> bool {
        let Ok(mut file) = File::open(self.generation()) else {
            return false;
        };
        let mut text = String::new();
        if file.read_to_string(&mut text).is_err() || !text.ends_with(" wait") {
            return false;
        }
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                let _ = FileExt::unlock(&file);
                false
            }
            Err(error) => error.kind() == io::ErrorKind::WouldBlock,
        }
    }

    fn replace(&self, started: f64, state: &str) -> io::Result<()> {
        private::write_atomic(
            &self.generation(),
            &format!("{started} {state}"),
            &self.keep,
        )
    }

    fn wake_fresh(&self) -> bool {
        fs::metadata(self.wake())
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < CONFIRM))
    }

    fn newer_than(&self, stopped: f64) -> bool {
        fs::read_to_string(self.generation())
            .ok()
            .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
            .is_some_and(|at| at > stopped)
    }
}

// Called before prompt delivery, including prompts that skip recall entirely.
pub(super) fn end(keep: &Path, session: &str) {
    let files = Files::new(keep, session);
    if !files.dir.is_dir() && (!enabled(keep) || !store::has_enrolled_marker(keep, session)) {
        return;
    }
    if let Ok(_lock) = files.lock() {
        let _ = files.replace(store::now_secs(), "ended");
        let _ = fs::remove_file(files.wake());
    }
}

/// Cancel the session's waiter in the SessionEnd parent, even during maintenance.
pub fn end_session(db_path: &Path, payload: &[u8]) {
    let Ok(input) = serde_json::from_slice::<HookInput>(payload) else {
        return;
    };
    if let Some(session) = claude::session_id(&input) {
        end(&claude::keep_for_db(db_path), session);
    }
}

pub(super) fn submit(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    session: &str,
    now: f64,
    automatic: bool,
) -> Option<&'static str> {
    submit_to(
        keep,
        db,
        sent,
        session,
        now,
        automatic,
        Provider::Claude,
        Files::new(keep, session),
    )
}

#[allow(clippy::too_many_arguments)]
fn submit_to(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    session: &str,
    now: f64,
    automatic: bool,
    provider: Provider,
    files: Files,
) -> Option<&'static str> {
    if !scope::is_provider_enabled(keep, provider) || !wake_setting::enabled(keep) || !files.live()
    {
        return None;
    }
    {
        let Ok(_lock) = files.lock() else {
            return Some("submission_unconfirmed");
        };
        if !files.live() {
            return None;
        }
        if files.wake().exists() {
            if files.wake_fresh() {
                return Some("target_not_idle");
            }
            if fs::remove_file(files.wake()).is_err() {
                return Some("submission_unconfirmed");
            }
        }
        let claim = if automatic {
            herdr_wake::Claim::Automatic
        } else {
            herdr_wake::Claim::ManualQueue
        };
        if let Err(reason) = herdr_wake::register(keep, db, sent, session, provider, now, claim) {
            return Some(reason);
        }
        // The wire format is the item ID alone. A waiter may still run the previous binary.
        if private::write_atomic(&files.wake(), &sent.item.id, keep).is_err() {
            return Some("submission_unconfirmed");
        }
    }
    let taken = files.taken(&sent.item.id);
    let deadline = Instant::now() + CONFIRM;
    while Instant::now() < deadline {
        if fs::remove_file(&taken).is_ok() {
            return Some("submitted");
        }
        std::thread::sleep(
            Duration::from_millis(20).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    if fs::remove_file(&taken).is_ok() {
        return Some("submitted");
    }
    // Race the last poll under the same lock as the waiter. Cancellation is not an acknowledgement.
    if let Ok(_lock) = files.lock() {
        let _ = fs::remove_file(&taken);
        if fs::read_to_string(files.wake()).is_ok_and(|id| id == sent.item.id) {
            let _ = fs::remove_file(files.wake());
        }
    }
    Some("submission_unconfirmed")
}

struct Waiter {
    files: Files,
    generation: File,
    stopped: f64,
}

impl Waiter {
    fn start(files: Files, stopped: f64) -> io::Result<Option<Self>> {
        if files.newer_than(stopped) {
            return Ok(None);
        }
        let _ = fs::remove_file(files.wake());
        files.replace(stopped, "wait")?;
        let generation = File::open(files.generation())?;
        // A probe may briefly hold the new inode. The lock vanishes if this process dies.
        FileExt::lock_exclusive(&generation)?;
        Ok(Some(Self {
            files,
            generation,
            stopped,
        }))
    }

    fn current(&self) -> bool {
        self.generation
            .metadata()
            .ok()
            .zip(fs::metadata(self.files.generation()).ok())
            .is_some_and(|(own, path)| own.dev() == path.dev() && own.ino() == path.ino())
    }

    fn heartbeat(&self) -> bool {
        self.current()
    }

    fn take(&self, session: &str, now: f64) -> Option<String> {
        self.take_as(session, now, Provider::Claude)
    }

    fn take_as(&self, session: &str, now: f64, provider: Provider) -> Option<String> {
        if !self.current()
            || !scope::is_provider_enabled(&self.files.keep, provider)
            || !wake_setting::enabled(&self.files.keep)
        {
            return None;
        }
        let id = fs::read_to_string(self.files.wake()).ok()?;
        if !item::is_valid_item_id(&id) {
            return None;
        }
        if !self.files.wake_fresh() {
            return None;
        }
        let db = BridgeStore::open_for_hook(&store::default_path(&self.files.keep)).ok()?;
        let sent = claimed_pending(&db, provider, session, &id, now).ok()??;
        drop(db);
        let pointer = herdr_wake::pointer(&sent);
        let _lock = self.files.lock().ok()?;
        if !self.current()
            || !scope::is_provider_enabled(&self.files.keep, provider)
            || !wake_setting::enabled(&self.files.keep)
            || !self.files.wake_fresh()
            || fs::read_to_string(self.files.wake()).ok()? != id
        {
            return None;
        }
        // Rename is the acknowledgement. The sender cannot mistake a prompt cancel for a take.
        self.files.replace(self.stopped, "ended").ok()?;
        fs::rename(self.files.wake(), self.files.taken(&id)).ok()?;
        Some(pointer)
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if !self.current() {
            return;
        }
        if let Ok(_lock) = self.files.lock() {
            if self.current() {
                let _ = self.files.replace(self.stopped, "ended");
            }
        }
    }
}

fn interactive(entry: Option<&str>, managed: bool, mode: Option<Mode>, tty: Option<bool>) -> bool {
    entry == Some("cli") && !managed && mode == Some(Mode::Interactive) && tty == Some(true)
}

fn start(
    keep: &Path,
    input: &HookInput,
    stopped: f64,
    agent: (u32, i64),
) -> Option<(Waiter, Option<String>)> {
    let session = claude::session_id(input)?;
    if !enabled(keep) || !store::default_path(keep).is_file() {
        return None;
    }
    let db = BridgeStore::open_for_hook(&store::default_path(keep)).ok()?;
    let row = db.session_by_id(session).ok()??;
    if row.provider != Provider::Claude
        || row.left_at.is_some()
        || row.agent_pid != Some(agent.0)
        || row.agent_started_at != Some(agent.1)
    {
        return None;
    }
    let files = Files::new(keep, session);
    let lock = files.lock().ok()?;
    let waiter = Waiter::start(files, stopped).ok()??;
    let now = store::now_secs();
    let pointer = db
        .with_conn(|conn| gap_candidate(conn, session, now, false))
        .ok()
        .flatten()
        .and_then(|sent| {
            herdr_wake::register(
                keep,
                &db,
                &sent,
                session,
                Provider::Claude,
                now,
                herdr_wake::Claim::Automatic,
            )
            .ok()
        });
    if pointer.is_some() {
        let _ = waiter.files.replace(stopped, "ended");
    }
    drop(lock);
    Some((waiter, pointer))
}

fn wait_for_pointer(waiter: &Waiter, session: &str, agent: (u32, i64)) -> Option<String> {
    while scope::is_agent_process_alive(agent.0, Some(agent.1))
        && waiter.heartbeat()
        && enabled(&waiter.files.keep)
    {
        if waiter.files.wake().is_file() {
            if let Some(pointer) = waiter.take(session, store::now_secs()) {
                return Some(pointer);
            }
        }
        std::thread::sleep(POLL);
    }
    None
}

/// Runs before the main runtime, model, maintenance lock and corpus open.
pub fn run(db_path: &Path, started: Instant) -> i32 {
    let entry = std::env::var("CLAUDE_CODE_ENTRYPOINT").ok();
    let managed = std::env::var_os("CSR_BRIDGE_RUN").is_some()
        || std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() == Ok("1");
    if entry.as_deref() != Some("cli") || managed {
        return 0;
    }
    let Some(agent) = scope::agent_process_for_join(Provider::Claude) else {
        return 0;
    };
    if !interactive(
        entry.as_deref(),
        managed,
        standing::verified_process_mode(Provider::Claude, agent.0),
        pane_start::owns_tty(agent.0),
    ) {
        return 0;
    }
    let keep = claude::keep_for_db(db_path);
    if !enabled(&keep) {
        return 0;
    }
    let stopped = store::now_secs() - started.elapsed().as_secs_f64();
    let input = crate::hooks::read_stdin_json();
    let Some(session) = claude::session_id(&input) else {
        return 0;
    };
    let Some((waiter, pointer)) = start(&keep, &input, stopped, agent) else {
        return 0;
    };
    let pointer = pointer.or_else(|| wait_for_pointer(&waiter, session, agent));
    drop(waiter);
    if let Some(pointer) = pointer {
        if write!(io::stderr().lock(), "{pointer}").is_ok() {
            return 2;
        }
    }
    0
}

#[path = "agy_wait.rs"]
pub(super) mod agy;
#[cfg(test)]
#[path = "wake_wait_tests.rs"]
mod tests;
