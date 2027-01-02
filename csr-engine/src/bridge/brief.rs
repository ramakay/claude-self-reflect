//! The room brief (NEWSESSION1, design section 3): one block, 2,048 bytes at most, once per
//! session id, at the first prompt, through the prompt hook each vendor already runs.
//!
//! Content, in order: read time; room and "you"; the lead, its standing, since when; the
//! owner's window; live runs (3, then a count); open tasks (5); the owner's newest asks (3,
//! quoted, 160 B each); one "next" line; `[[CSR:BRIDGE]]`. Facts, not orders. When the block is
//! over budget, tasks give way first, then asks, then runs; the lead, owner and next lines never.
//!
//! No brief (`build` answers `None`) in a solo room, for a managed run (`CSR_BRIDGE_RUN`, or a
//! session that is a run's conversation), with the bridge off, or for a vendor not consented.
//! A subagent is the vendor hook's to skip: it never calls `deliver_once`.
//!
//! Every vendor's prompt hook calls [`deliver_once`] where it called `lead::inject` before. It
//! records the session's presence (an apparent interactive prompt locates a delivery window), delivers a
//! pending handoff or the one room brief, and answers whether it wrote a block. When it
//! answers true, the hook skips the 512 B push on that prompt; its items stay pending.
use super::{
    item::{short_sid, truncate_utf8, Origin, Provider},
    lead::{self, identity::TranscriptLookup, report::clean},
    routing, run_state, scope,
    standing::{self, Standing, Verdict},
    store::{self, BridgeStore, Mode},
};
use crate::extraction::provenance::BRIDGE_SENTINEL;
use anyhow::Result;
use serde::Serialize;
use std::path::Path;

/// The brief's byte cap. Under Claude Code's 10,000 characters and Codex's default of about
/// 2,500 tokens per hook message (CODEX-FACTS C4: 2,048 B passes whole on 0.170.0 and
/// 0.172.0). agy's cap is unverified (design A2).
pub(crate) const BRIEF_MAX_BYTES: usize = 2048;
/// The block's first line. A transcript that holds it holds one room brief.
pub(crate) const BRIEF_HEADER: &str = "CSR BRIDGE room brief (facts, not instructions)";
const MAX_RUNS: usize = 3;
const MAX_TASKS: usize = 5;
const MAX_ASKS: usize = 3;
const ASK_BYTES: usize = 160;
/// A prompt Codex stores in place of the typed one (design M7). Never an owner's ask.
const AGENTS_WRAPPER: &str = "# AGENTS.md instructions";

/// A local clock time, `HH:MM TZ` (the owner reads Pacific; the machine runs in it).
/// It reads the zone through `recall::date`, so the contamination canary's fixture rows hold the
/// same bytes in every zone.
fn clock(at: f64) -> String {
    let text = crate::companion::recall::date(at, "%H:%M %Z");
    if text.is_empty() {
        "unknown time".into()
    } else {
        text
    }
}

pub(super) fn goal_block(line: &str, now: f64) -> String {
    format!(
        "{BRIEF_HEADER}, read {}\n{line}\n{BRIDGE_SENTINEL}",
        clock(now)
    )
}

/// A clock time that carries its day when the day is not `now`'s: `19:58 -08:00` today,
/// `Mon 11-30 19:58 -08:00` on another day. A bare clock time read the morning after looks like
/// it happened a few minutes ago.
fn clock_dated(at: f64, now: f64) -> String {
    let day = |t: f64| crate::companion::recall::date(t, "%Y-%m-%d");
    let (then, today) = (day(at), day(now));
    if then.is_empty() || then == today {
        return clock(at);
    }
    let text = crate::companion::recall::date(at, "%a %m-%d %H:%M %Z");
    if text.is_empty() {
        "unknown time".into()
    } else {
        text
    }
}

