//! One look: a fork of the session asking for one "what if...?", the lease
//! it runs under, and what came of it.
//!
//! One dreamer per session: the lease says which copy of the plugin dreams. It is taken before a
//! look and renewed before every write the look makes, so a look whose lease another copy took
//! writes nothing more (money spent is still written down: a fork is paid for).

use super::{
    again,
    answers::answered,
    count, int, out,
    text::{
        cited_commits, dream_id, dream_prompt_with_fleet, leans_on_old, mark_receipts,
        neon_dream_prompt_with_fleet, offers_another_way, parse_dream, parse_sections,
        parse_session_name, reading_prompt, seen_entry, what_if_prompt_with_fleet, Dream,
    },
};
use crate::companion::{
    agents::strip_envelopes,
    app::{
        fleet::{self, agents_text, completion_news, model::parse_agent_envelope, read_ledger},
        pace::{
            allowance, can_afford, change_chapter, change_pace, chapter_of, dreams_left, facts,
            guess, has_news, kept, may_look, pace_of, sides_of, soon, spread, tokens_of,
            usual_steps, Chapter, PaceRow,
        },
        state::{self, strings},
    },
    lease::Step,
    neon::{
        routing::{self, Lane, Remote},
        Seat, READER_BUSY,
    },
    relay::dispatch::Ctx,
    retire,
    store::MACHINE,
};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::time::Instant;

/// The last 50 dreams are never asked again.
pub const SEEN_KEPT: usize = 50;
/// How many lines of the brief the dreamer remembers having read.
pub const FACTS_KEPT: usize = 400;
/// The lease is renewed this often while a look runs.
pub const LEASE_RENEW_MS: f64 = 60_000.;
/// Minimum gap between Neon looks triggered only by a new user prompt (`asked`).
pub const ASKED_NEWS_COOLDOWN_MS: f64 = 15. * 60. * 1000.;
const READER_WAIT: Duration = Duration::from_secs(60);

/// What started a look: the main session's own schedule, or the completion of agents (the keys
/// of their identities).
#[derive(Clone, Debug, PartialEq)]
pub enum Trigger {
    Main,
    Agent(Vec<String>),
}

/// What a look did that its end must know: it made a fork, the fork threw.
#[derive(Default)]
pub struct Trace {
    pub forked: bool,
    pub threw: bool,
}

// ---------------------------------------------------------------- the lease

/// A look's hold on the lease. `owns` renews it, one renewal at a time in the order asked (the
/// TypeScript chained them on a promise); a renewal that finds the lease gone ends the timer.
pub struct Tenure {
    cx: Ctx,
    held: AtomicBool,
    queue: tokio::sync::Mutex<()>,
    timer: Mutex<Option<u64>>,
}

impl Tenure {
    fn new(cx: &Ctx) -> Arc<Self> {
        Arc::new(Self {
            cx: cx.clone(),
            held: AtomicBool::new(true),
            queue: tokio::sync::Mutex::new(()),
            timer: Mutex::new(None),
        })
    }

    pub fn held(&self) -> bool {
        self.held.load(Ordering::SeqCst)
    }

    /// Whether this copy still holds the lease, after renewing it.
    pub async fn owns(&self) -> bool {
        let _turn = self.queue.lock().await;
        if self.held() {
            let now = self.cx.clock.now();
            let still = out(&self.cx)
                .lease(&self.cx.sid, Step::Renew, false, now)
                .await;
            self.held.store(still, Ordering::SeqCst);
            if !still {
                self.stop_timer();
            }
        }
        self.held()
    }

    fn stop_timer(&self) {
        let id = self.timer.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(id) = id {
            self.cx.timers.cancel(id);
        }
    }

    /// The look is over: no more renewals, and the last one has finished.
    async fn finish(&self) {
        self.stop_timer();
        let _last = self.queue.lock().await;
    }
}

async fn lease(cx: &Ctx, step: Step, busy: bool) -> bool {
    out(cx).lease(&cx.sid, step, busy, cx.clock.now()).await
}

// ---------------------------------------------------------------- what a look writes

/// What a look spent, as the dream log keeps it beside its tokens: the fork's four counts, and the
/// model that answered. A fork re-sends the main thread's last request, model and all, so that is
/// the model of the step that started the look.
#[derive(Clone, Debug)]
pub struct Spent {
    pub reader: Option<&'static str>,
    pub reader_retry: Option<&'static str>,
    pub duration_seconds: Option<f64>,
    pub usage: Value,
    pub model: Option<String>,
    pub dreamer: Option<Value>,
}

