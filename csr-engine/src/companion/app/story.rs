//! The Shift Map's own refresh after a turn: port of `refreshStory` and
//! of its call at the end of a turn. The removed `story.ts`, which decides when, is already
//! ported as `companion::story::decide`.
//!
//! Only with `CSR_STORY_REWRITES=1` (one Haiku call each time) and not under the map's kill switch
//! `CSR_NO_STORY_MAP=1`. What the removed `pane.py --story-news` read is the pane's `story_news`
//! here, run in this process on a blocking thread: it is SQLite and file reads, no embedder. One
//! refresh at a time, never awaited by the turn: the decision is made at the turn's end, the work
//! is a task of its own.
//!
//! The telling itself, which the TypeScript started as `csr-engine generate-story --rewrite`, is
//! run the same way here: this binary, spawned again. This is the one deliberate exception to
//! "the engine never spawns itself", which is meant for cheap calls. `generate_story_cli` needs a
//! full `Engine` (the embedder and the search index), and `companion serve` lives as long as the
//! Claude Code process it serves: built in this process, that memory would stay for the session.
//! A child frees it when the telling is done, and `RUN_LIMIT` kills one that hangs.
//!
//! The decision, in order: another refresh running (`Busy`), the environment (`Off`), then
//! `story::decide` over the news, the starts recorded in the store row `(sid, "storyStarts")`
//! (the TypeScript's `storyStarts:<sid>`), and the tokens Claude has spent (`pace::pace_of`).

use super::{pace::pace_of, state::is_person};
use crate::companion::{
    db::Db,
    paths::Paths,
    relay::{
        dispatch::{handler, Ctx, Handler, Reply, Table},
        host::BoxFuture,
    },
    story::{self, Facts, News, Why},
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

/// How long the news may take before it reads as no answer (`paneWithin`, 10 s).
pub const NEWS_LIMIT: Duration = Duration::from_secs(10);
/// How long a telling may run before its process is killed (the TypeScript's process limit).
pub const RUN_LIMIT: Duration = Duration::from_secs(180);

/// What `story_news` found, as `decide` reads it, and the transcript the telling would read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Told {
    pub facts: Facts,
    pub transcript: Option<String>,
}

/// The news of a session: `(cwd, sid, now in seconds)`.
pub type NewsFn = Arc<dyn Fn(String, String, f64) -> BoxFuture<Option<Told>> + Send + Sync>;
/// One telling again: `(transcript, cwd)`. Done when the story is written or skipped.
pub type RunFn = Arc<dyn Fn(String, String) -> BoxFuture<()> + Send + Sync>;

/// What the refresh asks of the rest of the engine; tests give their own.
#[derive(Clone)]
pub struct Seams {
    pub news: NewsFn,
    pub run: RunFn,
}

impl Seams {
    /// The news read here, the telling run by `program` (this binary, in the app) with `limit`.
    pub fn spawning(program: PathBuf, limit: Duration) -> Self {
        Self {
            news: Arc::new(|cwd, sid, now| {
                Box::pin(async move {
                    let read = move || read_news(&Paths::from_env(), &cwd, &sid, now);
                    tokio::task::spawn_blocking(read).await.ok()
                })
            }),
            run: Arc::new(move |transcript, cwd| {
                let program = program.clone();
                Box::pin(async move {
                    let mut argv = story::refresh_argv(&transcript, &cwd);
                    let args = argv.split_off(1); // argv[0] is the name the program goes by
                    run_program(&program, &args, limit).await;
                })
            }),
        }
    }

    pub fn real() -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("csr-engine"));
        Self::spawning(exe, RUN_LIMIT)
    }
}

/// How a spawned telling came to an end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    /// It exited; true where it exited well.
    Exited(bool),
    /// It was still running at the limit and was killed.
    TimedOut,
    /// The program could not be started.
    NotStarted,
}

/// Run `program args` with nothing on stdin, stdout or stderr. A child that outlives `limit` is
/// killed and waited for, and one whose future is dropped is killed too (`kill_on_drop`).
pub async fn run_program(program: &Path, args: &[String], limit: Duration) -> Ran {
    let spawned = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = spawned else {
        return Ran::NotStarted;
    };
    match tokio::time::timeout(limit, child.wait()).await {
        Ok(status) => Ran::Exited(status.is_ok_and(|status| status.success())),
        Err(_) => {
            let _ = child.kill().await;
            Ran::TimedOut
        }
    }
}