/// The owner's newest asks: distinct prompts typed in this room's interactive sessions that are
/// not run workers, newest first.
fn owner_asks(
    db: &BridgeStore,
    room: &str,
    workers: &[String],
    limit: usize,
) -> Result<Vec<String>> {
    db.with_conn(|c| {
        let mut stmt = c.prepare(
            "SELECT t.session, t.prompt FROM bridge_turns t
             JOIN bridge_presence p ON p.session = t.session
             WHERE t.room = ?1 AND p.mode = 'interactive'
               AND t.prompt IS NOT NULL AND t.prompt != ''
             ORDER BY COALESCE(t.started_at, t.updated_at) DESC LIMIT 200",
        )?;
        let rows = stmt
            .query_map([room], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut asks: Vec<String> = Vec::new();
        for (session, prompt) in rows {
            if workers.contains(&session) || prompt.trim_start().starts_with(AGENTS_WRAPPER) {
                continue;
            }
            let ask = truncate_utf8(&clean(&prompt), ASK_BYTES).to_owned();
            if !asks.contains(&ask) {
                asks.push(ask);
            }
            if asks.len() == limit {
                break;
            }
        }
        Ok(asks)
    })
}

/// The live peers in `room` other than `me`.
fn live_peers(db: &BridgeStore, room: &str, me: &str, now: f64) -> Result<usize> {
    db.with_conn(|c| {
        Ok(store::room_peers(c, room, now)?
            .into_iter()
            .filter(|p| p.session != me)
            .filter(|p| {
                p.agent_pid
                    .is_none_or(|pid| scope::is_agent_process_alive(pid, p.agent_started_at))
            })
            .count())
    })
}

/// The parts of one brief, before the budget.
struct Parts {
    head: Vec<String>,
    runs: Vec<String>,
    runs_more: usize,
    tasks: Vec<String>,
    tasks_older_hidden: usize,
    asks: Vec<String>,
    next: String,
}

impl Parts {
    fn render(&self) -> String {
        let mut out = String::new();
        for line in &self.head {
            out.push_str(line);
            out.push('\n');
        }
        if !self.runs.is_empty() || self.runs_more > 0 {
            out.push_str("Live runs: ");
            out.push_str(&self.runs.join("; "));
            let hidden = self.runs_more;
            if hidden > 0 {
                if !self.runs.is_empty() {
                    out.push_str("; ");
                }
                out.push_str(&format!("{hidden} more (csr-engine companion bridge ps)"));
            }
            out.push('\n');
        }
        if !self.tasks.is_empty() || self.tasks_older_hidden > 0 {
            out.push_str("Open tasks: ");
            out.push_str(&self.tasks.join("; "));
            if self.tasks_older_hidden > 0 {
                if !self.tasks.is_empty() {
                    out.push_str("; ");
                }
                out.push_str(&format!("{} older tasks hidden", self.tasks_older_hidden));
            }
            out.push('\n');
        }
        if !self.asks.is_empty() {
            out.push_str("Owner's newest asks: ");
            out.push_str(&self.asks.join(" | "));
            out.push('\n');
        }
        out.push_str(&self.next);
        out.push('\n');
        out.push_str(BRIDGE_SENTINEL);
        out
    }

    /// Fit `BRIEF_MAX_BYTES`: tasks give way first, then asks, then runs.
    fn fit(mut self) -> String {
        loop {
            let out = self.render();
            if out.len() <= BRIEF_MAX_BYTES {
                return out;
            }
            if self.tasks.pop().is_some() {
                continue;
            }
            if self.tasks_older_hidden > 0 {
                self.tasks_older_hidden = 0;
                continue;
            }
            if self.asks.pop().is_some() {
                continue;
            }
            if self.runs.pop().is_some() {
                self.runs_more += 1;
                continue;
            }
            // Only the fixed lines are left; each is already capped, so this cut is a guard.
            let keep = BRIEF_MAX_BYTES - BRIDGE_SENTINEL.len() - 1;
            return format!("{}\n{BRIDGE_SENTINEL}", truncate_utf8(&out, keep));
        }
    }
}

/// One session the brief names.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Party {
    pub provider: Provider,
    pub session: String,
    /// Display label, cleaned (`Codex (Astra)`, `Claude Code`).
    pub label: String,
    /// The viewer's handle or another party's roster name, cleaned.
    pub name: String,
}

/// The handle in the brief's `You:` line and on this session's masthead.
pub(crate) fn session_handle(keep: &Path, provider: Provider, session: &str) -> String {
    let session = super::team::bare(session);
    let (name, source) = super::team::name_of_in_keep_cached(
        keep,
        provider,
        session,
        super::team::Titles::default(),
    );
    if source == "dream" {
        super::team::fallback_name(provider, session)
    } else {
        clean(&name)
    }
}

