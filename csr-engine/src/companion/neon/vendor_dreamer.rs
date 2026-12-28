//! Dreamer scheduling for interactive Codex and Antigravity companion panes.
use super::{history, routing, seat::VendorRead, view};
use crate::{
    bridge::{fleet, item::Provider, scope, HeldFlock},
    companion::{
        app::{
            dreamer::{
                again,
                outside::missing_in,
                text::{
                    cited_commits, mark_receipts, neon_dream_prompt_with_fleet, offers_another_way,
                    parse_dream, parse_sections, parse_session_name, seen_entry, Dream,
                },
                ASKED_NEWS_COOLDOWN_MS,
            },
            pace::tokens_of,
        },
        brief,
        cli::PaneArgs,
        dreams::{self, DreamLog},
        paths::{self, Paths},
        private,
        wake::{self, Kind},
    },
    import::agent_transcripts::pane_source,
};
use fs2::FileExt;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, task::JoinHandle};

const CHECK_EVERY: Duration = Duration::from_secs(15);
const CONSENT_CHECK: Duration = Duration::from_millis(250);

/// A turn end may arrive just before the final transcript row. The detached reader shares the
/// session lock and consent checks with an open pane and performs at most one look.
pub(super) fn turn_look(paths: Paths, repo: &Path, sid: &str) -> anyhow::Result<()> {
    if !super::native::chosen(&paths, sid) {
        return Ok(());
    }
    let Some(session) = Session::new(paths, repo.to_owned(), sid) else {
        return Ok(());
    };
    if !session.enabled() {
        return Ok(());
    }
    std::thread::sleep(Duration::from_secs(if session.provider == Provider::Agy {
        16
    } else {
        2
    }));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(session.look(paths::now()))
}

pub(in crate::companion) struct Watch {
    session: Session,
    next: Instant,
    runtime: Option<Runtime>,
    task: Option<JoinHandle<()>>,
}

impl Watch {
    pub(in crate::companion) fn new(
        paths: &Paths,
        repo: &Path,
        args: &PaneArgs,
        interactive: bool,
    ) -> Option<Self> {
        if !interactive
            || !args.watch
            || args.dormant
            || args.frame
            || args.png.is_some()
            || args.now.is_some()
            || std::env::var_os("CSR_COMPANION_NOW").is_some()
            || std::env::var_os("CSR_BRIDGE_RUN").is_some()
            || std::env::var("CSR_NO_PANE").as_deref() == Ok("1")
        {
            return None;
        }
        Some(Self {
            session: Session::new(paths.clone(), repo.to_owned(), args.sid.as_deref()?)?,
            next: Instant::now(),
            runtime: None,
            task: None,
        })
    }

    pub(in crate::companion) fn tick(&mut self, now: f64) {
        let at = Instant::now();
        if at < self.next || self.task.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        self.next = at + CHECK_EVERY;
        self.session.cancelled.store(false, Ordering::Release);
        if !self.session.enabled() {
            self.cancel();
            return;
        }
        if self.runtime.is_none() {
            self.runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .map_err(|error| tracing::warn!(%error, "could not start pane Dreamer"))
                .ok();
        }
        if let Some(runtime) = &self.runtime {
            let session = self.session.clone();
            self.task = Some(runtime.spawn(async move {
                if let Err(error) = session.look(now).await {
                    tracing::warn!(%error, "could not complete pane Dreamer look");
                }
            }));
        }
    }

    /// Drop the reader future before an exec so its child, look, and file locks are released.
    pub(in crate::companion) fn cancel(&mut self) {
        self.session.cancelled.store(true, Ordering::Release);
        if let (Some(runtime), Some(task)) = (&self.runtime, self.task.take()) {
            task.abort();
            let _ = runtime.block_on(task);
        }
        if let Ok(mut input) = self.session.input.lock() {
            input.source = pane_source::View::default();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Clone)]
struct Session {
    paths: Paths,
    repo: PathBuf,
    sid: String,
    provider: Provider,
    cancelled: Arc<AtomicBool>,
    input: Arc<Mutex<Input>>,
}

struct Input {
    source: pane_source::View,
    log: DreamLog,
}

impl Session {
    fn new(paths: Paths, repo: PathBuf, sid: &str) -> Option<Self> {
        let (provider, _) = paths::vendor_session(sid)?;
        Some(Self {
            paths,
            repo,
            sid: sid.to_owned(),
            provider,
            cancelled: Arc::default(),
            input: Arc::new(Mutex::new(Input {
                source: pane_source::View::default(),
                log: DreamLog::for_session(sid),
            })),
        })
    }

