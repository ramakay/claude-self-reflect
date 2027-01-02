//! What the dreamer asks of the machine around the engine, as one seam.
//!
//! The TypeScript ran the removed `lease.py`, the removed `pane.py` (`--brief`, `--keep`) and `git`
//! as processes and read the dream log with `$.fs.read`. The engine never spawns itself, so `Here`
//! calls what those modes ran: `lease::step_under_lock`, `brief::brief`, the pane's `--keep`
//! (`pace::real_keep`), and `git cat-file`. A test puts `fake::Fake` in its place and so touches
//! no HOME, no database and no repository.

use crate::{
    companion::{
        app::pace::{real_keep, Keep},
        brief::{self, dream_rules::Beside},
        db::Db,
        lease::{self, LeaseArgs, LeaseOutput, Step},
        paths::{self, Paths},
        retire,
    },
    process::CommandDeadline,
};
use anyhow::Result;
use async_trait::async_trait;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

/// A lease step and a `git cat-file` each get two seconds, as `process.run` did. The brief has no
/// time limit: `Here::brief` waits for `brief_of` to finish.
const STEP_LIMIT: Duration = Duration::from_secs(2);
/// Read-only bridge fleet snapshot cap so a slow gate probe never stalls a look or fork.
const FLEET_LIMIT: Duration = Duration::from_secs(5);
/// Where the lease files live, under the pane's folder (`LEASES` in the TypeScript companion).
const LEASES: &str = "dreamer-lease";

#[async_trait]
// async_trait marks each boxed-future method `#[must_use]`; clippy 1.99 flags that as doubled.
#[allow(clippy::double_must_use)]
pub trait Outside: Send + Sync {
    async fn raw_reply(&self, _record: serde_json::Value) {}
    fn neon(&self) -> Option<crate::companion::neon::Seat> {
        None
    }
    fn automatic_reader(&self) -> bool {
        false
    }
    /// One lease step for `session`: whether this copy holds the lease afterwards (`lease`).
    async fn lease(&self, session: &str, step: Step, busy: bool, now: f64) -> bool;

    /// What the removed `pane.py --brief` printed for the session, or none when it failed (`run`).
    async fn brief(&self, cwd: &str, session: &str, now: f64) -> Option<String>;

    /// The topics this project's answers taught the dreamer, for one look. A stand-in has none.
    async fn learned(&self, _cwd: &str, _session: &str, _now: f64) -> Beside {
        Beside::default()
    }

    /// Whether the live bridge is currently opted in (checked before any cache).
    /// Defaults to the real `bridge::scope::is_enabled` check so any custom
    /// `Outside` overriding only `fleet_snapshot` keeps working.
    fn bridge_enabled(&self) -> bool {
        let paths = Paths::from_env();
        !paths.home.as_os_str().is_empty() && crate::bridge::scope::is_enabled(&paths.keep)
    }

    /// Read-only plain-text snapshot of the live bridge fleet for this repo, or `None` when
    /// the bridge is off, unconfigured, or unavailable.
    async fn fleet_snapshot(&self, _cwd: &str, _session: &str, _now: f64) -> Option<String> {
        None
    }

    /// Where `--keep` records go.
    fn keep(&self) -> Keep;

    /// Select a local suggestion after the model has already answered.
    async fn goal_check(
        &self,
        _cwd: &str,
        _session: &str,
        _now: f64,
    ) -> Option<crate::bridge::goals::lifecycle::GoalCheck> {
        None
    }

    /// The companion's folders: where the dream log and the verdict queue live.
    fn paths(&self) -> Paths {
        Paths::from_env()
    }

    /// Whether a prompt is only a dream that CSR sent to the agent by itself.
    fn errand(&self, prompt: &str) -> bool {
        crate::bridge::duck_verdict::is_errand(&self.paths().keep, prompt)
    }

    /// `CSR_NO_DREAM_VERDICT=1`: no agent's verdict on a sent dream is judged.
    fn verdicts_off(&self) -> bool {
        crate::companion::dream_verdict_queue::disabled()
    }