fn spent_fields(spent: Option<&Spent>) -> Map<String, Value> {
    let mut fields = Map::new();
    let Some(spent) = spent else {
        return fields;
    };
    let mut usage = Map::new();
    if let Some(reader) = spent.reader {
        fields.insert("reader".into(), json!(reader));
        fields.insert("duration_seconds".into(), json!(spent.duration_seconds));
        if let Some(retry) = spent.reader_retry {
            fields.insert("reader_retry".into(), json!(retry));
        }
        if let Some(details) = spent.dreamer.as_ref().and_then(Value::as_object) {
            fields.extend(details.clone());
        }
    }
    for name in [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ] {
        if let Some(count) = spent.usage[name].as_f64() {
            usage.insert(name.to_string(), int(count));
        }
    }
    fields.insert("usage".into(), Value::Object(usage));
    if let Some(model) = spent.model.as_ref().filter(|model| !model.is_empty()) {
        fields.insert("model".into(), json!(model));
    }
    fields
}

/// What every look record carries besides its outcome: the spend check's two sides, how long the
/// look took (brief and fork included), and, when the fork came back without text, why.
fn more(
    cx: &Ctx,
    pace: &PaceRow,
    last_step: f64,
    began: f64,
    reason: &Option<String>,
    trigger: &Trigger,
) -> Map<String, Value> {
    let mut fields = match sides_of(pace, last_step) {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    fields.insert("took_ms".into(), int(cx.clock.now() - began));
    fields.insert(
        "budget".into(),
        json!({"spent":pace.dreamer,"cap":super::super::pace::SHARE * pace.claude}),
    );
    if let Some(reason) = reason.as_ref().filter(|reason| !reason.is_empty()) {
        fields.insert("reason".into(), json!(reason));
    }
    if let Trigger::Agent(keys) = trigger {
        fields.insert("trigger".into(), json!("agent"));
        fields.insert("completions".into(), json!(keys.len()));
    }
    fields
}

/// What a look did with the quiet threads it asked about, written on every look that forked:
/// `asked` went into the prompt, `named` are the reply's well-formed answers, `retired` passed the
/// check and were written down. Up to three that failed come with their reason.
fn thread_fields(asked: usize, named: usize, came_to: &retire::Retired) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("threads_asked".into(), json!(asked));
    fields.insert("threads_named".into(), json!(named));
    fields.insert("threads_retired".into(), json!(came_to.retired));
    fields.insert("threads_rejected".into(), json!(came_to.rejected));
    fields
}

/// The chapter's change that sets the next look soon, for a look of the main schedule: a look a
/// completion started leaves the chapter's next-look step alone, whatever it came to (it moves
/// only when the look itself used one of the chapter's dreams).
type Change = Box<dyn FnOnce(Chapter) -> Chapter + Send>;

fn soonish(agent: bool, at: f64) -> Change {
    if agent {
        Box::new(|chapter| chapter)
    } else {
        Box::new(soon(at))
    }
}

fn spreadout(agent: bool, at: f64, steps: f64) -> Change {
    if agent {
        Box::new(kept)
    } else {
        Box::new(spread(at, steps))
    }
}

/// What came of a look, kept in the dream log: once you have answered the last dream, the pane
/// shows it in the dream's place, so a quiet dreamer reads as quiet, not as stuck. `every` is the
/// steps from the look to the next.
#[allow(clippy::too_many_arguments)]
async fn look_came_to(
    cx: &Ctx,
    tenure: &Tenure,
    outcome: &str,
    chapter: &Chapter,
    base: f64,
    tokens: f64,
    spent: Option<&Spent>,
    extra: Map<String, Value>,
) -> Result<()> {
    let at = cx.clock.now();
    if !tenure.owns().await {
        return Ok(());
    }
    let mut record = Map::new();
    let mut put = |name: &str, value: Value| record.insert(name.to_string(), value);
    put("kind", json!("look"));
    put("at", int(at / 1000.));
    put("session", json!(cx.sid));
    put("outcome", json!(outcome));
    put("every", int((chapter.due - base).max(0.)));
    put("tokens", int(tokens));
    put("left", int(dreams_left(chapter)));
    put("of", int(allowance(chapter)));
    for (name, value) in extra {
        put(&name, value);
    }
    for (name, value) in spent_fields(spent) {
        put(&name, value);
    }
    (out(cx).keep())(cx.cwd.clone(), Value::Object(record)).await;
    Ok(())
}

// ---------------------------------------------------------------- one look

/// One look, when the chapter allows it. `base` is the chapter step that started it, `model` the
/// model that answered that step.
///
/// `trigger` says what started it: a step of the main session's own schedule (the chapter's), or
/// the completion of agents (their identities, claimed by the caller before this ran). A
/// completion's look is one chance for each of those completions: however it ends, they are
/// settled here (looked, skipped or failed), and none is offered again.
pub async fn dream(
    cx: &Ctx,
    last_step: f64,
    base: f64,
    model: Option<String>,
    trigger: Trigger,
) -> Result<()> {
    let mut trace = Trace::default();
    let done = dream_once(cx, last_step, base, model, &trigger, &mut trace).await;
    if let Trigger::Agent(keys) = &trigger {
        let word = if trace.threw {
            "failed"
        } else if trace.forked {
            "looked"
        } else {
            "skipped"
        };
        let _ = fleet::settled(cx, keys, word).await;
    }
    done
}