/// The removed `pane.py --story-news`: the same as the pane's `--story-news` mode.
fn read_news(paths: &Paths, cwd: &str, sid: &str, now: f64) -> Told {
    let news = match Db::open(paths).ok() {
        Some(db) => {
            let root = db.pane_root(Path::new(cwd));
            story::story_news_in(&db, paths, root.as_deref(), sid, now)
        }
        None => News::Absent { story: false },
    };
    let transcript = match &news {
        News::Present(news) => news.transcript.as_ref().map(|t| t.display().to_string()),
        News::Absent { .. } => None,
    };
    Told {
        facts: Facts::of(&news),
        transcript,
    }
}

/// What a refresh came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// A gate said no, or `Go`: a refresh was started.
    Why(Why),
    /// The environment does not ask for rewrites, or the map is switched off.
    Off,
    /// Another refresh is running.
    Busy,
}

/// Whether a refresh is running now (the TypeScript's `storyRefreshing`).
#[derive(Default)]
struct Refreshing(bool);

async fn env_is_one(cx: &Ctx, name: &str) -> bool {
    matches!(
        cx.host.call("env.get", vec![json!(name)]).await,
        Ok(Value::String(value)) if value == "1"
    )
}

/// The decision, and the refresh when it is `Go`. Returns what happened and whether a refresh
/// was started.
async fn decide_and_start(cx: &Ctx, seams: &Seams) -> (Option<Refresh>, bool) {
    let cwd = cx.cwd.clone();
    let now = cx.clock.now();
    let news = tokio::time::timeout(
        NEWS_LIMIT,
        (seams.news)(cwd.clone(), cx.sid.clone(), now / 1000.),
    );
    let told = news.await.ok().flatten().unwrap_or_default();
    let kept = (cx.store.get(&cx.sid, "storyStarts").ok().flatten()).unwrap_or(Value::Null);
    let starts: Vec<f64> = kept
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .filter(|at| at.is_finite() && now - at < story::DAY_MS)
        .collect();
    let why = story::decide(&told.facts, &starts, now, pace_of(cx).claude);
    let Some(transcript) = told.transcript.filter(|_| why == Why::Go) else {
        return (Some(Refresh::Why(why)), false);
    };
    let mut starts = starts;
    starts.push(now);
    match cx.store.reserve_story_start(&cx.sid, &kept, &json!(starts)) {
        Ok(true) => {}
        Ok(false) => return (Some(Refresh::Busy), false),
        Err(_) => return (None, false),
    }
    let (cx, run) = (cx.clone(), seams.run.clone());
    tokio::spawn(async move {
        run(transcript, cwd).await;
        cx.kept(|s: &mut Refreshing| s.0 = false);
    });
    (Some(Refresh::Why(Why::Go)), true)
}

/// Tell the story again if the news earns it (the TypeScript companion's `refreshStory`).
pub async fn refresh_story(cx: &Ctx, seams: &Seams) -> Option<Refresh> {
    if cx.kept(|s: &mut Refreshing| s.0) {
        return Some(Refresh::Busy);
    }
    let rewrites = env_is_one(cx, "CSR_STORY_REWRITES").await;
    let killed = env_is_one(cx, "CSR_NO_STORY_MAP").await;
    if !rewrites || killed {
        return Some(Refresh::Off);
    }
    // Another turn's refresh may have started while the environment was read.
    if cx.kept(|s: &mut Refreshing| std::mem::replace(&mut s.0, true)) {
        return Some(Refresh::Busy);
    }
    let (done, started) = decide_and_start(cx, seams).await;
    if !started {
        cx.kept(|s: &mut Refreshing| s.0 = false);
    }
    done
}

/// `turn_complete`: on an answer of the person's own session.
fn on_turn_complete(seams: Seams) -> Handler {
    handler(move |cx, e| {
        let seams = seams.clone();
        async move {
            // An agent's turn is the fleet's.
            if !e["agentId"].is_null() || e["reason"] != "answer" {
                return Ok(Reply::none());
            }
            let person = is_person(&cx).await;
            let refresh = if person {
                refresh_story(&cx, &seams).await
            } else {
                None
            };
            // Why the story was or was not told again at this answer: a stale story is read here.
            let why = refresh.map_or("none".to_string(), |r| format!("{r:?}"));
            let _ = cx.store.set(
                &cx.sid,
                "storyWhy",
                &json!({ "why": why, "person": person, "at": cx.clock.now() }),
            );
            Ok(Reply::none())
        }
    })
}

pub fn register_with(t: &mut Table, seams: Seams) {
    t.on("turn_complete", "story", on_turn_complete(seams));
}

pub fn register(t: &mut Table) {
    register_with(t, Seams::real());
}