    /// The dream log's text: none with no HOME, empty where it cannot be read.
    async fn dream_log(&self) -> Option<String>;

    /// The cited commits this repository does not have (`missingCommits`).
    async fn missing_commits(&self, cwd: &str, commits: &[String]) -> HashSet<String>;

    /// `CSR_NO_YSK_BRIEF=1`: You should know's prompt is left alone.
    fn no_ysk_brief(&self) -> bool;

    /// (key, words) of the session's quiet threads a look may ask about.
    async fn quiet_threads(&self, session: &str) -> Vec<(String, String)>;

    /// Write down the threads a look showed finished, once their quotes check out; say how many
    /// were and which answers were not.
    async fn retire_threads(
        &self,
        session: &str,
        answers: &serde_json::Value,
        now: f64,
    ) -> retire::Retired;
}

/// A copy of the plugin that lives in the plugin cache ranks under a dev copy (`rankOf`).
pub fn rank_of(root: &str) -> i64 {
    if root.contains("/.claude/plugins/") {
        0
    } else {
        1
    }
}

/// The arguments of `companion lease STEP` for this copy (`lease` in the TypeScript companion).
pub fn lease_args(
    paths: &Paths,
    root: &str,
    session: &str,
    step: Step,
    busy: bool,
    now: f64,
) -> LeaseArgs {
    LeaseArgs {
        step,
        folder: paths.keep.join(LEASES),
        session: session.to_string(),
        root: root.to_string(),
        rank: rank_of(root),
        now,
        busy,
    }
}

/// Whether the lease step says this copy holds the lease (`leaseHeld`). Only a step that ran and
/// said so grants it: one that crashed, could not get its lock in time or was refused its
/// arguments does not. (The TypeScript left one case open, a `python3` that could not start; the
/// engine is always there, so that case is gone. The one left open is no HOME: `no_home`.)
pub fn lease_held(answer: &Result<LeaseOutput>) -> bool {
    matches!(answer, Ok(out) if out.held)
}

/// With no HOME there is no lease to renew, so an active look cannot keep ownership; any other
/// step is granted (nothing can be leased on this machine, and the look goes on).
pub fn no_home(step: Step) -> bool {
    !matches!(step, Step::Renew)
}

/// The engine's own copy: what the real hooks run.
pub struct Here;

/// Where this copy runs from, which is all that tells it from another copy on the same session.
fn root() -> String {
    (std::env::current_exe().ok())
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "csr-engine".to_string())
}

#[async_trait]
impl Outside for Here {
    async fn goal_check(
        &self,
        cwd: &str,
        session: &str,
        now: f64,
    ) -> Option<crate::bridge::goals::lifecycle::GoalCheck> {
        let paths = self.paths();
        let (cwd, session) = (cwd.to_string(), session.to_string());
        tokio::task::spawn_blocking(move || {
            crate::bridge::goal_consumers::dream_check(
                &paths.keep,
                Path::new(&cwd),
                &session,
                now / 1000.,
            )
        })
        .await
        .ok()
        .flatten()
    }
    async fn raw_reply(&self, record: serde_json::Value) {
        let paths = Paths::from_env();
        if !paths.home.as_os_str().is_empty() {
            let result =
                tokio::task::spawn_blocking(move || keep_reply(&paths.keep, &record)).await;
            if !matches!(result, Ok(Ok(()))) {
                tracing::warn!("could not keep reader reply");
            }
        }
    }
    fn neon(&self) -> Option<crate::companion::neon::Seat> {
        // This relay is the Claude Code plugin. Codex and agy use their own adapters.
        crate::companion::neon::Seat::selected(Paths::from_env())
    }
    fn automatic_reader(&self) -> bool {
        true
    }
    async fn lease(&self, session: &str, step: Step, busy: bool, now: f64) -> bool {
        let paths = Paths::from_env();
        if paths.home.as_os_str().is_empty() {
            return no_home(step);
        }
        let args = lease_args(&paths, &root(), session, step, busy, now);
        let step = tokio::task::spawn_blocking(move || lease::step_under_lock(&args));
        match tokio::time::timeout(STEP_LIMIT, step).await {
            Ok(Ok(answer)) => lease_held(&answer),
            _ => false,
        }
    }