async fn dream_once(
    cx: &Ctx,
    last_step: f64,
    base: f64,
    model: Option<String>,
    trigger: &Trigger,
    trace: &mut Trace,
) -> Result<()> {
    // Another copy of this plugin dreams in this session: this one stays quiet, and asks again in
    // a few steps.
    if !lease(cx, Step::Take, true).await {
        if *trigger == Trigger::Main {
            change_chapter(cx, soon(base), None).await?;
        }
        return Ok(());
    }
    let tenure = Tenure::new(cx);
    let renewing = tenure.clone();
    let id = cx.every(LEASE_RENEW_MS, move |_cx| {
        let tenure = renewing.clone();
        async move {
            tenure.owns().await;
        }
    });
    *tenure.timer.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
    // Replies of agents to dreams sent to them, queued by the Stop hook, are judged before the look,
    // so the look's own brief already carries what they said.
    super::verdicts::drain(cx, &tenure, last_step).await;
    let done = look(cx, &tenure, last_step, base, model, trigger, trace).await;
    // The look has ended, however it ended: the lease stays this copy's, no longer busy.
    tenure.finish().await;
    lease(cx, Step::Release, false).await;
    done
}

fn same(chapter: &Chapter, opening: &Chapter) -> bool {
    chapter.started == opening.started
        && chapter.session == opening.session
        && chapter.gen == opening.gen
}

/// A compaction that started a new chapter while the fork ran: this answer was about the old one,
/// whose context is gone. A change is made only to the chapter the look opened with.
fn ours(opening: Chapter, change: Change) -> Change {
    Box::new(move |current| {
        if same(&current, &opening) {
            change(current)
        } else {
            current
        }
    })
}

type ReaderReply = std::result::Result<Value, &'static str>;

async fn retry_neon(
    cx: &Ctx,
    tenure: &Tenure,
    opening: &Chapter,
    seat: &Seat,
    prompt: &str,
    route: Option<(&Remote, &routing::Plan)>,
) -> Result<(ReaderReply, &'static str)> {
    let deadline = Instant::now() + READER_WAIT;
    let reader = match seat.wait_for_reader(deadline).await {
        Ok(reader) => reader,
        Err(READER_BUSY) => return Ok((Err(READER_BUSY), "expired")),
        Err(error) => return Ok((Err(error), "cancelled")),
    };
    if !tenure.owns().await || !same(&chapter_of(cx).await?, opening) {
        return Ok((Err("neon-denied:look expired"), "cancelled"));
    }
    if is_busy(cx) {
        return Ok((Err("neon-denied:note already open"), "cancelled"));
    }
    if Instant::now() >= deadline {
        return Ok((Err(READER_BUSY), "expired"));
    }
    let reply = seat
        .read_locked_for(
            &cx.sid,
            prompt,
            cx.clock.now() / 1000.,
            reader,
            route.map(|(remote, _)| remote),
            route.map(|(_, plan)| plan),
        )
        .await;
    Ok((reply, "attempted"))
}