    fn enabled(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
            && !scope::is_neon_workspace(&self.paths.keep, &self.repo)
            && super::native::enabled(&self.paths, self.provider)
            && (super::native::chosen(&self.paths, &self.sid)
                || (super::selected(&self.paths)
                    && !super::claude_dream_writer(&self.paths)
                    && scope::is_provider_enabled(&self.paths.keep, self.provider)))
            && !crate::redact::scrub_disabled()
            && !crate::daemon::dream_cadence::dreaming_disabled()
    }

    fn try_lock(&self) -> std::io::Result<HeldFlock> {
        let path = self
            .paths
            .keep
            .join("neon/sessions")
            .join(format!("{}.dream.lock", self.sid));
        let lock = private::open_private(&path, true, &self.paths.keep)?;
        lock.try_lock_exclusive()?;
        Ok(HeldFlock::new(lock))
    }

    fn has_cooldown(&self, now: f64) -> std::io::Result<bool> {
        let previous = super::last(&self.paths, &self.sid);
        let neon = self
            .paths
            .kept_file("neon/sessions", &self.sid)
            .map_or(Value::Null, |path| paths::read_json(&path));
        Ok(history::cooling(previous["at"].as_f64(), now)
            || history::cooling(neon["started"].as_f64(), now)
            || history::session_cooling(&self.paths, &self.sid, now)?)
    }

    async fn look(&self, now: f64) -> anyhow::Result<()> {
        if !self.enabled() {
            return Ok(());
        }
        let Ok(_session_lock) = self.try_lock() else {
            return Ok(());
        };
        if self.has_cooldown(now)? {
            return Ok(());
        }
        let began = Instant::now();
        let clock = || now + began.elapsed().as_secs_f64();
        let Some(Prepared { view, prior, news }) = self.prepare(clock())? else {
            return Ok(());
        };
        let id = paths::vendor_session(&self.sid)
            .expect("validated vendor session")
            .1;
        let native = super::native::chosen(&self.paths, &self.sid);
        let fleet = (!native)
            .then(|| {
                fleet::snapshot_for_session(
                    &self.paths.keep,
                    &self.repo,
                    id,
                    self.provider,
                    clock(),
                )
            })
            .flatten()
            .as_deref()
            .map(super::clean);
        let asked: Vec<_> = view.asked.iter().cloned().collect();
        // What missed in this project before, and why: all this reader is told of the past.
        let mut log = DreamLog::default();
        log.poll(&self.paths);
        let repo = self.repo.to_string_lossy();
        let missed: Vec<_> = brief::dream_lessons::rows(&log.dreams(&repo), clock())
            .iter()
            .filter(|_| !native)
            .map(|row| super::clean(row))
            .collect();
        if !self.enabled() {
            return Ok(());
        }
        let plan = routing::plan(self.paths.clone(), &self.repo, &self.sid, clock(), false);
        let Ok(_route_lock) = plan.lock() else {
            return Ok(());
        };
        let Some(remote) = &plan.remote else {
            if plan.record(false)? {
                self.wake();
            }
            return Ok(());
        };
        let Ok(reader) = remote.seat.try_reader() else {
            return Ok(());
        };
        // Opened only now: a trial gives a side to looks that run.
        let look = Look {
            session: self,
            lane: remote.lane,
            clock: &clock,
            started: AtomicBool::new(false),
            learned: brief::dream_rules::Beside::open(&self.paths, &repo, clock()),
        };
        let prompt = neon_dream_prompt_with_fleet(
            &format!(
                "{}{}",
                missed.join("\n"),
                if native { "" } else { &look.learned.given.text }
            ),
            &prior.seen,
            &prior.known,
            &asked,
            "",
            &[],
            fleet.as_deref(),
        );
        let start = |at| {
            if native && !self.unchanged(&news, at).unwrap_or(false) {
                return Err("reader-denied:session moved on");
            }
            look.start(at)
        };
        let answer = tokio::select! {
            biased;
            _ = self.wait_for_opt_out(remote) => return Ok(()),
            result = remote.seat.read_vendor(
                &self.sid, &prompt, clock(), reader, &plan, VendorRead { view, start: &start }
            ) => result,
        };
        if !self.enabled() || !remote.still_authorized() {
            return Ok(());
        }
        if native && !self.unchanged(&news, clock())? {
            return Ok(());
        }
        match answer {
            Ok(reply) => look.complete(&reply, &asked, &prior, news)?,
            Err(outcome) if look.started.load(Ordering::Relaxed) => {
                look.finish(look.row("look", outcome, clock()))?;
            }
            Err(_) => {}
        }
        Ok(())
    }