    /// The brief as a whole has no time limit: a blocking thread runs it and this awaits the end.
    async fn brief(&self, cwd: &str, session: &str, now: f64) -> Option<String> {
        let (cwd, session) = (cwd.to_string(), session.to_string());
        let work = tokio::task::spawn_blocking(move || brief_of(&cwd, &session, now));
        work.await.ok().flatten()
    }

    async fn learned(&self, cwd: &str, session: &str, now: f64) -> Beside {
        let (cwd, session) = (cwd.to_string(), session.to_string());
        let work = tokio::task::spawn_blocking(move || {
            let paths = Paths::from_env();
            let repo = Beside::repo_of(&paths, &session, &cwd);
            Beside::open(&paths, &repo, now / 1000.)
        });
        work.await.unwrap_or_default()
    }

    async fn fleet_snapshot(&self, cwd: &str, session: &str, now: f64) -> Option<String> {
        let paths = Paths::from_env();
        if paths.home.as_os_str().is_empty() {
            return None;
        }
        let (cwd, session) = (cwd.to_string(), session.to_string());
        let work = tokio::task::spawn_blocking(move || {
            crate::bridge::fleet::snapshot_for_session(
                &paths.keep,
                Path::new(&cwd),
                &session,
                crate::bridge::item::Provider::Claude,
                now / 1000.,
            )
        });
        match tokio::time::timeout(FLEET_LIMIT, work).await {
            Ok(Ok(snap)) => snap,
            _ => None,
        }
    }

    fn keep(&self) -> Keep {
        real_keep()
    }

    async fn dream_log(&self) -> Option<String> {
        let paths = Paths::from_env();
        if paths.home.as_os_str().is_empty() {
            return None;
        }
        let path = paths.keep.join("dreams.jsonl");
        let read = tokio::task::spawn_blocking(move || std::fs::read_to_string(path));
        Some(read.await.ok().and_then(Result::ok).unwrap_or_default())
    }

    async fn missing_commits(&self, cwd: &str, commits: &[String]) -> HashSet<String> {
        let (cwd, commits) = (cwd.to_string(), commits.to_vec());
        let work = tokio::task::spawn_blocking(move || missing_in(&cwd, &commits));
        work.await.unwrap_or_default()
    }

    fn no_ysk_brief(&self) -> bool {
        std::env::var("CSR_NO_YSK_BRIEF").is_ok_and(|value| value == "1")
    }

    async fn quiet_threads(&self, session: &str) -> Vec<(String, String)> {
        let paths = Paths::from_env();
        if paths.home.as_os_str().is_empty() {
            return vec![];
        }
        let session = session.to_string();
        let work = tokio::task::spawn_blocking(move || retire::candidates(&paths, &session));
        work.await.unwrap_or_default()
    }

    async fn retire_threads(
        &self,
        session: &str,
        answers: &serde_json::Value,
        now: f64,
    ) -> retire::Retired {
        let paths = Paths::from_env();
        if paths.home.as_os_str().is_empty() {
            return retire::Retired::default();
        }
        let (session, answers) = (session.to_string(), answers.clone());
        let work =
            tokio::task::spawn_blocking(move || retire::retire(&paths, &session, &answers, now));
        work.await.unwrap_or_default()
    }
}

/// Private diagnostic output. This file is outside all transcript discovery roots.
fn keep_reply(keep: &Path, record: &serde_json::Value) -> std::io::Result<()> {
    use crate::companion::private;
    use fs2::FileExt;
    let lock = private::open_private(&keep.join("reader-replies.lock"), true, keep)?;
    lock.lock_exclusive()?;
    let path = keep.join("reader-replies.jsonl");
    let previous = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut last: Vec<_> = previous.lines().rev().take(49).collect();
    last.reverse();
    let row = record.to_string();
    last.push(&row);
    private::write_atomic(&path, &(last.join("\n") + "\n"), keep)
}