#[allow(clippy::too_many_lines)]
async fn look(
    cx: &Ctx,
    tenure: &Arc<Tenure>,
    last_step: f64,
    base: f64,
    model: Option<String>,
    trigger: &Trigger,
    trace: &mut Trace,
) -> Result<()> {
    let agent = matches!(trigger, Trigger::Agent(_));
    let held = {
        let tenure = tenure.clone();
        move || tenure.held()
    };
    let own_chapter = |change: Change| change_chapter(cx, change, Some(&held));
    let cwd = cx.cwd.clone();
    let session = cx.sid.clone();
    let began = cx.clock.now();
    let usual = usual_steps(cx);
    let mut pace = pace_of(cx);
    let mut reason: Option<String> = None;
    let outside = out(cx);
    let configured_neon = outside.neon();
    let legacy_reader = if configured_neon
        .as_ref()
        .is_some_and(|seat| !crate::companion::neon::claude_dream_writer(&seat.paths))
    {
        "neon"
    } else {
        "claude"
    };
    let opening = chapter_of(cx).await?;
    if !may_look(&opening) {
        // The chapter's dreams are spent: no look until the next compaction starts a new one.
        let chapter = own_chapter(spreadout(agent, base, usual)).await?;
        let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
        extra.insert("reader".into(), json!(legacy_reader));
        return look_came_to(cx, tenure, "spent", &chapter, base, 0., None, extra).await;
    }
    let skip = count(cx, "looksToSkip");
    if skip > 0. {
        if !tenure.owns().await {
            return Ok(());
        }
        cx.store
            .set(&cx.sid, "looksToSkip", &json!(int(skip - 1.)))?;
        let chapter = own_chapter(soonish(agent, base)).await?;
        let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
        extra.insert("reader".into(), json!(legacy_reader));
        return look_came_to(cx, tenure, "skip", &chapter, base, 0., None, extra).await;
    }
    if is_busy(cx) {
        // A note is up: no question would be seen.
        own_chapter(soonish(agent, base)).await?;
        return Ok(());
    }
    let plan = if outside.automatic_reader() && configured_neon.is_some() {
        let paths = outside.paths();
        let (cwd, session) = (cwd.clone(), session.clone());
        let host_ready = can_afford(&pace, last_step)
            && crate::companion::paths::vendor_session(&session).is_none();
        Some(
            tokio::task::spawn_blocking(move || {
                routing::plan(
                    paths,
                    std::path::Path::new(&cwd),
                    &session,
                    began / 1000.,
                    host_ready,
                )
            })
            .await?,
        )
    } else {
        None
    };
    let remote = plan.as_ref().and_then(|p| p.remote.clone());
    let lane = plan.as_ref().and_then(|p| p.lane);
    let neon = if plan.is_some() {
        remote.as_ref().map(|r| &r.seat)
    } else {
        configured_neon.as_ref()
    };
    let neon_writes =
        neon.is_some_and(|seat| !crate::companion::neon::claude_dream_writer(&seat.paths));
    let reader = lane.map_or(legacy_reader, Lane::slug);
    if let Some(plan) = plan.as_ref().filter(|p| p.lane.is_none()) {
        let denied = plan.denied;
        reason = Some(denied.into());
        if !tenure.owns().await {
            return Ok(());
        }
        if let Ok(_guard) = plan.lock() {
            if let Err(error) = plan.record(false) {
                tracing::warn!(%error, "could not keep Dreamer reader status");
            }
        }
        let chapter = own_chapter(soonish(agent, base)).await?;
        let extra = more(cx, &pace, last_step, began, &reason, trigger);
        return look_came_to(cx, tenure, denied, &chapter, base, 0., None, extra).await;
    }
    if neon.is_none() && !can_afford(&pace, last_step) {
        let chapter = own_chapter(soonish(agent, base)).await?;
        let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
        extra.insert("reader".into(), json!(reader));
        return look_came_to(cx, tenure, "budget", &chapter, base, 0., None, extra).await;
    }
    let full = (outside.brief(&cwd, &session, cx.clock.now()).await).unwrap_or_default();
    // The brief carries the agents as a machine envelope. It is read for who is running and which
    // of the claimed runs reported, and kept out of what the dreamer reads as CSR's memory: the
    // prompt gets it as its own section.
    let envelope = parse_agent_envelope(&full);
    let brief = strip_envelopes(&full);
    let reported = match trigger {
        Trigger::Agent(keys) => {
            let ledger = read_ledger(cx).unwrap_or_default();
            completion_news(envelope.as_ref(), &ledger, keys)
        }
        Trigger::Main => Vec::new(),
    };
    let now = facts(&brief);
    let before = strings(cx, &session, "briefFacts");
    let asked = strings(cx, &session, "asked");
    let before_asked = strings(cx, &session, "briefAsked");
    let last_neon_at = cx
        .store
        .get(&session, "lastNeonLookAt")
        .ok()
        .flatten()
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite());
    // A chapter's first look is always taken: after a compaction the work has moved on even when
    // CSR's notes have not, and the feed must never wait on them forever. Later looks need a new
    // note. When Neon writes dreams, a new user prompt (`asked`) also counts as news once the
    // per-session cooldown (`ASKED_NEWS_COOLDOWN_MS`) has passed, so active chapters without `* `
    // brief shifts are not starved by `quiet`. A completion's look gets no such exception: it
    // needs completion news like any other.
    let first = !agent && opening.looks == 0.;
    let asked_news = neon_writes
        && !agent
        && has_news(&asked, &before_asked)
        && last_neon_at.is_none_or(|at| began - at >= ASKED_NEWS_COOLDOWN_MS);
    let news = has_news(&now, &before) || !reported.is_empty() || asked_news;
    if !first && !news {
        let chapter = own_chapter(soonish(agent, base)).await?;
        let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
        extra.insert("reader".into(), json!(reader));
        return look_came_to(cx, tenure, "quiet", &chapter, base, 0., None, extra).await;
    }
    // With `ysk_watch` on: YSK's notes for this session, or CSR's heads up lens. Added to what the
    // prompt reads, not to the brief the receipts are checked against.
    let ysk = super::ysk_part::for_look(cx).await;
    let prompt_brief = ysk.apply(&brief);
    let seen = strings(cx, MACHINE, "seenDreams");
    let known = strings(cx, MACHINE, "knownDreams");
    let threads = outside.quiet_threads(&session).await;
    let asked_threads = threads.len();
    if !tenure.owns().await {
        return Ok(());
    }
    // A fork takes no token ceiling (a model.fork request is a prompt and nothing else), so the
    // check above is a guess and one look can cost more. What it did cost is written down the
    // moment the fork returns, before anything asks whether this look is still wanted (a lost
    // lease, a compaction): money spent is spent. Owed past the share, it holds back every look
    // after it. A fork that threw may have been paid for and says nothing of what: it is charged
    // as the guess.
    let agents = agents_text(envelope.as_ref(), &reported);
    (outside.keep())(
        cwd.clone(),
        json!({"kind":"looking","session":session,
        "at":int(cx.clock.now()/1000.),"outcome":"dreaming",
        "budget":{"spent":pace.dreamer,"cap":super::super::pace::SHARE*pace.claude}}),
    )
    .await;
    if !tenure.owns().await {
        return Ok(());
    }
    let fleet = if outside.bridge_enabled() {
        outside.fleet_snapshot(&cwd, &session, cx.clock.now()).await
    } else {
        None
    };
    if !tenure.owns().await || !same(&chapter_of(cx).await?, &opening) || is_busy(cx) {
        return Ok(());
    }
    let _route_lock = if let Some(plan) = &plan {
        let Ok(guard) = plan.lock() else {
            own_chapter(soonish(agent, base)).await?;
            return Ok(());
        };
        Some(guard)
    } else {
        None
    };
    // The topics this project's answers taught the dreamer, beside CSR's notes.
    let learned = outside.learned(&cwd, &session, cx.clock.now()).await;
    let prompt_brief = format!("{prompt_brief}{}", learned.given.text);
    trace.forked = true;
    let mut reader_retry = None;
    let reading = if let Some(seat) = neon {
        use crate::companion::neon::clean;
        let threads: Vec<_> = threads.iter().map(|(k, v)| (clean(k), clean(v))).collect();
        let prompt = if neon_writes {
            let list = |xs: &[String]| xs.iter().map(|s| clean(s)).collect::<Vec<_>>();
            let fleet_clean = fleet.as_deref().map(clean);
            neon_dream_prompt_with_fleet(
                &clean(&prompt_brief),
                &list(&seen),
                &list(&known),
                &list(&asked),
                &clean(&agents),
                &threads,
                fleet_clean.as_deref(),
            )
        } else {
            reading_prompt(&threads)
        };
        let at = cx.clock.now() / 1000.;
        let initial = if let Some(remote) = remote.as_ref() {
            seat.read_routed(&session, &prompt, at, remote, plan.as_ref())
                .await
        } else {
            seat.read(&session, &prompt, at).await
        };
        let reply = if matches!(initial, Err(READER_BUSY)) {
            let (reply, retry) = retry_neon(
                cx,
                tenure,
                &opening,
                seat,
                &prompt,
                remote.as_ref().zip(plan.as_ref()),
            )
            .await?;
            reader_retry = Some(retry);
            reply
        } else {
            initial
        };
        match reply {
            Ok(value) => {
                keep_reply(cx, lane.map_or("neon", Lane::slug), &value).await;
                Some(value)
            }
            Err(outcome) => {
                trace.threw =
                    outcome.starts_with("neon-error:") || outcome.starts_with("reader-error:");
                trace.forked = trace.threw;
                let chapter = own_chapter(ours(opening.clone(), soonish(agent, base))).await?;
                let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
                extra.insert("reader".into(), json!(lane.map_or("neon", Lane::slug)));
                extra.insert(
                    "model".into(),
                    json!(remote
                        .as_ref()
                        .map_or(crate::companion::neon::MODEL, |r| &r.model)),
                );
                if let Some(retry) = reader_retry {
                    extra.insert("reader_retry".into(), json!(retry));
                }
                if trace.threw {
                    extra.insert("tokens".into(), Value::Null);
                }
                return look_came_to(cx, tenure, outcome, &chapter, base, 0., None, extra).await;
            }
        }
    } else {
        None
    };
    if reading.is_some() && !tenure.owns().await {
        return Ok(());
    }
    let budget_blocked = reading.is_some()
        && !neon_writes
        && (!can_afford(&pace_of(cx), last_step)
            || plan
                .as_ref()
                .is_some_and(|plan| !plan.can_fork_host(cx.clock.now() / 1000.)));
    let mut dreamer = None;
    let mut dream_reply = Value::Null;
    if neon_writes {
        dreamer = Some(json!({"dreamer":lane.map_or("neon", Lane::slug)}));
    } else if !budget_blocked
        && (reading.is_none() || (same(&chapter_of(cx).await?, &opening) && !is_busy(cx)))
    {
        let prompt = if reading.is_some() {
            what_if_prompt_with_fleet(
                &prompt_brief,
                &seen,
                &known,
                &asked,
                &agents,
                fleet.as_deref(),
            )
        } else {
            dream_prompt_with_fleet(
                &prompt_brief,
                &seen,
                &known,
                &asked,
                &agents,
                &threads,
                fleet.as_deref(),
            )
        };
        let prompt = if plan.is_some() {
            crate::redact::redact_secrets(&prompt).into_owned()
        } else {
            prompt
        };
        if let Some(plan) = plan.as_ref().filter(|_| lane == Some(Lane::Host)) {
            let at = cx.clock.now() / 1000.;
            if !plan.can_fork_host(at) || !plan.record_at(true, at)? {
                own_chapter(soonish(agent, base)).await?;
                return Ok(());
            }
        }
        let result = cx
            .host
            .call("model.fork", vec![json!({ "prompt": prompt })])
            .await;
        match result {
            Ok(reply) => {
                let used = tokens_of(&reply["usage"]);
                pace = change_pace(
                    cx,
                    |current| PaceRow {
                        looks: current.looks + 1.,
                        dreamer: current.dreamer + used,
                        last_look: if used != 0. { used } else { current.last_look },
                        ..current
                    },
                    None,
                )
                .await?;
                keep_reply(cx, "claude", &reply).await;
                if reading.is_some() {
                    dreamer = Some(json!({"dreamer":"claude",
                        "dreamer_tokens":reply["usage"].is_object().then(|| int(used)),
                        "dreamer_usage":reply["usage"],"dreamer_model":model,
                        "dreamer_reason":reply["reason"]}));
                }
                dream_reply = reply;
            }
            Err(error) => {
                trace.threw = true;
                if let Some(plan) = plan.as_ref().filter(|_| lane == Some(Lane::Host)) {
                    plan.failed(cx.clock.now() / 1000.);
                }
                let charge = |current: PaceRow| PaceRow {
                    looks: current.looks + 1.,
                    dreamer: current.dreamer + guess(&current, last_step),
                    ..current
                };
                pace = change_pace(cx, charge, None).await?;
                if reading.is_none() {
                    return Err(error);
                }
                dreamer = Some(json!({"dreamer":"claude","dreamer_tokens":null,
                    "dreamer_outcome":"error","dreamer_model":model}));
            }
        }
    } else if budget_blocked {
        dreamer = Some(json!({"dreamer_outcome":"budget"}));
    }
    let reply = reading.as_ref().unwrap_or(&dream_reply);
    let has_usage = !reply["usage"].is_null();
    let used = if has_usage {
        tokens_of(&reply["usage"])
    } else {
        0.
    };
    if !tenure.owns().await {
        return Ok(());
    }
    let answered_text = (reply["isAnswered"] == true).then(|| reply["text"].as_str().unwrap_or(""));
    if answered_text.is_none() {
        reason = reply["reason"].as_str().map(str::to_string);
    }
    let spent = if has_usage || reading.is_some() {
        let model = if neon.is_some() {
            Some(
                remote
                    .as_ref()
                    .map_or(crate::companion::neon::MODEL, |r| &r.model)
                    .into(),
            )
        } else {
            match model {
                Some(model) => Some(model),
                None => session_model(cx).await,
            }
        };
        Some(Spent {
            reader: lane
                .map(Lane::slug)
                .or_else(|| neon.is_some().then_some("neon")),
            reader_retry,
            duration_seconds: reply["duration_seconds"].as_f64(),
            usage: reply["usage"].clone(),
            model,
            dreamer,
        })
    } else {
        None
    };
    if !tenure.owns().await {
        return Ok(());
    }
    let mut remembered: Vec<String> = before
        .iter()
        .filter(|line| !now.contains(line))
        .cloned()
        .collect();
    remembered.extend(now.iter().cloned());
    let from = remembered.len().saturating_sub(FACTS_KEPT);
    if !budget_blocked {
        cx.store
            .set(&session, "briefFacts", &json!(remembered[from..]))?;
        if neon_writes {
            cx.store.set(&session, "briefAsked", &json!(asked))?;
            cx.store
                .set(&session, "lastNeonLookAt", &json!(int(began)))?;
        }
    }
    let dream_reply = if neon_writes { reply } else { &dream_reply };
    let dream_text = (dream_reply["isAnswered"] == true)
        .then(|| dream_reply["text"].as_str())
        .flatten();
    learned.read(dream_text.unwrap_or_default(), cx.clock.now() / 1000.);
    // Every answered look names the session (`work_name::offer` holds it).
    let session_name = dream_text.and_then(parse_session_name);
    // A compaction that started a new chapter while the fork ran: this answer was about the old
    // one, whose context is gone. Its tokens count; the new chapter is left as the compaction
    // made it. The session's name still holds.
    if !same(&chapter_of(cx).await?, &opening) {
        let chapter = chapter_of(cx).await?;
        let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
        extra.extend(thread_fields(asked_threads, 0, &retire::Retired::default()));
        if let Some(name) = &session_name {
            extra.insert("session_name".into(), json!(name));
        }
        return look_came_to(
            cx,
            tenure,
            "stale",
            &chapter,
            base,
            used,
            spent.as_ref(),
            extra,
        )
        .await;
    }
    // No grounding gate: one kept out the only dream acted on. The prompt asks for a receipt; you
    // judge.
    let sections = parse_sections(answered_text.unwrap_or(""));
    let named = sections["threads_done"].as_array().map_or(0, Vec::len);
    let mut came_to = retire::Retired::default();
    if named > 0 && tenure.owns().await {
        came_to = outside
            .retire_threads(&session, &sections["threads_done"], cx.clock.now() / 1000.)
            .await;
    }
    let mut thread_record = thread_fields(asked_threads, named, &came_to);
    if let Some(block) = ysk.block {
        thread_record.insert("ysk_block".into(), json!(block));
    }
    let suggested = dream_text.and_then(parse_dream);
    let local = if outside.bridge_enabled() && !budget_blocked {
        outside
            .goal_check(&cwd, &session, cx.clock.now())
            .await
            .map(|check| {
                let title = check.title;
                (
                    Dream {
                        line: format!("Which verifier check would settle “{title}”?"),
                        title: format!("Check “{title}”"),
                        text: format!(
                            "The shared goal “{title}” has no matching verifier receipt."
                        ),
                    },
                    check.goal,
                )
            })
    } else {
        None
    };
    // This session's own dreams, from the log: the seen list is one of 50 for every session.
    let before = match outside.dream_log().await {
        Some(log) if local.is_some() || suggested.is_some() => again::before_in(&log, &session),
        _ => Vec::new(),
    };
    let local = local.filter(|(g, _)| !again::repeats(g, &seen, &known, &before));
    let (found, goal_ref) = match local {
        Some((dream, reference)) => (Some(dream), Some(reference)),
        None => (suggested, None),
    };
    // Its receipts are checked first: one that is not there is no new evidence.
    let found = match found {
        Some(found) => {
            let cited = cited_commits(&found.text);
            let missing = outside.missing_commits(&cwd, &cited).await;
            let marked = mark_receipts(&found.text, &brief, &session, &missing);
            Some((found, marked))
        }
        None => None,
    };
    let repeat = found.as_ref().is_some_and(|(found, marked)| {
        let found = Dream {
            text: marked.clone(),
            ..found.clone()
        };
        again::repeats(&found, &seen, &known, &before)
    });
    let (found, text) = found.unzip();
    // Another way to what your last three prompts decided, or a reason that is only a line older
    // than 30 days: dropped, whatever else it says.
    let decided = match &found {
        Some(found) if !repeat => offers_another_way(found, &asked),
        _ => None,
    };
    let stale = found
        .as_ref()
        .is_some_and(|found| !repeat && decided.is_none() && leans_on_old(found, &brief, &session));
    let Some(found) = found.filter(|_| !repeat && decided.is_none() && !stale) else {
        let change = ours(
            opening.clone(),
            Box::new(move |current| {
                if budget_blocked {
                    return soonish(agent, base)(current);
                }
                let current = Chapter {
                    looks: current.looks + 1.,
                    ..current
                };
                spreadout(agent, base, usual)(current)
            }),
        );
        let chapter = own_chapter(change).await?;
        let outcome = if repeat {
            "repeat"
        } else if decided.is_some() {
            "decided"
        } else if stale {
            "stale"
        } else {
            "none"
        };
        let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
        extra.extend(thread_record);
        for key in ["confusing_claude", "should_be"] {
            extra.insert(key.into(), sections[key].clone());
        }
        if sections["same_page"].is_object() {
            extra.insert("same_page".into(), sections["same_page"].clone());
        }
        if let Some(name) = &session_name {
            extra.insert("session_name".into(), json!(name));
        }
        if let Some(against) = &decided {
            extra.insert("against".into(), json!(against));
        }
        return look_came_to(
            cx,
            tenure,
            outcome,
            &chapter,
            base,
            used,
            spent.as_ref(),
            extra,
        )
        .await;
    };
    let text = text.unwrap_or_default();
    let at = cx.clock.now();
    let mut note = note_of(cx, &found, &text, at, tokens_of(&dream_reply["usage"]));
    if let Some(reference) = &goal_ref {
        note["goal_ref"] = json!(reference);
    }
    if !tenure.owns().await {
        return Ok(());
    }
    let is_shown = show_owned(cx, &note, "Dream", tenure).await?;
    if !held() {
        return Ok(());
    }
    let more_dreams = |current: PaceRow| PaceRow {
        dreams: current.dreams + 1.,
        ..current
    };
    pace = change_pace(cx, more_dreams, Some(&held)).await?;
    let change = ours(
        opening.clone(),
        Box::new(move |current| {
            let current = Chapter {
                looks: current.looks + 1.,
                shown: current.shown + f64::from(u8::from(is_shown)),
                ..current
            };
            spreadout(agent, base, usual)(current)
        }),
    );
    let chapter = own_chapter(change).await?;
    if !is_shown {
        if reading.is_some() {
            let mut extra = more(cx, &pace, last_step, began, &reason, trigger);
            extra.extend(thread_record);
            if let Some(name) = &session_name {
                extra.insert("session_name".into(), json!(name));
            }
            return look_came_to(
                cx,
                tenure,
                "busy",
                &chapter,
                base,
                used,
                spent.as_ref(),
                extra,
            )
            .await;
        }
        return Ok(());
    }
    if !tenure.owns().await {
        return Ok(());
    }
    remember_owned(
        cx,
        "seenDreams",
        &seen_entry(&found.line, Some(&found.title)),
        tenure,
    )
    .await?;
    if !held() {
        return Ok(());
    }
    let mut record = Map::new();
    let mut put = |name: &str, value: Value| record.insert(name.to_string(), value);
    put("kind", json!("dream"));
    put("id", note["id"].clone());
    put("at", int(at / 1000.));
    put("session", json!(session));
    put("line", json!(note["line"]));
    put("title", json!(note["title"]));
    put("text", json!(note["text"]));
    if let Some(reference) = goal_ref {
        put("goal_ref", json!(reference));
    }
    put("tokens", int(used));
    for key in ["confusing_claude", "should_be"] {
        put(key, sections[key].clone());
    }
    if sections["same_page"].is_object() {
        put("same_page", sections["same_page"].clone());
    }
    if let Some(name) = &session_name {
        put("session_name", json!(name));
    }
    put("outcome", json!("dream"));
    put("every", int((chapter.due - base).max(0.)));
    put("left", int(dreams_left(&chapter)));
    put("of", int(allowance(&chapter)));
    for (name, value) in more(cx, &pace, last_step, began, &reason, trigger) {
        put(&name, value);
    }
    for (name, value) in thread_record {
        put(&name, value);
    }
    for (name, value) in spent_fields(spent.as_ref()) {
        put(&name, value);
    }
    // Which side of a trial of its rules it came from. No message to an agent says so.
    if let Some(side) = learned.given.side {
        put("rules", json!(side));
    }
    // What the dreamer read: with the answer that settles this dream, one labelled example.
    put("brief", json!(brief));
    if !tenure.owns().await {
        return Ok(());
    }
    (outside.keep())(cwd, Value::Object(record)).await;
    // The TypeScript refreshed the pane's data here (`void refresh`); the pane reads its own
    // files and the engine has no copy of that data to refresh.
    Ok(())
}