    fn unchanged(&self, news: &Value, now: f64) -> anyhow::Result<bool> {
        let mut input = self
            .input
            .lock()
            .map_err(|_| anyhow::anyhow!("vendor Dreamer view lock"))?;
        let Some(transcript) = input.source.refresh(&self.paths, &self.sid) else {
            return Ok(false);
        };
        let view = view::read(transcript, None)?;
        Ok(view.settled_for(self.provider, input.source.sources(), now)
            && news["transcript"].as_str()
                == Some(blake3::hash(view.text.as_bytes()).to_hex().as_str()))
    }

    fn prepare(&self, now: f64) -> anyhow::Result<Option<Prepared>> {
        let mut input = self
            .input
            .lock()
            .map_err(|_| anyhow::anyhow!("vendor Dreamer view lock"))?;
        let Some(transcript) = input.source.refresh(&self.paths, &self.sid) else {
            return Ok(None);
        };
        let view = view::read(transcript, None)?;
        if view.text.is_empty() {
            return Ok(None);
        }
        let native = super::native::chosen(&self.paths, &self.sid);
        if native && !view.settled_for(self.provider, input.source.sources(), now) {
            return Ok(None);
        }
        let codex_usage = (native && self.provider == Provider::Codex)
            .then(|| view::codex_usage(input.source.sources()))
            .flatten();
        // The last prompt was a dream CSR sent by itself: what came of it is no news to dream on,
        // else each dream sent would pay for the next one.
        if let Some(asked) = view.asked.back() {
            if crate::bridge::duck_verdict::is_errand(&self.paths.keep, asked) {
                return Ok(None);
            }
        }
        let log = &mut input.log;
        log.poll(&self.paths);
        if native {
            use crate::companion::app::pace::{CHAPTER_MS, PER_CHAPTER};
            let recent = |kind: &str| {
                log.records
                    .iter()
                    .filter(|row| {
                        row["session"] == self.sid
                            && row["kind"] == kind
                            && row["at"]
                                .as_f64()
                                .is_some_and(|at| now - at < CHAPTER_MS / 1000.)
                    })
                    .count() as f64
            };
            if recent("dream") >= PER_CHAPTER || recent("looking") >= 2. * PER_CHAPTER {
                return Ok(None);
            }
        }
        let transcript = blake3::hash(view.text.as_bytes()).to_hex();
        let replies = view.reply_digest.to_hex();
        let previous = log
            .records
            .iter()
            .rev()
            .find(|row| row["session"] == self.sid && row["vendor_news"].is_object());
        if native {
            let before = previous
                .and_then(|row| row["vendor_news"]["steps"].as_u64())
                .unwrap_or(0);
            let steps = view
                .model_steps
                .checked_sub(before)
                .unwrap_or(view.model_steps);
            if (steps as f64) < crate::companion::app::pace::FIRST_EVERY {
                return Ok(None);
            }
            if let Some((main, last_step)) = codex_usage {
                let tokens: Vec<_> = log
                    .records
                    .iter()
                    .filter(|row| row["session"] == self.sid && row["kind"] == "look")
                    .filter_map(|row| row["tokens"].as_f64())
                    .filter(|n| *n > 0.)
                    .collect();
                let spent: f64 = tokens.iter().sum();
                let next = tokens.last().copied().unwrap_or(last_step);
                if spent + next > main * crate::companion::app::pace::SHARE {
                    return Ok(None);
                }
            }
        }
        if let Some(previous) = previous {
            let news = &previous["vendor_news"];
            let ask_cooling = news["replies"].as_str() == Some(replies.as_str())
                && previous["at"]
                    .as_f64()
                    .is_some_and(|at| now - at < ASKED_NEWS_COOLDOWN_MS / 1000.);
            if news["transcript"].as_str() == Some(transcript.as_str()) || ask_cooling {
                return Ok(None);
            }
        }
        let (mut seen, mut known) = (Vec::new(), Vec::new());
        let dreams = log.dreams("");
        let before = again::before(&dreams, &self.sid);
        for dream in dreams.into_iter().take(30) {
            if let Some(line) = dream["line"].as_str() {
                let title = dream["title"].as_str().map(super::clean);
                let entry = seen_entry(&super::clean(line), title.as_deref());
                if dream["answer"] == "thought_of_it" {
                    known.push(entry);
                } else {
                    seen.push(entry);
                }
            }
        }
        let news = json!({"transcript": transcript.as_str(), "replies": replies.as_str(), "steps": view.model_steps});
        Ok(Some(Prepared {
            view,
            prior: Prior {
                seen,
                known,
                before,
            },
            news,
        }))
    }