#[cfg(test)]
#[test]
fn reader_reply_rotation_is_private_and_preserves_raw_text() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for i in 0..52 {
        keep_reply(
            dir.path(),
            &serde_json::json!({"i":i,"text":"dream: none\nthreads_done: []"}),
        )
        .unwrap();
    }
    let file = dir.path().join("reader-replies.jsonl");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let rows: Vec<serde_json::Value> = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 50);
    assert_eq!(rows[0]["i"], 2);
    assert_eq!(rows[49]["text"], "dream: none\nthreads_done: []");
}

/// The removed `pane.py --brief --sid SID` run for `cwd`: its text and a newline, or nothing when
/// it failed, and an empty text where there is no repository to read.
fn brief_of(cwd: &str, session: &str, now: f64) -> Option<String> {
    let paths = Paths::from_env();
    if session.is_empty() {
        return Some(String::new());
    }
    let repo = Path::new(cwd);
    let db = Db::open(&paths).ok();
    let root: Option<PathBuf> = paths::git(repo, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .or_else(|| db.as_ref().and_then(|db| db.pane_root(repo)));
    let Some(root) = root else {
        return Some(String::new());
    };
    let db = db?;
    Some(format!(
        "{}\n",
        brief::brief(&db, &paths, &root, session, now / 1000.)
    ))
}

/// The first five of `commits` that `git cat-file -e OID^{commit}` says are not there; a git that
/// cannot answer marks nothing.
pub(crate) fn missing_in(cwd: &str, commits: &[String]) -> HashSet<String> {
    let mut missing = HashSet::new();
    for oid in commits.iter().take(5) {
        let ran = std::process::Command::new("git")
            .args(["-C", cwd, "cat-file", "-e", &format!("{oid}^{{commit}}")])
            .output_with_deadline(STEP_LIMIT);
        if ran.is_ok_and(|out| !out.status.success() && out.status.code().is_some()) {
            missing.insert(oid.clone());
        }
    }
    missing
}

/// A stand-in for the machine, for tests: a lease on files of its own, a brief a test sets, a
/// dream log kept as text, and the commits the repository has.
#[cfg(test)]
pub mod fake {
    use super::*;
    use crate::companion::relay::host::{fake::FakeHost, Call, Detached, Host};
    use serde_json::Value;
    use std::{
        collections::HashMap,
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc, Mutex,
        },
    };

    /// Where this copy of the plugin claims to run from: a dev copy, rank 1.
    pub const ROOT: &str = "/home/u/dev-mods/csr-companion";
    pub const HOME: &str = "/home/u";
    /// The one prompt that brings a dream CSR sent by itself.
    pub const ERRAND: &str = "CSR bridge item b1_0123456789abcdef is pending. Pull it by ID.";

    /// One lease step as the dreamer made it.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Asked {
        pub step: String,
        pub folder: PathBuf,
        pub session: String,
        pub root: String,
        pub rank: i64,
        pub busy: bool,
    }

    pub struct Fake {
        pub reader: Mutex<Option<crate::companion::neon::Seat>>,
        pub auto_reader: AtomicBool,
        keep: Keep,
        pub root: Mutex<String>,
        /// The lease files, by session: what the removed `lease.py` read and wrote.
        pub files: Mutex<HashMap<String, Value>>,
        pub asked: Mutex<Vec<Asked>>,
        /// The dream log's text; none: there is no HOME.
        pub log: Mutex<Option<String>>,
        pub brief: Mutex<String>,
        pub briefs: AtomicUsize,
        pub bridge_on: AtomicBool,
        pub fleet: Mutex<Option<String>>,
        /// The commits `git cat-file` finds; every other one is missing.
        pub commits: Mutex<HashSet<String>>,
        pub no_ysk_brief: AtomicBool,
        /// Whether a lease step fails to run at all (a crash, a lock not got in time).
        pub lease_fails: AtomicBool,
        /// The quiet threads a look is told of, and the answers it wrote down.
        pub threads: Mutex<Vec<(String, String)>>,
        pub retired: Mutex<Vec<Value>>,
        /// What the fake says the answers came to.
        pub came_to: Mutex<retire::Retired>,
        /// The folders the verdict queue and the dream log live in; none: a HOME no test makes.
        pub folders: Mutex<Option<Paths>>,
        /// `CSR_NO_DREAM_VERDICT=1`.
        pub no_verdicts: AtomicBool,
    }

    impl Fake {
        pub fn new(keep: Keep, brief: &str) -> Self {
            Self {
                reader: Mutex::default(),
                auto_reader: AtomicBool::new(false),
                keep,
                root: Mutex::new(ROOT.to_string()),
                files: Mutex::default(),
                asked: Mutex::default(),
                log: Mutex::new(Some(String::new())),
                brief: Mutex::new(brief.to_string()),
                briefs: AtomicUsize::new(0),
                bridge_on: AtomicBool::new(false),
                fleet: Mutex::default(),
                commits: Mutex::default(),
                no_ysk_brief: AtomicBool::new(false),
                lease_fails: AtomicBool::new(false),
                threads: Mutex::default(),
                retired: Mutex::default(),
                came_to: Mutex::default(),
                folders: Mutex::default(),
                no_verdicts: AtomicBool::new(false),
            }
        }

        pub fn set_brief(&self, text: &str) {
            *self.brief.lock().unwrap() = text.to_string();
        }

        pub fn set_fleet(&self, text: Option<&str>) {
            self.bridge_on.store(text.is_some(), Ordering::SeqCst);
            *self.fleet.lock().unwrap() = text.map(str::to_string);
        }

        pub fn set_bridge_on(&self, on: bool) {
            self.bridge_on.store(on, Ordering::SeqCst);
        }

        pub fn set_log(&self, text: &str) {
            *self.log.lock().unwrap() = Some(text.to_string());
        }

        pub fn lease_file(&self, session: &str) -> Value {
            (self.files.lock().unwrap().get(session))
                .cloned()
                .unwrap_or(Value::Null)
        }

        pub fn put_lease(&self, session: &str, file: Value) {
            self.files.lock().unwrap().insert(session.to_string(), file);
        }

        pub fn steps(&self, step: &str) -> Vec<Asked> {
            let asked = self.asked.lock().unwrap();
            (asked.iter())
                .filter(|ask| ask.step == step)
                .cloned()
                .collect()
        }
    }

    #[async_trait]
    impl Outside for Fake {
        fn neon(&self) -> Option<crate::companion::neon::Seat> {
            self.reader.lock().unwrap().clone()
        }
        fn automatic_reader(&self) -> bool {
            self.auto_reader.load(Ordering::SeqCst)
        }
        async fn lease(&self, session: &str, step: Step, busy: bool, now: f64) -> bool {
            let paths = Paths::new(HOME.into());
            let root = self.root.lock().unwrap().clone();
            let args = lease_args(&paths, &root, session, step, busy, now);
            self.asked.lock().unwrap().push(Asked {
                step: format!("{step:?}").to_lowercase(),
                folder: args.folder.clone(),
                session: session.to_string(),
                root: root.clone(),
                rank: args.rank,
                busy,
            });
            if self.lease_fails.load(Ordering::SeqCst) {
                return lease_held(&Err(anyhow::anyhow!("the lease step did not run")));
            }
            // What the removed `lease.py` did on its file, with the decision the engine's own code
            // makes.
            let mut files = self.files.lock().unwrap();
            let held = files.get(session).cloned().unwrap_or(Value::Null);
            let (mine, write) = lease::decide(&args, &held);
            let lease = write.clone().unwrap_or(held);
            if let Some(write) = write {
                files.insert(session.to_string(), write);
            }
            lease_held(&Ok(LeaseOutput { held: mine, lease }))
        }

        async fn brief(&self, _cwd: &str, _session: &str, _now: f64) -> Option<String> {
            self.briefs.fetch_add(1, Ordering::SeqCst);
            Some(self.brief.lock().unwrap().clone())
        }

        fn bridge_enabled(&self) -> bool {
            self.bridge_on.load(Ordering::SeqCst)
        }

        async fn fleet_snapshot(&self, _cwd: &str, _session: &str, _now: f64) -> Option<String> {
            self.fleet.lock().unwrap().clone()
        }

        fn keep(&self) -> Keep {
            self.keep.clone()
        }

        fn paths(&self) -> Paths {
            let set = self.folders.lock().unwrap().clone();
            set.unwrap_or_else(|| Paths::new(HOME.into()))
        }

        fn verdicts_off(&self) -> bool {
            self.no_verdicts.load(Ordering::SeqCst)
        }

        async fn dream_log(&self) -> Option<String> {
            self.log.lock().unwrap().clone()
        }

        fn errand(&self, prompt: &str) -> bool {
            crate::bridge::herdr_wake::wake_id(prompt) == crate::bridge::herdr_wake::wake_id(ERRAND)
        }

        async fn missing_commits(&self, _cwd: &str, commits: &[String]) -> HashSet<String> {
            let present = self.commits.lock().unwrap();
            (commits.iter().take(5))
                .filter(|oid| !present.contains(*oid))
                .cloned()
                .collect()
        }

        fn no_ysk_brief(&self) -> bool {
            self.no_ysk_brief.load(Ordering::SeqCst)
        }

        async fn quiet_threads(&self, _session: &str) -> Vec<(String, String)> {
            self.threads.lock().unwrap().clone()
        }

        async fn retire_threads(
            &self,
            _session: &str,
            answers: &Value,
            _now: f64,
        ) -> retire::Retired {
            self.retired.lock().unwrap().push(answers.clone());
            self.came_to.lock().unwrap().clone()
        }
    }

    /// A host whose forks are made and then wait, answer unseen, until a test lets them go (the
    /// TypeScript tests' `forkGate`). Every other call goes straight through.
    #[derive(Clone)]
    pub struct Gated {
        inner: FakeHost,
        open: Arc<tokio::sync::watch::Sender<bool>>,
        arrived: Arc<AtomicUsize>,
    }

    impl Gated {
        pub fn new(inner: FakeHost) -> Self {
            let (open, _) = tokio::sync::watch::channel(false);
            Self {
                inner,
                open: Arc::new(open),
                arrived: Arc::new(AtomicUsize::new(0)),
            }
        }

        /// A gate that lets forks through until `hold`.
        pub fn passing(inner: FakeHost) -> Self {
            let gate = Self::new(inner);
            gate.open();
            gate
        }

        /// Let the forks go, those waiting and those to come.
        pub fn open(&self) {
            self.open.send_replace(true);
        }

        /// Hold the forks to come until `open`.
        pub fn hold(&self) {
            self.open.send_replace(false);
        }

        /// How many forks reached the gate.
        pub fn arrived(&self) -> usize {
            self.arrived.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl Host for Gated {
        async fn batch(&self, calls: Vec<Call>) -> Result<Vec<Result<Value, String>>> {
            let forks = calls.iter().any(|call| call.m == "model.fork");
            // The fork is made (and seen) first, as the TypeScript host's was; its answer waits.
            let answer = self.inner.batch(calls).await;
            if forks {
                self.arrived.fetch_add(1, Ordering::SeqCst);
                let mut watch = self.open.subscribe();
                let _ = watch.wait_for(|open| *open).await;
            }
            answer
        }

        fn detach(&self, work: Detached) {
            tokio::spawn(work(Arc::new(self.clone())));
        }
    }
}