async fn keep_reply(cx: &Ctx, reader: &str, reply: &Value) {
    out(cx)
        .raw_reply(json!({"at":int(cx.clock.now()/1000.),"session":cx.sid,
        "reader":reader,"text":reply["text"],"reason":reply["reason"]}))
        .await;
}

fn note_of(cx: &Ctx, found: &Dream, text: &str, at: f64, tokens: f64) -> Value {
    json!({
        "id": dream_id(&found.line, at),
        "kind": "dream",
        "file": "",
        "line": found.line,
        "title": found.title,
        "text": text,
        "sketch": [],
        "symbol": null,
        "oid": null,
        "conversation": cx.sid,
        "at": int(at),
        "tokens": int(tokens),
    })
}

async fn session_model(cx: &Ctx) -> Option<String> {
    match cx.host.call("session.model", vec![]).await {
        Ok(Value::String(model)) => Some(model),
        _ => None,
    }
}

/// Whether a note is up: one at a time, so a look would not be seen.
fn is_busy(cx: &Ctx) -> bool {
    let view = cx.store.get(&cx.sid, "view").ok().flatten();
    view.is_some_and(|view| !view.is_null() && view["kind"] != "asked")
}

/// Shows a note unless another is up; true when it was shown. A look that no longer holds the
/// lease shows nothing.
async fn show_owned(cx: &Ctx, note: &Value, tag: &str, tenure: &Tenure) -> Result<bool> {
    let shown_at = cx.clock.now();
    if !tenure.owns().await {
        return Ok(false);
    }
    let mut is_shown = false;
    state::update(cx, "view", |current| {
        // One note at a time.
        if !tenure.held() || current.as_ref().is_some_and(|view| view["kind"] != "asked") {
            return current;
        }
        is_shown = true;
        Some(
            json!({ "kind": "offer", "note": note, "tag": tag, "shownAt": int(shown_at),
            "promptsSurvived": 0 }),
        )
    })?;
    if is_shown && tenure.held() {
        answered(cx, note, "shown", false, Some(tenure)).await?;
    }
    Ok(is_shown)
}

/// Add `value` to the machine's list `key` unless it is there, if the lease is still this copy's.
async fn remember_owned(cx: &Ctx, key: &str, value: &str, tenure: &Tenure) -> Result<()> {
    if strings(cx, MACHINE, key).iter().any(|item| item == value) {
        return Ok(());
    }
    if tenure.owns().await {
        state::remember(cx, key, value, SEEN_KEPT)?;
    }
    Ok(())
}