    async fn wait_for_opt_out(&self, remote: &routing::Remote) {
        while self.enabled() && remote.still_authorized() {
            tokio::time::sleep(CONSENT_CHECK).await;
        }
    }

    fn wake(&self) {
        wake::notify(&self.paths.keep, &self.sid, Kind::Now);
    }
}

struct Prepared {
    view: view::View,
    prior: Prior,
    news: Value,
}

/// The session's earlier dreams: the newest as the prompt lists them, and all of them.
struct Prior {
    seen: Vec<String>,
    known: Vec<String>,
    before: Vec<again::Before>,
}

struct Look<'a> {
    session: &'a Session,
    lane: routing::Lane,
    clock: &'a (dyn Fn() -> f64 + Sync),
    started: AtomicBool,
    learned: brief::dream_rules::Beside,
}

impl Look<'_> {
    fn row(&self, kind: &str, outcome: &str, at: f64) -> Value {
        json!({"kind":kind, "outcome":outcome, "at":at,
            "session":self.session.sid, "repo":self.session.repo.to_string_lossy(),
            "reader":self.lane.slug()})
    }

    fn start(&self, at: f64) -> Result<(), &'static str> {
        if !self.session.enabled() {
            return Err("reader-denied:viewer switched off");
        }
        dreams::keep(&self.session.paths, &self.row("looking", "dreaming", at))
            .map_err(|_| "reader-error:look state")?;
        self.started.store(true, Ordering::Relaxed);
        self.session.wake();
        Ok(())
    }

    fn complete(
        &self,
        reply: &Value,
        asked: &[String],
        Prior {
            seen,
            known,
            before,
        }: &Prior,
        news: Value,
    ) -> std::io::Result<()> {
        let at = (self.clock)();
        let text = super::clean(reply["text"].as_str().unwrap_or_default());
        self.learned.read(&text, at);
        let sections = parse_sections(&text);
        let mut row = self.row("look", "none", at);
        row["vendor_news"] = news;
        row["tokens"] = json!(tokens_of(&reply["usage"]));
        row["usage"] = reply["usage"].clone();
        row["duration_seconds"] = reply["duration_seconds"].clone();
        for key in ["same_page", "confusing_claude", "should_be"] {
            row[key] = sections[key].clone();
        }
        if let Some(found) = parse_dream(&text) {
            // This reader has no brief: a session it cites was never checked, so it is no evidence.
            let missing = missing_in(
                &self.session.repo.to_string_lossy(),
                &cited_commits(&found.text),
            );
            let id = paths::vendor_session(&self.session.sid).map_or("", |(_, id)| id);
            let marked = Dream {
                text: mark_receipts(&found.text, "", id, &missing),
                ..found.clone()
            };
            if again::repeats(&marked, seen, known, before) {
                row["outcome"] = json!("repeat");
            } else if offers_another_way(&found, asked).is_some() {
                row["outcome"] = json!("decided");
            } else {
                let mut dream = row.clone();
                dream
                    .as_object_mut()
                    .expect("look row")
                    .remove("vendor_news");
                dream["kind"] = json!("dream");
                dream["outcome"] = json!("dream");
                dream["id"] = json!(history::opaque(
                    "csr vendor dream",
                    &format!("{}/{at}/{}", self.session.sid, found.line),
                ));
                dream["line"] = json!(found.line);
                dream["title"] = json!(found.title);
                dream["text"] = json!(marked.text);
                if let Some(side) = self.learned.given.side {
                    dream["rules"] = json!(side);
                }
                dreams::keep(&self.session.paths, &dream)?;
                row["outcome"] = json!("dream");
            }
        }
        row["session_name"] = json!(parse_session_name(&text));
        self.finish(row)
    }

    fn finish(&self, row: Value) -> std::io::Result<()> {
        dreams::keep(&self.session.paths, &row)?;
        self.started.store(false, Ordering::Relaxed);
        self.session.wake();
        Ok(())
    }
}

impl Drop for Look<'_> {
    fn drop(&mut self) {
        if self.started.load(Ordering::Relaxed) {
            let _ = self.finish(self.row("look", "reader-denied:cancelled", (self.clock)()));
        }
    }
}

#[cfg(test)]
#[path = "vendor_dreamer_tests.rs"]
mod tests;