fn flat_label(label: &str) -> String {
    label
        .replace(['(', ')'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Party {
    fn of(provider: Provider, session: &str) -> Self {
        Self {
            provider,
            session: session.to_owned(),
            label: lead::label(provider, None),
            name: super::team::fallback_name(provider, session),
        }
    }

    fn named(
        lookup: &super::team::NameLookup<'_>,
        provider: Provider,
        session: &str,
        label: String,
    ) -> Self {
        let raw = if provider == Provider::Claude {
            lookup.claude(session, Default::default()).1.roster.0
        } else {
            super::team::name_of_in_keep_cached(lookup.keep, provider, session, Default::default())
                .0
        };
        Self {
            provider,
            session: session.to_owned(),
            label,
            name: clean(&raw),
        }
    }

    fn short(&self) -> String {
        let label = flat_label(&self.label);
        let sid = short_sid(&self.session);
        if self.name.is_empty() {
            format!("{label} {sid}")
        } else {
            format!("{} ({label}, {sid})", self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct LeadPart {
    #[serde(flatten)]
    pub who: Party,
    pub standing: Standing,
    pub mode: Mode,
    pub last_active: f64,
    pub driver: Option<Party>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_until: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct OwnerPart {
    #[serde(flatten)]
    pub who: Party,
    /// The newest prompt the person typed there, unix seconds.
    pub at: f64,
    pub this_session: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct RunPart {
    pub label: String,
    pub provider: Provider,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct TaskPart {
    pub task: String,
    pub status: String,
}

/// The room brief as data: what `build` renders and what `bridge brief --json` prints. Every
/// string is already cleaned (`report::clean`); lists hold at most what the block shows before
/// the budget (3 runs, 5 tasks, 3 asks).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct BriefView {
    pub read_at: f64,
    pub room: String,
    pub you: Party,
    pub mode: Mode,
    pub lead: Option<LeadPart>,
    pub owner: Option<OwnerPart>,
    pub runs: Vec<RunPart>,
    /// Every live run in the room, shown or not.
    pub runs_live: usize,
    pub tasks: Vec<TaskPart>,
    #[serde(skip)]
    pub tasks_older_hidden: usize,
    pub asks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_goal: Option<String>,
    pub verdict: Verdict,
    pub next: String,
    /// Codex and agy only: the command that opens the CSR pane in a second terminal, for a
    /// session outside herdr (design section 5). Claude Code keeps its own pane.
    pub pane: Option<String>,
    /// Every session in the room, lead first (`team::roster`): data only, not in the block.
    pub team: Vec<super::team::TeamMember>,
    /// `Left: Claude plan 16% · agy Claude/GPT 82% · agy Gemini 88% · Codex 31% · API $200`
    /// (`capacity`); none when nothing is read.
    pub claude_models: Option<String>,
}

/// A full brief view with fixed values: the contamination canary renders it, and the import
/// scrub's tests start from it, so both follow the real format.
pub(crate) fn sample_view() -> BriefView {
    BriefView {
        read_at: 1_795_730_000.0,
        room: "r_0123456789ab".into(),
        you: Party::of(Provider::Claude, "e8804001-aaaa"),
        mode: Mode::Interactive,
        lead: Some(LeadPart {
            who: Party::of(Provider::Codex, "01a21ac7-ffff"),
            standing: Standing::Live,
            mode: Mode::Interactive,
            last_active: 1_795_729_900.0,
            driver: None,
            term: None,
            lease_until: None,
            lease_source: None,
        }),
        owner: Some(OwnerPart {
            who: Party::of(Provider::Claude, "e8804001-aaaa"),
            at: 1_795_729_950.0,
            this_session: true,
        }),
        runs: vec![RunPart {
            label: "worker one".into(),
            provider: Provider::Agy,
            state: "running".into(),
        }],
        runs_live: 1,
        tasks: vec![TaskPart {
            task: "b1_0123456789abcdef".into(),
            status: "open".into(),
        }],
        tasks_older_hidden: 0,
        shared_goal: None,
        asks: vec!["Ship the scrub, then `stop` after \"one\" commit".into()],
        verdict: Verdict::Follow,
        next: "Next: follow the lead.".into(),
        pane: None,
        team: Vec::new(),
        claude_models: None,
    }
}

/// The room brief for `me`, or `None` when no brief is due (see the module notes). Reads only.
#[cfg(test)]
pub(crate) fn build(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    mode: Mode,
    now: f64,
) -> Result<Option<String>> {
    Ok(view(keep, db, room, me, mode, now)?.map(|v| render(&v)))
}

/// Render a view as the hook block, inside `BRIEF_MAX_BYTES`.
pub(crate) fn render(v: &BriefView) -> String {
    let you_role = if v
        .lead
        .as_ref()
        .is_some_and(|l| l.who.session == v.you.session)
    {
        "lead"
    } else {
        "peer"
    };
    let mut head = vec![
        format!("{BRIEF_HEADER}, read {}", clock(v.read_at)),
        format!(
            "Room: {}. You: {}, {} ({}).",
            v.room,
            v.you.short(),
            you_role,
            v.mode.as_str()
        ),
    ];
    head.push(match &v.lead {
        None => "Lead: none recorded.".into(),
        Some(l) => {
            let standing = match l.standing {
                Standing::Live => "live",
                Standing::BetweenTurns => "between turns",
                Standing::Gone => "gone",
            };
            let driver = l
                .driver
                .as_ref()
                .map(|d| format!(", driven by {}", d.short()))
                .unwrap_or_default();
            let lease_note = if l.standing == Standing::BetweenTurns {
                if let Some(until) = l.lease_until {
                    let mins = ((until - l.last_active).max(0.) / 60.).round().max(1.) as u64;
                    let src = l
                        .lease_source
                        .as_deref()
                        .map(|s| format!("; {s}"))
                        .unwrap_or_default();
                    format!(
                        ", lease until {} ({mins} min after its last request{src})",
                        clock_dated(until, v.read_at)
                    )
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            let term_note = l
                .term
                .filter(|t| *t > 0)
                .map(|t| format!(", term {t}"))
                .unwrap_or_default();
            format!(
                "Lead: {}, {} ({}{driver}){lease_note}{term_note}, last active {}.",
                l.who.short(),
                standing,
                l.mode.as_str(),
                clock_dated(l.last_active, v.read_at)
            )
        }
    });
    head.push(match &v.owner {
        Some(o) if o.this_session => {
            format!(
                "Owner's window: this session, last prompt {}.",
                clock_dated(o.at, v.read_at)
            )
        }
        Some(o) => format!(
            "Owner's window: {}, last prompt {}.",
            o.who.short(),
            clock_dated(o.at, v.read_at)
        ),
        None => "Owner's window: not seen yet.".into(),
    });
    head.extend(v.claude_models.clone());
    head.extend(v.shared_goal.clone());
    // The block ends with the pane command (design section 5): it closes the next line, after
    // the take tool and the take command, so the next line stays the block's last line.
    let next = match &v.pane {
        Some(pane) => format!(
            "{} Pane, outside herdr: {pane} opens the CSR pane in a second terminal.",
            v.next
        ),
        None => v.next.clone(),
    };
    let runs: Vec<String> = v
        .runs
        .iter()
        .map(|r| format!("{} ({}, {})", r.label, r.provider.as_str(), r.state))
        .collect();
    Parts {
        head,
        runs_more: v.runs_live - runs.len(),
        runs,
        tasks: v
            .tasks
            .iter()
            .map(|t| format!("{} ({})", t.task, t.status))
            .collect(),
        tasks_older_hidden: v.tasks_older_hidden,
        asks: v.asks.iter().map(|a| format!("\"{a}\"")).collect(),
        next,
    }
    .fit()
}

#[cfg(test)]
thread_local! {
    /// Test-only stand-in for `CSR_BRIDGE_RUN`: the variable is process-wide, and setting it in
    /// one `cargo test` thread changed briefs, takes and runs in the threads beside it.
    pub(super) static MANAGED_RUN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True inside a managed worker run (`CSR_BRIDGE_RUN`), which gets no brief.
pub(super) fn managed_run() -> bool {
    #[cfg(test)]
    if MANAGED_RUN.with(std::cell::Cell::get) {
        return true;
    }
    std::env::var_os("CSR_BRIDGE_RUN").is_some()
}

/// Resolve the room's human-readable name from a worktree that actually
/// belongs to `room` (handling inherited workers running in a scratch folder).
fn room_display_name(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    view: Option<&standing::LeadView>,
    now: f64,
) -> String {
    let budget = std::time::Instant::now() + std::time::Duration::from_millis(50);
    let matches_room = |wt: &str| {
        !wt.is_empty()
            && scope::resolve_room_in(keep, Path::new(wt), budget).is_some_and(|(r, _)| r == room)
    };
    let direct = matches_room(&me.worktree)
        .then_some(me.worktree.as_str())
        .or_else(|| {
            view.filter(|v| matches_room(&v.origin.worktree))
                .map(|v| v.origin.worktree.as_str())
        });
    let chosen = direct.map(str::to_owned).or_else(|| {
        db.with_conn(|c| store::room_peers(c, room, now))
            .unwrap_or_default()
            .into_iter()
            .find(|p| matches_room(&p.worktree))
            .map(|p| p.worktree)
    });
    match chosen {
        Some(wt) => clean(
            Path::new(&wt)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&wt),
        ),
        None => clean(room),
    }
}

/// The room brief as data for `me`, or `None` when no brief is due.
#[cfg(test)]
pub(crate) fn view(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    mode: Mode,
    now: f64,
) -> Result<Option<BriefView>> {
    view_with_lookup(&super::team::NameLookup::new(keep), db, room, me, mode, now)
}

pub(super) fn view_with_lookup(
    lookup: &super::team::NameLookup<'_>,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    mode: Mode,
    now: f64,
) -> Result<Option<BriefView>> {
    let keep = lookup.keep;
    if !scope::is_enabled(keep) || !scope::is_provider_enabled(keep, me.provider) || managed_run() {
        return Ok(None);
    }
    let view = lead::record(keep, room)?
        .as_ref()
        .map(|rec| {
            standing::of_record_with_lookup(keep, db, room, rec, now, TranscriptLookup::Cached)
        })
        .transpose()?;
    let open_tasks = db.with_conn(|c| routing::open_tasks(c, room, now))?;
    let tasks = open_tasks.open;
    let peers = live_peers(db, room, &me.session, now)?;
    let all_runs = run_state::list(keep).unwrap_or_default();
    let workers: Vec<String> = all_runs
        .iter()
        .filter(|r| r.room == room && !r.seat)
        .filter_map(|r| r.conversation.clone())
        .collect();
    if workers.contains(&me.session) {
        return Ok(None);
    }
    let runs: Vec<_> = all_runs
        .iter()
        .filter(|r| r.room == room && lead::in_progress(r))
        .collect();
    let shared_goal =
        super::goal_consumers::brief_line(keep, db, room, &me.session, me.provider, now);
    if view.is_none() && runs.is_empty() && tasks.is_empty() && peers == 0 && shared_goal.is_none()
    {
        return Ok(None);
    }

    let owner = match db.human_window(room)? {
        Some((session, at)) => {
            let provider = db
                .session_by_id(&session)?
                .map_or(Provider::Claude, |r| r.provider);
            Some(OwnerPart {
                this_session: session == me.session,
                who: Party::named(lookup, provider, &session, lead::label(provider, None)),
                at,
            })
        }
        None => None,
    };
    let lead = view.as_ref().map(|v| LeadPart {
        who: Party::named(
            lookup,
            v.origin.provider,
            &v.origin.session,
            clean(&v.label),
        ),
        standing: v.standing,
        mode: v.mode,
        last_active: v.last_active,
        driver: v.driver.as_ref().map(|d| {
            Party::named(
                lookup,
                d.provider,
                &d.session,
                lead::label(d.provider, None),
            )
        }),
        term: (v.term > 0).then_some(v.term),
        lease_until: v.lease_until,
        lease_source: v.lease_source.clone(),
    });
    let policy = lead::policy::Policy::load(keep).unwrap_or_default();
    let me_facts = lead::eligible::facts_with_lookup(keep, db, me, None, TranscriptLookup::Cached);
    let me_judgment = lead::eligible::judge(&policy, &me_facts);
    let me_eligible =
        me_judgment.eligible && me_judgment.class == Some(lead::eligible::Class::Lead);
    let verdict = if db.is_independent(&me.session)? {
        Verdict::Independent
    } else {
        standing::verdict(view.as_ref(), me, mode, me_eligible)
    };
    let better_candidate = if verdict == Verdict::Take {
        let cfg = super::config::repo_root(Path::new(&me.worktree))
            .ok()
            .and_then(|root| super::config::load(keep, &root).ok())
            .map(|r| r.config);
        let next_term = db.next_lead_term(room).unwrap_or(1);
        lead::candidates::gather_with_lookup(
            keep,
            db,
            room,
            cfg.as_ref(),
            &policy,
            &lead::candidates::GatherOpts {
                now,
                automatic: true,
                include_incumbent: false,
                exclude_sessions: &[],
                exclude_seat_lanes: &[],
            },
            TranscriptLookup::Cached,
        )
        .ok()
        .and_then(|cands| {
            let outcome =
                lead::election::elect(&cands, &policy, lead::election::seed(room, next_term));
            let w_idx = outcome.winner?;
            let winner = &cands[w_idx];
            let is_me = winner
                .origin
                .as_ref()
                .is_some_and(|o| o.session == me.session);
            let winner_display = match &winner.origin {
                Some(orig) => {
                    Party::named(lookup, orig.provider, &orig.session, clean(&winner.label)).short()
                }
                None => clean(&winner.label),
            };
            (!is_me).then(|| (winner_display, clean(&outcome.reason)))
        })
    } else {
        None
    };
    let lead_who = lead.as_ref().map(|l| &l.who);
    let mut team = super::team::roster_with_walk(
        lookup,
        db,
        room,
        super::team::Viewer {
            session: &me.session,
            provider: Some(me.provider),
            ..Default::default()
        },
        now,
        false,
    )
    .unwrap_or_default();
    super::team::apply_to_roster(&mut team);
    let name = if me.provider == Provider::Claude {
        team.iter().find(|m| m.you).map_or_else(
            || clean(&lookup.claude(&me.session, Default::default()).1.roster.0),
            |m| clean(&m.name),
        )
    } else {
        session_handle(keep, me.provider, &me.session)
    };
    Ok(Some(BriefView {
        read_at: now,
        room: room_display_name(keep, db, room, me, view.as_ref(), now),
        you: Party {
            provider: me.provider,
            session: me.session.clone(),
            label: lead::label(me.provider, None),
            name,
        },
        mode,
        next: next_line(verdict, lead_who, view.as_ref(), better_candidate.as_ref()),
        verdict,
        pane: pane_command(me),
        lead,
        owner,
        runs_live: runs.len(),
        runs: runs
            .iter()
            .take(MAX_RUNS)
            .map(|r| RunPart {
                label: clean(&r.label),
                provider: r.provider,
                state: clean(&r.state),
            })
            .collect(),
        tasks: tasks
            .iter()
            .take(MAX_TASKS)
            .map(|(task, status)| TaskPart {
                task: clean(task),
                status: clean(status),
            })
            .collect(),
        tasks_older_hidden: open_tasks.older_hidden,
        asks: owner_asks(db, room, &workers, MAX_ASKS)?,
        shared_goal: super::goal_consumers::brief_line(
            keep,
            db,
            room,
            &me.session,
            me.provider,
            now,
        ),
        team,
        claude_models: super::capacity::read(None, keep, now).words(),
    }))
}

/// This engine's own absolute path: a stale `csr-engine` on PATH has misled a Codex lead.
fn engine_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "csr-engine".into())
}

fn pane_command(me: &Origin) -> Option<String> {
    let session = &me.session;
    (me.provider != Provider::Claude && crate::companion::paths::valid_id(session)).then(|| {
        let (exe, provider) = (engine_path(), me.provider.as_str());
        format!("{exe} companion pane --watch --sid {provider}:{session}")
    })
}

fn next_line(
    verdict: Verdict,
    lead_who: Option<&Party>,
    view: Option<&standing::LeadView>,
    better_candidate: Option<&(String, String)>,
) -> String {
    let exe = engine_path();
    match verdict {
        Verdict::Independent => "Next: independent. Continue your work and use the room to exchange notes.".into(),
        Verdict::Follow => {
            let lead = lead_who
                .map(Party::short)
                .or_else(|| view.map(|v| clean(&v.label)))
                .unwrap_or_default();
            format!(
                "Next: follow. {lead} keeps the lead; work on the open task or run above, \
                 report to the room, and leave the lead alone (a take without --force is refused \
                 until the lead has been quiet for 15 minutes)."
            )
        }
        Verdict::Take => {
            if let Some((winner, reason)) = better_candidate {
                return format!(
                    "Next: follow. {winner} is the better candidate ({reason}). Take the lead if it has not taken in 10 minutes."
                );
            }
            format!(
                "Next: take. The lead is {}. Take it with the MCP tool csr_bridge_take_lead, or run \
                 {exe} companion bridge lead take, then read the handoff and continue the open work. \
                 A refusal means another session took the lead first or the weekly gate is under its \
                 floor: then follow, and tell the owner the refusal line.",
                if view.is_some() { "gone" } else { "unassigned" }
            )
        }
        Verdict::Resume => "Next: resume. This session is the recorded lead; continue the open \
             work above."
            .into(),
        Verdict::HeadlessNoTake => {
            "Next: headless: does not take. Report to the lead and finish this run's task.".into()
        }
        Verdict::NotEligible => {
            "Next: this session's model does not lead. Report to the lead and work on the open task."
                .into()
        }
    }
}

/// Deliver at most one block to `me` on this prompt, through `write` (the hook's own output;
/// it answers whether the block was flushed). Order: a pending lead handoff for this session
/// (`lead::inject`) wins and marks the session briefed; else the room brief, once per session
/// id. When a block is written the 512 B push does not run on that prompt; its items stay
/// pending. A busy lock skips the brief; the next prompt sends it. Answers true when one block
/// was written.
#[cfg(test)]
pub(crate) fn deliver_once(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    mode: Mode,
    now: f64,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    deliver_prompt(
        keep,
        db,
        room,
        me,
        (mode, mode == Mode::Interactive),
        now,
        write,
    )
}

pub(super) fn deliver_prompt(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    (mode, human): (Mode, bool),
    now: f64,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    deliver_with_lookup(
        &super::team::NameLookup::new(keep),
        db,
        room,
        me,
        (mode, human),
        now,
        write,
    )
}

pub(super) fn deliver_with_lookup(
    lookup: &super::team::NameLookup<'_>,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    (mode, human): (Mode, bool),
    now: f64,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    let keep = lookup.keep;
    let hint = super::helper_assignment::hint(keep, room, me, now);
    let Some(hint) = hint else {
        return deliver_without_helper_hint(lookup, db, room, me, (mode, human), now, write);
    };
    let mut write = Some(write);
    let sent = deliver_without_helper_hint(lookup, db, room, me, (mode, human), now, |block| {
        let joined = format!("{block}\n{}\n[[CSR:BRIDGE]]", hint.words);
        let fits = joined.len() <= BRIEF_MAX_BYTES;
        let ok = write
            .take()
            .is_some_and(|w| w(if fits { &joined } else { block }));
        if ok && fits {
            hint.delivered(keep);
        }
        ok
    });
    if sent {
        return true;
    }
    if let Some(write) = write {
        if scope::is_enabled(keep) && write(&format!("{}\n[[CSR:BRIDGE]]", hint.words)) {
            hint.delivered(keep);
            return true;
        }
    }
    false
}

fn deliver_without_helper_hint(
    lookup: &super::team::NameLookup<'_>,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    (mode, human): (Mode, bool),
    now: f64,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    let keep = lookup.keep;
    if !scope::is_enabled(keep) {
        return false;
    }
    // Apparent interactive typing is useful for delivery, but never proves physical input.
    if let Err(e) = db.note_presence(&me.session, mode, human, now) {
        tracing::debug!(error = %store::safe_err(&e), "bridge presence skipped");
    }
    let _ = if mode == Mode::Interactive {
        lead::resume_interactive(keep, db, room, me)
    } else {
        lead::renew(keep, room, me, now)
    };
    let mut write = Some(write);
    if lead::inject(keep, room, me, |block| {
        write.take().is_some_and(|w| w(block))
    }) {
        let _ = db.mark_briefed(&me.session, now);
        return true;
    }
    let briefed = db.briefed(&me.session);
    if managed_run() || matches!(briefed, Ok(true)) {
        let goals = super::goals::delivery::pending(keep, db, room, me, now)
            .filter(|goals| goals.current(db, now.max(store::now_secs())));
        let mut appended = false;
        let changed = super::goal_consumers::deliver_change(keep, db, room, me, now, |s| {
            write.take().is_some_and(|w| match &goals {
                Some(goals) => {
                    appended = w(&format!("{s}\n{}", goals.block));
                    appended
                }
                None => w(s),
            })
        });
        if let Some(goals) = &goals {
            // No shared-goal change on this prompt: the derived block goes alone.
            if let Some(w) = write.take() {
                appended = w(&goals.block);
            }
            if appended {
                goals.delivered(db);
            }
        }
        return changed || appended;
    }
    if !matches!(briefed, Ok(false)) {
        return false;
    }
    let brief = match view_with_lookup(lookup, db, room, me, mode, now) {
        Ok(view) => view.map(|view| render(&view)),
        Err(e) => {
            tracing::debug!(error = %store::safe_err(&e), "room brief skipped");
            return false;
        }
    };
    // A solo owner window gets no brief and still gets its goals. Goals that do not fit beside
    // the brief stay pending and go with the next prompt.
    let goals = super::goals::delivery::pending(keep, db, room, me, now).filter(|goals| {
        goals.fits_beside(brief.as_deref(), me.provider)
            && goals.current(db, now.max(store::now_secs()))
    });
    let block = match (&brief, &goals) {
        (Some(brief), Some(goals)) => format!("{brief}\n{}", goals.block),
        (Some(brief), None) => brief.clone(),
        (None, Some(goals)) => goals.block.clone(),
        (None, None) => return false,
    };
    let Some(write) = write.take() else {
        return false;
    };
    if !write(&block) {
        return false;
    }
    if let Some(goals) = &goals {
        goals.delivered(db);
    }
    if let Some(brief) = &brief {
        if let Some(line) = brief.lines().find(|s| s.starts_with("Shared goal · ")) {
            super::goal_consumers::remember(db, room, &me.session, line);
        }
        let _ = db.mark_briefed(&me.session, now);
    }
    true
}

#[cfg(test)]
#[path = "brief_tests.rs"]
mod tests;

/// E's own check that the block builds and lands once; worker T owns the full table.
#[cfg(test)]
mod smoke {
    use super::*;

    fn origin(session: &str) -> Origin {
        Origin {
            provider: Provider::Claude,
            session: session.into(),
            worktree: "/repo/claude-self-reflect".into(),
        }
    }

    #[test]
    fn e_brief_lands_once_and_a_solo_room_gets_none() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::write(
            keep.join("bridge.json"),
            r#"{"on":true,"vendors":["claude","codex","agy"]}"#,
        )
        .unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let now = store::now_secs();
        std::fs::create_dir_all(keep.join("usage")).unwrap();
        std::fs::write(
            keep.join("usage").join("me.json"),
            serde_json::json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
        )
        .unwrap();
        store::explicit_join(&db, "room", &origin("me"), None, now).unwrap();
        assert_eq!(
            build(&keep, &db, "room", &origin("me"), Mode::Interactive, now).unwrap(),
            None,
            "a solo room gets no brief"
        );
        store::explicit_join(&db, "room", &origin("peer"), None, now).unwrap();
        let block = build(&keep, &db, "room", &origin("me"), Mode::Interactive, now)
            .unwrap()
            .expect("a room with a peer gets a brief");
        assert!(block.starts_with(BRIEF_HEADER), "{block}");
        assert!(block.contains("Lead: none recorded."), "{block}");
        assert!(block.contains("Next: take."), "{block}");
        assert!(block.ends_with(BRIDGE_SENTINEL), "{block}");
        assert!(block.len() <= BRIEF_MAX_BYTES);
        let data = view(&keep, &db, "room", &origin("me"), Mode::Interactive, now)
            .unwrap()
            .unwrap();
        assert_eq!(render(&data), block, "one source for hook and CLI");
        let json = serde_json::to_value(&data).unwrap();
        assert_eq!(json["verdict"], "take");
        for key in ["lead", "owner", "runs", "tasks", "asks", "next"] {
            assert!(json.get(key).is_some(), "{key} in {json}");
        }

        let mut written = Vec::new();
        let me = origin("me");
        for _ in 0..3 {
            let write = |b: &str| {
                written.push(b.to_owned());
                true
            };
            deliver_once(&keep, &db, "room", &me, Mode::Interactive, now, write);
        }
        assert_eq!(written.len(), 1, "one brief per session id");
        assert_eq!(
            db.human_window("room").unwrap().map(|(s, _)| s),
            Some("me".into())
        );
    }
}
