use super::{
    config, gates, item, loop_guard,
    run_state::{self as state, Run},
    schema::{Config, Deny, Lane, Model, Provider},
    scope, store,
};
use crate::companion::private;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use uuid::Uuid;

#[path = "architecture_approval.rs"]
mod architecture_approval;
pub(super) use architecture_approval::approve_architecture;
#[path = "rework.rs"]
mod rework;
#[path = "worker_routing.rs"]
mod worker_routing;

pub fn expand(s: &str, r: &Run) -> String {
    s.replace("{worktree}", &r.worktree.to_string_lossy())
        .replace(
            "{name}",
            r.worktree
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .as_ref(),
        )
        .replace("{run_dir}", &r.directory.to_string_lossy())
        .replace("{run}", &r.id)
        .replace("{lane}", &r.lane)
        .replace("{label}", &r.label)
        .replace("{lead_provider}", r.lead.provider.as_str())
        .replace("{lead_session}", &r.lead.session)
}
fn check_env(w: &Path, root: &Path) -> Result<()> {
    ensure!(
        w.starts_with(root),
        "agy workspace outside its worktree: {}",
        w.display()
    );
    for dir in w.ancestors() {
        ensure!(
            fs::symlink_metadata(dir.join(".env"))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "agy workdir refused: {}",
            dir.join(".env").display()
        );
        if dir == root {
            break;
        }
    }
    Ok(())
}
pub(crate) fn model(l: &Lane) -> Result<String> {
    let m = match &l.model {
        Model::Literal(s) => super::api_lane::literal_model(l, s),
        Model::Resolve { resolve } => {
            let v: Vec<_> = resolve
                .iter()
                .map(|a| a.replace("{effort}", l.effort.as_deref().unwrap_or("")))
                .collect();
            gates::output(Command::new(&v[0]).args(&v[1..]))?
        }
    };
    ensure!(
        !m.is_empty() && !m.starts_with('-') && !m.contains(char::is_whitespace),
        "invalid resolved model"
    );
    Ok(m)
}
fn unguarded(lane: &Lane) -> Result<bool> {
    if lane.provider != Provider::Codex {
        return Ok(false);
    }
    let home = dirs::home_dir().context("missing home for Codex hook check")?;
    let dir = crate::hooks::install_codex::codex_home(&home);
    let result = crate::hooks::install_codex::guard_trusted(&dir, &std::env::current_exe()?);
    if lane.allow_unguarded {
        return Ok(result.is_err());
    }
    result.context(
        "Codex PreToolUse guard unavailable: install the CSR bridge hook and trust it in Codex",
    )?;
    Ok(false)
}

/// Only ordinary plan workers are candidates for an unnamed launch. Codex lanes
/// must have a provably Sol model; unresolved models and paid/design lanes need
/// an explicit selection. Legacy bridge consent supported the old Sol default.
pub(super) fn helper_consented(keep: &Path, name: &str, lane: &Lane) -> bool {
    if !scope::is_enabled(keep) {
        return false;
    }
    let provider = super::fleet::schema_provider(&lane.provider);
    let consent = scope::consented_vendors(keep);
    let enabled = if consent.is_empty() {
        // An explicit empty list differs from a legacy switch with no vendor
        // field at all. Only the latter had the historical Sol default.
        let switch = crate::companion::paths::read_json(&keep.join(scope::SWITCH));
        switch.get("vendors").is_none() && name == "sol" && provider == item::Provider::Codex
    } else {
        consent.contains(&provider)
    };
    enabled && !super::api_lane::is_api(lane) && lane.job != Some(super::routing::Job::Lead)
}

pub(super) fn automatic_worker_allowed(keep: &Path, name: &str, lane: &Lane, model: &str) -> bool {
    helper_consented(keep, name, lane) && automatic_model_allowed(name, lane, model)
}

pub(super) fn automatic_model_allowed(name: &str, lane: &Lane, model: &str) -> bool {
    let provider = super::fleet::schema_provider(&lane.provider);
    if provider != item::Provider::Codex {
        return true;
    }
    !worker_routing::requires_architecture(provider, name, lane, model, false)
        && worker_routing::check_default(provider, lane, model, false).is_ok()
        && worker_routing::effort(provider, name, lane, model, false).is_ok()
}

pub(super) fn needs_owner_yes(name: &str, lane: &Lane, model: &str) -> bool {
    worker_routing::requires_architecture(
        super::fleet::schema_provider(&lane.provider),
        name,
        lane,
        model,
        false,
    )
}

pub(super) fn architecture_offer_allowed(
    keep: &Path,
    name: &str,
    lane: &Lane,
    model: &str,
) -> bool {
    helper_consented(keep, name, lane) && architecture_model_allowed(name, lane, model)
}

pub(super) fn architecture_model_allowed(name: &str, lane: &Lane, model: &str) -> bool {
    needs_owner_yes(name, lane, model)
        && worker_routing::check_architecture_lane(lane, model).is_ok()
}

pub fn create(
    keep: &Path,
    w: &Path,
    options: &super::run_cli::Start,
    new_tree: Option<(&Path, &str, &str)>,
) -> Result<Run> {
    ensure!(scope::is_enabled(keep), "enable the live bridge first");
    let worktree = w.to_path_buf();
    let source = new_tree.map_or(w, |(root, _, _)| root);
    let root = config::repo_root(source)?;
    let c = config::load(keep, &root)?.config;
    let (room, lead) = state::identity(source, keep, options.lead.as_deref())?;
    let auth = super::lead::require_current(keep, &room)?;
    let offer = super::routing::fresh_offer(
        keep,
        &c,
        &room,
        &lead.session,
        options.label.as_deref(),
        options.lane.as_deref(),
        store::now_secs(),
    );
    ensure!(
        options.lane.is_some() || !offer.as_ref().is_some_and(|c| c.needs_yes),
        "{}: select the named architecture helper explicitly and ask the owner first",
        architecture_approval::REFUSAL
    );
    let lane_name = options
        .lane
        .as_deref()
        .or_else(|| offer.as_ref().and_then(|choice| choice.lane.as_deref()))
        .context("no eligible worker lane; check Bridge routing, consent and gates")?;
    let l = c.lanes.get(lane_name).context("unknown lane")?;
    let is_seat = super::lead::seat::seat_enabled() && l.job == Some(super::routing::Job::Lead);
    let text = super::sanitize::scrub_bridge_text(&fs::read_to_string(&options.brief)?)?.0;
    let kit = &c.kits[&l.kit];
    let rules = fs::read_to_string(&kit.rules)?;
    let kickoff = fs::read_to_string(&kit.kickoff)?;
    let key = Uuid::new_v4().to_string();
    let id = state::run_id(&room, &lead, &key);
    let run_root = if l.provider == Provider::Agy {
        w
    } else {
        &root
    };
    let directory = run_root.join(".csr/bridge-runs").join(&id);
    ensure!(
        !run_root.join(".csr").is_symlink() && !run_root.join(".csr/bridge-runs").is_symlink(),
        "unsafe run root"
    );
    if l.provider == Provider::Agy && c.safety.agy_workdir_without_env {
        let top = if let Some((_, _, rev)) = new_tree {
            // Inspect what checkout would install without reading any file contents.
            for name in [".env", ".csr/.env", ".csr/bridge-runs/.env"] {
                ensure!(
                    state::git(source, &["ls-tree", rev, "--", name])?.is_empty(),
                    "agy workdir refused: {}",
                    w.join(name).display()
                );
            }
            for name in [".csr", ".csr/bridge-runs"] {
                let entry = state::git(source, &["ls-tree", rev, "--", name])?;
                ensure!(
                    entry.is_empty() || entry.starts_with("040000 tree "),
                    "unsafe run root"
                );
            }
            w.to_path_buf()
        } else {
            PathBuf::from(state::git(w, &["rev-parse", "--show-toplevel"])?)
        };
        check_env(&directory, &top)?;
    }
    let resolved_model = model(l)?;
    let provider = super::fleet::schema_provider(&l.provider);
    worker_routing::effort(provider, lane_name, l, &resolved_model, is_seat)?;
    let architecture =
        worker_routing::requires_architecture(provider, lane_name, l, &resolved_model, is_seat);
    if architecture {
        ensure!(
            options.lane.is_some() && new_tree.is_none() && options.rework_of.is_none(),
            "{}: request an explicit design lane and an existing worktree. Use Sol for rework.",
            architecture_approval::REFUSAL
        );
        worker_routing::check_architecture_lane(l, &resolved_model)
            .context(architecture_approval::REFUSAL)?;
    }
    if options.lane.is_none() {
        ensure!(
            automatic_worker_allowed(keep, lane_name, l, &resolved_model)
                && offer
                    .as_ref()
                    .and_then(|choice| choice.call)
                    .is_none_or(|call| super::routing::supports_call(
                        keep,
                        l,
                        &resolved_model,
                        call
                    )),
            "default worker requires an eligible, consented plan lane"
        );
        if provider == item::Provider::Codex {
            worker_routing::check_default(provider, l, &resolved_model, is_seat)?;
        }
    }
    let unguarded_lane = if architecture { false } else { unguarded(l)? };
    let rework_task = if let Some(prior) = options.rework_of.as_deref() {
        ensure!(!is_seat, "a lead seat cannot be rework");
        let task = rework::resolve(keep, &room, prior)?;
        rework::preflight(keep, &task, None)?;
        Some(task)
    } else {
        None
    };
    if is_seat {
        let policy = super::lead::policy::Policy::load(keep)?;
        let facts = super::lead::eligible::ModelFacts {
            model: Some(resolved_model.clone()),
            effort: l.effort.clone(),
            source: "lane config",
        };
        let judgment = super::lead::eligible::judge(&policy, &facts);
        ensure!(
            judgment.eligible && judgment.class == Some(super::lead::eligible::Class::Lead),
            "seat lane {} cannot lead: {}",
            lane_name,
            judgment.reason
        );
    }
    let lead_term = if is_seat {
        super::lead::next_room_term_from_keep(keep, &room)
    } else {
        auth.term
    };
    let r = Run {
        supervisor: None,
        id,
        lane: lane_name.to_owned(),
        label: super::sanitize::scrub_bridge_text(&super::api_lane::label(
            l,
            lane_name,
            options.label.as_deref(),
        ))?
        .0,
        directory,
        worktree,
        room,
        lead,
        task_key: key,
        conversation: None,
        provider,
        model: resolved_model,
        created: store::now_secs(),
        pid: 0,
        start: 0,
        argv: String::new(),
        state: "starting".into(),
        detail: String::new(),
        stopped_by: None,
        sandbox_bypasses: Default::default(),
        last_item: String::new(),
        grants: Vec::new(),
        unguarded: unguarded_lane,
        guard_incident: None,
        budget: options.budget.or(l.budget).map(super::budget::Budget::new),
        before: vec![],
        after: vec![],
        window: None,
        attempt: 0,
        seat: is_seat,
        lead_term,
    };
    if architecture {
        let authorize = || -> Result<()> {
            let inputs = architecture_approval::Inputs {
                brief: &text,
                rules: &rules,
                kickoff: &kickoff,
                message: None,
            };
            let (request, _) = architecture_approval::Request::prepare(keep, &r, &c, inputs)?;
            request.approval(keep, &root, &r.worktree)?;
            unguarded(l)?;
            Ok(())
        };
        authorize().context(architecture_approval::REFUSAL)?;
    }
    if let Some((root, branch, rev)) = new_tree {
        command(&c, &r, "")?;
        grants(&c, &r)?;
        check_capacity(&c, l, &r, keep)?;
        let names = gate_names(&c, l, &r, keep);
        gates::passed(&gates::readings(&c, keep, &names, &r.label, "before")?)?;
        super::api_lane::room_for(&c, l, &names, store::now_secs())?;
        state::git(
            root,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                w.to_str().context("invalid worktree path")?,
                rev,
            ],
        )?;
    }
    for folder in ["inbox", "outbox", "log", "evidence"] {
        private::ensure_dir(&r.directory.join(folder), &r.directory)?;
    }
    let exclude = PathBuf::from(state::git(
        w,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    )?);
    if let Some(parent) = exclude.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)?;
    fs2::FileExt::lock_exclusive(&file)?;
    if !fs::read_to_string(&exclude)?
        .lines()
        .any(|l| l == "/.csr/bridge-runs/")
    {
        writeln!(file, "\n/.csr/bridge-runs/")?;
    }
    let brief = if architecture {
        text
    } else {
        super::goal_consumers::managed(keep, &r, &text)
    };
    state::write(&r, "brief.md", &brief)?;
    let contact=format!("The lead is {} session {}. Work in {}. Read {}. Use csr-engine companion bridge ask and note to contact the lead.",r.lead.provider.as_str(),r.lead.session,r.worktree.display(),r.directory.join("brief.md").display());
    for (dest, contents) in [("RULES.md", rules), ("KICKOFF.md", kickoff)] {
        let mut body = format!("{}\n\n{contact}\n", expand(&contents, &r));
        if dest == "KICKOFF.md" && r.seat {
            body.push_str(&seat_kickoff_footer(keep, &r));
        }
        state::write(&r, dest, &body)?;
    }
    if let Some(builder_name) = &l.builder {
        let b = &c.builders[builder_name];
        let guide=format!(concat!(
            "# Building on {}\n\n",
            "Run cargo, clippy, format checks and installer tests on {}. The build root is {}. ",
            "The bridge checks available disk, syncs this worktree, and runs the command in a build slot. ",
            "If the disk gate blocks, ask the lead.\n\n",
            "Use csr-engine companion bridge build -- cargo test --release --lib --locked.\n\n",
            "Use csr-engine companion bridge commit --message FILE PATH... to copy selected paths into a temporary worktree in {}. ",
            "The pre-commit hook must pass. The bridge compares file contents before fast-forwarding the local branch.\n\n",
            "Use csr-engine companion bridge release from a clean tip. The builder records the release in {} with its SHA-256.\n"
        ),builder_name,b.host,b.remote_root,b.commit_repo,expand(&b.release_dir,&r));
        state::write(&r, "STUDIO.md", &guide)?;
    } else {
        let guide = format!(
            concat!(
                "# Local Worktree Guide\n\n",
                "Work directly in {}. This lane has no remote builder.\n\n",
                "Run this repository's local checks and tests directly in the worktree.\n\n",
                "Use `csr-engine companion bridge commit --message FILE PATH...` to commit selected paths with `git -C {} commit` through this repository's own hooks. Never use `--no-verify`.\n\n",
                "`csr-engine companion bridge build` and `csr-engine companion bridge release` are not available on this lane.\n"
            ),
            r.worktree.display(),
            r.worktree.display()
        );
        state::write(&r, "LOCAL.md", &guide)?;
    }
    if let Some(task) = rework_task {
        rework::link(keep, &r, &task)?;
    }
    if r.seat {
        state::save(keep, &r)?;
    } else {
        super::helper_assignment::record(keep, &r, offer.as_ref(), options.lane.is_some())?;
        super::lead::register_run(keep, &r)?;
    }
    Ok(r)
}

fn seat_kickoff_footer(keep: &Path, r: &Run) -> String {
    let mut out = format!(
        "\nLead seat instructions (term {}):\n\
        - You are the headless room lead for `{}`.\n\
        - Keep `--sandbox` rules: set `BypassSandbox: true` ONLY for `csr-engine companion bridge` subcommands ({}), and nothing else.\n\
        - Read your brief at `{}`.\n\
        - End your turn when nothing is left. The bridge wakes you on the next note.\n",
        r.lead_term,
        r.room,
        super::guard::SEAT_BRIDGE_SUBCOMMANDS.join(", "),
        r.directory.join("brief.md").display(),
    );
    if let Some(projects) = super::claude_agents::projects_dir() {
        if let Ok(report) = super::lead::report::render(
            super::lead::report::Trigger::TakeLead {
                notice: "Seated headless lead.",
                weekly: "Quota: check gates",
                provider: r.provider,
            },
            &r.room,
            keep,
            &projects,
        ) {
            out.push_str("\nHand-off report:\n");
            out.push_str(super::item::truncate_utf8(&report, 8192));
            out.push('\n');
        }
    }
    out
}

/// Resolve effective loop guard limits for a run: lane override (if set) else `[safety] loop_guard`,
/// raised to `[seat] loop_input_tokens` for seat runs.
pub(crate) fn effective_loop_limits(
    keep: &Path,
    c: &Config,
    lane: &Lane,
    is_seat: bool,
) -> super::schema::LoopLimits {
    let mut limits = lane.loop_guard.unwrap_or(c.safety.loop_guard);
    if is_seat {
        limits.input_tokens = limits
            .input_tokens
            .max(super::lead::seat::limits(keep).loop_input_tokens);
    }
    limits
}

/// Create a fresh seat `Run` for an automatic monitor election (bypasses caller `require_current`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_seat_for_election(
    keep: &Path,
    room: &str,
    worktree: &Path,
    lane_name: &str,
    launcher_lead: &item::Origin,
    brief_text: &str,
    new_term: u64,
    election_meta: super::lead::seat::PendingSeatElection,
) -> Result<Run> {
    ensure!(
        super::lead::seat::seat_enabled(),
        "{}",
        super::lead::seat::SEAT_DISABLED_MSG
    );
    ensure!(scope::is_enabled(keep), "enable the live bridge first");
    let worktree = worktree
        .canonicalize()
        .unwrap_or_else(|_| worktree.to_path_buf());
    let root = config::repo_root(&worktree)?;
    let c = config::load(keep, &root)?.config;
    let l = c.lanes.get(lane_name).context("unknown seat lane")?;
    ensure!(
        l.job == Some(super::routing::Job::Lead),
        "lane {lane_name} is not a lead seat"
    );
    let resolved_model = model(l)?;
    let unguarded = unguarded(l)?;
    let policy = super::lead::policy::Policy::load(keep)?;
    let judgment = super::lead::eligible::judge(
        &policy,
        &super::lead::eligible::ModelFacts {
            model: Some(resolved_model.clone()),
            effort: l.effort.clone(),
            source: "lane config",
        },
    );
    ensure!(
        judgment.eligible && judgment.class == Some(super::lead::eligible::Class::Lead),
        "seat lane {lane_name} cannot lead: {}",
        judgment.reason
    );
    let kit = &c.kits[&l.kit];
    let rules = fs::read_to_string(&kit.rules)?;
    let kickoff = fs::read_to_string(&kit.kickoff)?;
    let key = Uuid::new_v4().to_string();
    let id = state::run_id(room, launcher_lead, &key);
    let run_root = if l.provider == Provider::Agy {
        &worktree
    } else {
        &root
    };
    let directory = run_root.join(".csr/bridge-runs").join(&id);
    ensure!(
        !run_root.join(".csr").is_symlink() && !run_root.join(".csr/bridge-runs").is_symlink(),
        "unsafe run root"
    );
    if l.provider == Provider::Agy && c.safety.agy_workdir_without_env {
        let top = PathBuf::from(state::git(&worktree, &["rev-parse", "--show-toplevel"])?);
        check_env(&directory, &top)?;
    }
    let r = Run {
        supervisor: None,
        id,
        lane: lane_name.to_owned(),
        label: super::sanitize::scrub_bridge_text(lane_name)?.0,
        directory,
        worktree: worktree.clone(),
        room: room.to_owned(),
        lead: launcher_lead.clone(),
        task_key: key,
        conversation: None,
        provider: match l.provider {
            Provider::Agy => item::Provider::Agy,
            Provider::Codex => item::Provider::Codex,
            Provider::Claude => item::Provider::Claude,
        },
        model: resolved_model,
        created: store::now_secs(),
        pid: 0,
        start: 0,
        argv: String::new(),
        state: "starting".into(),
        detail: String::new(),
        stopped_by: None,
        sandbox_bypasses: Default::default(),
        last_item: String::new(),
        grants: Vec::new(),
        unguarded,
        guard_incident: None,
        budget: l.budget.map(super::budget::Budget::new),
        before: vec![],
        after: vec![],
        window: None,
        attempt: 0,
        seat: true,
        lead_term: new_term,
    };
    command(&c, &r, "")?;
    grants(&c, &r)?;
    check_capacity(&c, l, &r, keep)?;
    gates::passed(&gates::readings(
        &c,
        keep,
        &gate_names(&c, l, &r, keep),
        &r.label,
        "before",
    )?)?;
    for folder in ["inbox", "outbox", "log", "evidence"] {
        private::ensure_dir(&r.directory.join(folder), &r.directory)?;
    }
    state::write(
        &r,
        "brief.md",
        &super::goal_consumers::managed(keep, &r, brief_text),
    )?;
    let contact = format!(
        "The lead is {} session {}. Work in {}. Read {}. Use csr-engine companion bridge ask and note to contact the lead.",
        r.lead.provider.as_str(),
        r.lead.session,
        r.worktree.display(),
        r.directory.join("brief.md").display()
    );
    for (dest, contents) in [("RULES.md", rules), ("KICKOFF.md", kickoff)] {
        let mut body = format!("{}\n\n{contact}\n", expand(&contents, &r));
        if dest == "KICKOFF.md" {
            body.push_str(&seat_kickoff_footer(keep, &r));
        }
        state::write(&r, dest, &body)?;
    }
    state::save(keep, &r)?;
    let _seat_guard = super::lead::seat::seat_lock(keep, room)?;
    let mut seat = super::lead::seat::read(keep, room)?.unwrap_or(super::lead::seat::Seat {
        run: r.id.clone(),
        lane: lane_name.to_owned(),
        conversation: None,
        term: new_term,
        last_wake: store::now_secs(),
        wakes: Vec::new(),
        failures: 0,
        paused: false,
        pause_reason: None,
        wake_attempt: 0,
        pending_asks: Vec::new(),
        reported_runs: Default::default(),
        denied_notified_attempt: 0,
        needs_election: false,
        pending_election: None,
    });
    seat.run = r.id.clone();
    seat.lane = lane_name.to_owned();
    seat.conversation = None;
    seat.term = new_term;
    seat.failures = 0;
    seat.paused = false;
    seat.pause_reason = None;
    seat.needs_election = false;
    seat.pending_election = Some(election_meta);
    super::lead::seat::write(keep, room, &seat)?;
    Ok(r)
}

/// Create a fresh seat `Run` on `prior.worktree` after an unrecoverable conversation loss.
pub(crate) fn create_seat_recovery(
    keep: &Path,
    prior: &Run,
    new_term: u64,
    reason: &str,
) -> Result<Run> {
    ensure!(
        super::lead::seat::seat_enabled(),
        "{}",
        super::lead::seat::SEAT_DISABLED_MSG
    );
    ensure!(scope::is_enabled(keep), "enable the live bridge first");
    let root = config::repo_root(&prior.worktree)?;
    let c = config::load(keep, &root)?.config;
    let l = c.lanes.get(&prior.lane).context("lane removed")?;
    let unguarded = unguarded(l)?;
    let kit = &c.kits[&l.kit];
    let rules = fs::read_to_string(&kit.rules)?;
    let kickoff = fs::read_to_string(&kit.kickoff)?;
    let key = Uuid::new_v4().to_string();
    let id = state::run_id(&prior.room, &prior.lead, &key);
    let run_root = if prior.provider == item::Provider::Agy {
        &prior.worktree
    } else {
        &root
    };
    let directory = run_root.join(".csr/bridge-runs").join(&id);
    ensure!(
        !run_root.join(".csr").is_symlink() && !run_root.join(".csr/bridge-runs").is_symlink(),
        "unsafe run root"
    );
    let brief_text = fs::read_to_string(prior.directory.join("brief.md"))
        .map(|text| super::goal_consumers::owner_brief(prior, text))
        .unwrap_or_else(|_| format!("Lead seat recovery ({reason}) for room {}.", prior.room));
    let r = Run {
        supervisor: None,
        id,
        lane: prior.lane.clone(),
        label: prior.label.clone(),
        directory,
        worktree: prior.worktree.clone(),
        room: prior.room.clone(),
        lead: prior.lead.clone(),
        task_key: key,
        conversation: None,
        provider: prior.provider,
        model: model(l).unwrap_or_else(|_| prior.model.clone()),
        created: store::now_secs(),
        pid: 0,
        start: 0,
        argv: String::new(),
        state: "starting".into(),
        detail: String::new(),
        stopped_by: None,
        sandbox_bypasses: Default::default(),
        last_item: String::new(),
        grants: prior.grants.clone(),
        unguarded,
        guard_incident: None,
        budget: l.budget.map(super::budget::Budget::new),
        before: vec![],
        after: vec![],
        window: None,
        attempt: 0,
        seat: true,
        lead_term: new_term,
    };
    for folder in ["inbox", "outbox", "log", "evidence"] {
        private::ensure_dir(&r.directory.join(folder), &r.directory)?;
    }
    state::write(
        &r,
        "brief.md",
        &super::goal_consumers::managed(keep, &r, &brief_text),
    )?;
    let contact = format!(
        "The lead is {} session {}. Work in {}. Read {}. Use csr-engine companion bridge ask and note to contact the lead.",
        r.lead.provider.as_str(),
        r.lead.session,
        r.worktree.display(),
        r.directory.join("brief.md").display()
    );
    for (dest, contents) in [("RULES.md", rules), ("KICKOFF.md", kickoff)] {
        let mut body = format!("{}\n\n{contact}\n", expand(&contents, &r));
        if dest == "KICKOFF.md" {
            body.push_str(&format!("\nRecovery note: {reason}.\n"));
            body.push_str(&seat_kickoff_footer(keep, &r));
        }
        state::write(&r, dest, &body)?;
    }
    state::save(keep, &r)?;
    Ok(r)
}

pub fn detached(keep: &Path, r: &Run, message: Option<String>) -> Result<()> {
    detach(keep, r, message, false)
}

pub(super) fn detach(keep: &Path, r: &Run, message: Option<String>, rework: bool) -> Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["companion", "bridge", "supervise", &r.id]);
    if rework {
        cmd.arg("--rework");
    }
    let log = r.directory.join("log/supervisor.log");
    let writer = private::open_private(&log, true, &r.directory)?;
    let offset = writer.metadata()?.len();
    cmd.current_dir(&r.worktree)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(writer);
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd.spawn()?;
    // A supervisor that stops before it reads this closes the pipe; its log says why, below.
    let told = serde_json::to_writer(child.stdin.take().unwrap(), &message);
    let mut ack = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut ack)?;
    if ack.trim().is_empty() {
        let _ = child.wait();
        let reason = supervisor_diagnostic(&log, offset)?;
        state::update(keep, &r.id, |run| {
            if run.attempt == 0 {
                run.state = "error".into();
                run.detail = reason.trim().into();
            }
            Ok(())
        })?;
        bail!(
            "run {}: {}",
            r.id,
            reason.lines().last().unwrap_or("supervisor exited")
        )
    }
    told?;
    print!("{ack}");
    Ok(())
}

fn supervisor_diagnostic(log: &Path, offset: u64) -> Result<String> {
    const LIMIT: u64 = 4096;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(log)?;
    let end = file.metadata()?.len();
    let start = offset.max(end.saturating_sub(LIMIT));
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(end.saturating_sub(start))
        .read_to_end(&mut bytes)?;
    let lines = if start > offset {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(&[][..], |index| &bytes[index + 1..])
    } else {
        &bytes
    };
    let reason = super::sanitize::scrub_bridge_text(&String::from_utf8_lossy(lines))?.0;
    if reason.trim().is_empty() {
        return Ok("supervisor exited without a complete diagnostic".into());
    }
    Ok(reason.trim_end().to_owned())
}

fn grants(c: &Config, r: &Run) -> Result<Vec<String>> {
    let l = &c.lanes[&r.lane];
    let mut all: Vec<_> = l
        .grants
        .iter()
        .map(|(k, v)| format!("{k}({})", expand(v, r)))
        .collect();
    all.extend(r.grants.clone());
    if r.seat && !all.iter().any(|g| g.starts_with("command(")) {
        for sub in super::guard::SEAT_BRIDGE_SUBCOMMANDS {
            all.push(format!("command(csr-engine companion bridge {sub})"));
        }
    }
    for g in &all {
        ensure!(
            super::sanitize::scrub_bridge_text(g)?.1 == 0,
            "grant contains private text"
        );
        let (kind, v) = parse_grant(g)?;
        ensure!(config::valid_grant(&c.safety, kind, v), "refused grant {g}");
    }
    Ok(all)
}
pub fn parse_grant(g: &str) -> Result<(&str, &str)> {
    g.strip_suffix(')')
        .and_then(|g| g.split_once('('))
        .context("expected kind(value)")
}
fn settings(c: &Config, r: &Run) -> Result<()> {
    let all = grants(c, r)?;
    let exe = gates::quote(
        std::env::current_exe()?
            .to_str()
            .context("invalid binary path")?,
    );
    let provider = r.provider.as_str();
    let hook = format!("{exe} companion bridge hook {provider} pre-tool-use");
    let event = json!([{"matcher":if r.provider==item::Provider::Claude{"Bash"}else{"run_command"},"hooks":[{"type":"command","command":hook,"timeout":10}]}]);
    match r.provider {
        item::Provider::Agy => {
            state::write(
                r,
                "settings.json",
                &json!({"permissions":{"allow":all}}).to_string(),
            )?;
            // agy skips the local pre-check if any local entry has no matcher.
            // Its global hooks already handle the session lifecycle.
            let hooks = json!({"bridge-guard":{
                "PreToolUse":event,
                "PostToolUse":super::setup_agy::post_tool_use(&std::env::current_exe()?)
            }});
            state::write(r, ".agents/hooks.json", &hooks.to_string())?;
        }
        item::Provider::Claude => {
            let allow: Vec<_> = all
                .iter()
                .map(|g| {
                    let (k, v) = parse_grant(g)?;
                    Ok(match k {
                        "command" => format!("Bash({v}:*)"),
                        "mcp" => format!("mcp__{}", v.replace('/', "__")),
                        "read_file" => format!("Read({v})"),
                        "write_file" => format!("Edit({v})"),
                        "read_url" => format!("WebFetch({v})"),
                        _ => unreachable!(),
                    })
                })
                .collect::<Result<_>>()?;
            let mut deny = vec![
                "Bash(*--dangerously-skip-permissions*)".to_string(),
                "Bash(git push origin:*)".into(),
            ];
            deny.extend(c.safety.deny.iter().filter_map(|d| match d {
                Deny::Contains { argv_contains } => Some(format!("Bash(*{argv_contains}*)")),
                Deny::Prefix {
                    argv_prefix,
                    unless_arg_prefix: None,
                } => Some(format!("Bash({}:*)", argv_prefix.join(" "))),
                _ => None,
            }));
            state::write(
                r,
                "claude-settings.json",
                &json!({"permissions":{"allow":allow,"deny":deny},"hooks":{"PreToolUse":event}})
                    .to_string(),
            )?;
        }
        _ => (),
    }
    Ok(())
}

fn command(c: &Config, r: &Run, prompt: &str) -> Result<Command> {
    let l = &c.lanes[&r.lane];
    let mut cmd = Command::new(&l.binary);
    cmd.current_dir(&r.worktree);
    for k in &l.env_unset {
        cmd.env_remove(k);
    }
    if super::api_lane::is_api(l) {
        // The key is set in the child's environment only: never in argv, a file or the saved run.
        cmd.env(
            "ANTHROPIC_API_KEY",
            super::api_source::read(l, c.api.as_ref())?,
        );
    }
    cmd.env_remove("HERDR_PANE_ID")
        .env_remove("HERDR_TAB_ID")
        .env_remove("HERDR_WORKSPACE_ID")
        .env("CSR_NO_PANE", "1");
    if r.seat {
        cmd.env_remove("CSR_BRIDGE_RUN")
            .env("CSR_BRIDGE_SEAT", &r.id)
            .env("CSR_LEAD_TERM", r.lead_term.to_string());
    } else {
        cmd.env("CSR_BRIDGE_RUN", &r.id);
    }
    match r.provider {
        item::Provider::Pi => bail!("Pi accepts addressed items in an existing session only"),
        item::Provider::Agy => {
            cmd.current_dir(&r.directory)
                .args([
                    "--output-format",
                    "stream-json",
                    "--sandbox",
                    "--model",
                    &r.model,
                    "--settings",
                ])
                .arg(r.directory.join("settings.json"))
                .arg("--add-dir")
                .arg(&r.worktree)
                .arg("--add-dir")
                .arg(&r.directory);
            if let Some(id) = &r.conversation {
                cmd.args(["--conversation", id]);
            }
            cmd.args(&l.args).args(["-p", prompt]);
        }
        item::Provider::Claude => {
            cmd.args([
                "-p",
                "--verbose",
                "--output-format",
                "stream-json",
                "--model",
                &r.model,
                "--settings",
            ])
            .arg(r.directory.join("claude-settings.json"))
            .arg("--add-dir")
            .arg(&r.directory);
            if let Some(id) = &r.conversation {
                cmd.args(["--resume", id]);
            }
            if super::api_lane::is_api(l) {
                super::api_lane::add_args(&mut cmd, l);
            }
            cmd.args(&l.args).arg("--").arg(prompt);
        }
        item::Provider::Codex => {
            cmd.arg("exec");
            // These are options of `exec`, including for a resumed session.
            if let Some(s) = &l.sandbox {
                cmd.args(["--sandbox", s]);
            }
            cmd.arg("--add-dir").arg(&r.directory);
            if let Some(id) = &r.conversation {
                cmd.args(["resume", id]);
            }
            if !l.args.iter().any(|arg| arg == "--json") {
                cmd.arg("--json");
            }
            cmd.args(["-m", &r.model]);
            if let Some(effort) = worker_routing::effort(r.provider, &r.lane, l, &r.model, r.seat)?
            {
                cmd.args(["-c", &format!("model_reasoning_effort=\"{effort}\"")]);
            }
            cmd.args(&l.args).arg("--").arg(prompt);
        }
    }
    for a in cmd.get_args().take(cmd.get_args().len().saturating_sub(1)) {
        let a = a.to_string_lossy();
        ensure!(
            !config::forbidden(&c.safety, &a) && !a.contains("bypassPermissions") && a != "--last",
            "forbidden launch argument {a}"
        );
    }
    Ok(cmd)
}

#[cfg(test)]
fn capture(
    keep: &Path,
    r: &Run,
    bound: &mut bool,
    event: &Value,
    clean_event: &Value,
    watch: &mut super::read_watch::ReadWatch,
    config: &Config,
) -> Result<()> {
    capture_attempt(keep, r, bound, (event, clean_event), watch, config, None)
}

fn capture_attempt(
    keep: &Path,
    r: &Run,
    bound: &mut bool,
    (event, clean_event): (&Value, &Value),
    watch: &mut super::read_watch::ReadWatch,
    config: &Config,
    approved_brief: Option<&str>,
) -> Result<()> {
    if r.seat {
        ensure!(
            super::lead::seat::seat_enabled(),
            "{}",
            super::lead::seat::SEAT_DISABLED_MSG
        );
    }
    let id = &r.id;
    if !*bound {
        let sid = match r.provider {
            item::Provider::Codex if event["type"] == "thread.started" => {
                event["thread_id"].as_str()
            }
            item::Provider::Agy => event["conversation_id"]
                .as_str()
                .or_else(|| event["step_update"]["conversation_id"].as_str())
                .or_else(|| event["result"]["conversation_id"].as_str()),
            item::Provider::Claude => event["session_id"].as_str(),
            _ => None,
        };
        if let Some(sid) = sid {
            state::valid_name(sid)?;
            ensure!(
                r.conversation.as_deref().is_none_or(|old| old == sid),
                "resumed a different conversation"
            );
            state::update(keep, id, |r| {
                r.conversation = Some(sid.into());
                let brief = match approved_brief {
                    Some(brief) => Ok(std::borrow::Cow::Borrowed(brief)),
                    None => fs::read_to_string(r.directory.join("brief.md"))
                        .map(std::borrow::Cow::Owned),
                };
                match brief {
                    Ok(brief) => {
                        r.last_item = state::emit(keep, r, item::ItemKind::Task, &brief, false)?;
                    }
                    Err(e) if r.attempt > 1 && e.kind() == std::io::ErrorKind::NotFound => {
                        eprintln!("bridge: brief.md missing on resume for {id}");
                    }
                    Err(e) => return Err(e.into()),
                }
                super::guard::replay_observations(keep, r);
                super::guard::publish_incident(keep, r);
                Ok(())
            })?;
            if r.seat {
                let fresh = state::read(keep, id)?;
                let already_lead = super::lead::seat::is_current_lead(keep, &r.room, sid)?;
                if !already_lead && (fresh.attempt <= 1 || r.conversation.as_deref() != Some(sid)) {
                    super::lead::seat::take(keep, &fresh, sid, "seated lead")?;
                } else {
                    super::lead::seat::reopen_for_wake(keep, &fresh, sid)?;
                }
            }
            *bound = true;
        }
    }
    watch.observe(r.provider, event, &config.defaults.timezone);
    if *bound || r.conversation.is_some() {
        watch.flush(keep, id);
    }
    let observed_command = event
        .get("item")
        .filter(|v| v["type"] == "command_execution")
        .and_then(|v| v["command"].as_str());
    let observation = observed_command
        .filter(|_| r.provider == item::Provider::Codex)
        .and_then(|line| super::guard::reason(&config.safety, line));
    if denied(event).is_some() {
        let reason = denied(clean_event).unwrap_or_else(|| "permission check failed".into());
        state::update(keep, id, |r| {
            if state::supervisor_terminal(&r.state) {
                return Ok(());
            }
            if r.state != "denied" {
                r.detail = reason;
            }
            r.state = "denied".into();
            Ok(())
        })?;
    } else if let Some(reason) = observation {
        state::update(keep, id, |r| {
            if r.state != "denied" && !state::supervisor_terminal(&r.state) {
                r.detail = format!("observed: {reason}");
            }
            Ok(())
        })?;
    }
    Ok(())
}
fn denied(e: &Value) -> Option<String> {
    if let Some(msg) = e
        .pointer("/step_update/tool_info/error/message")
        .and_then(Value::as_str)
        .filter(|s| s.contains("permission check failed"))
    {
        return Some(msg.lines().next().unwrap_or(msg).into());
    }
    let actions = e.get("result").unwrap_or(e)["denied_actions"]
        .as_array()
        .filter(|a| !a.is_empty());
    let data = if let Some(actions) = actions {
        &actions[0]
    } else if e["error"].to_string().contains("permission check failed")
        || e["message"]
            .as_str()
            .is_some_and(|s| s.contains("permission check failed"))
    {
        e
    } else {
        return None;
    };
    let tool = data
        .get("tool_name")
        .or(data.get("tool"))
        .or(data.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let cmd = data
        .pointer("/args/CommandLine")
        .or(data.pointer("/tool_input/CommandLine"))
        .and_then(Value::as_str);
    Some(format!(
        "denied {data}; grant {}",
        cmd.map(|s| format!("command({s})"))
            .unwrap_or_else(|| format!("mcp({tool})"))
    ))
}

fn check_capacity(c: &Config, lane: &Lane, r: &Run, keep: &Path) -> Result<()> {
    let all = state::list(keep)?;
    let live: Vec<_> = all.iter().filter(|s| state::alive(s)).collect();
    let worker_live = live.iter().filter(|s| !s.seat).count();
    ensure!(
        (r.seat || worker_live < c.safety.max_live_runs)
            && live.iter().filter(|s| s.lane == r.lane).count() < lane.max_live,
        "live run cap reached"
    );
    Ok(())
}
fn gate_names(c: &Config, lane: &Lane, r: &Run, keep: &Path) -> Vec<String> {
    let mut names = lane.gates.clone();
    if super::api_lane::is_api(lane) {
        // An API worker spends the API credit, not the plan: only its own gates apply.
        return names;
    }
    let agy_lead_group = (r.lead.provider == item::Provider::Agy).then(|| {
        super::lead::current(keep, &r.room)
            .filter(|lead| lead.origin == r.lead)
            .or_else(|| super::lead::recover_origin_info(keep, &r.lead))
            .and_then(|lead| lead.model.as_deref().and_then(super::budget::agy_group))
            .unwrap_or(gates::AGY_GEMINI)
    });
    for l in c.lanes.values().filter(|l| {
        matches!(
            (&l.provider, r.lead.provider),
            (Provider::Claude, item::Provider::Claude)
                | (Provider::Agy, item::Provider::Agy)
                | (Provider::Codex, item::Provider::Codex)
        )
    }) {
        if super::api_lane::is_api(l) {
            continue;
        }
        for g in &l.gates {
            if agy_lead_group.is_some_and(|lead_group| {
                matches!(
                    c.gates.get(g),
                    Some(super::schema::Gate::Reading {group, window, ..})
                        if window == "weekly"
                            && matches!(group.as_str(), gates::AGY_GEMINI | gates::AGY_CLAUDE_GPT)
                            && group != lead_group
                )
            }) {
                continue;
            }
            if lane.builder.is_none()
                && matches!(
                    c.gates.get(g),
                    Some(super::schema::Gate::BuilderFree { .. })
                )
            {
                continue;
            }
            if !names.contains(g) {
                names.push(g.clone())
            }
        }
    }
    names
}
pub(super) fn check_resume_approval(
    keep: &Path,
    r: &Run,
    message: Option<&str>,
    rework: bool,
) -> Result<()> {
    if r.provider != item::Provider::Codex || r.seat {
        return Ok(());
    }
    let root = config::repo_root(&r.worktree)?;
    let c = config::load(keep, &root)?.config;
    architecture_attempt(keep, &root, r, &c, message, rework)?;
    Ok(())
}

pub(super) fn preflight_resume_rework(keep: &Path, r: &Run) -> Result<()> {
    super::lead::require_current(keep, &r.room)?;
    ensure!(
        !r.seat && r.attempt > 0,
        "rework resume requires a prior worker attempt"
    );
    let attempt = r
        .attempt
        .checked_add(1)
        .context("run attempt counter exhausted")?;
    rework::preflight(
        keep,
        &rework::resolve(keep, &r.room, &r.id)?,
        Some((r, attempt)),
    )
}

pub(super) fn check_steer(keep: &Path, r: &Run) -> Result<()> {
    if r.provider != item::Provider::Codex || r.seat {
        return Ok(());
    }
    let c = config::load(keep, &config::repo_root(&r.worktree)?)?.config;
    let lane = c.lanes.get(&r.lane).context("lane removed")?;
    ensure!(
        !worker_routing::requires_architecture(r.provider, &r.lane, lane, &r.model, r.seat),
        "architecture runs require owner-approved resume --text or --message for new instructions"
    );
    Ok(())
}

pub(super) fn check_grant_approval(keep: &Path, r: &Run, c: &Config, root: &Path) -> Result<()> {
    if r.provider != item::Provider::Codex || r.seat {
        return Ok(());
    }
    if architecture_attempt(keep, root, r, c, None, false)?.is_some() {
        unguarded(&c.lanes[&r.lane]).context(architecture_approval::REFUSAL)?;
    }
    Ok(())
}

fn architecture_attempt(
    keep: &Path,
    root: &Path,
    r: &Run,
    c: &Config,
    message: Option<&str>,
    rework: bool,
) -> Result<Option<(architecture_approval::Approval, String, String)>> {
    let lane = c.lanes.get(&r.lane).context("lane removed")?;
    if !worker_routing::requires_architecture(r.provider, &r.lane, lane, &r.model, r.seat) {
        return Ok(None);
    }
    let authorize = || -> Result<_> {
        ensure!(!rework, "use Sol for rework");
        worker_routing::check_architecture_lane(lane, &r.model)?;
        let kit = &c.kits[&lane.kit];
        let brief =
            super::sanitize::scrub_bridge_text(&fs::read_to_string(r.directory.join("brief.md"))?)?
                .0;
        let rules = fs::read_to_string(&kit.rules)?;
        let kickoff = fs::read_to_string(&kit.kickoff)?;
        let inputs = architecture_approval::Inputs {
            brief: &brief,
            rules: &rules,
            kickoff: &kickoff,
            message,
        };
        let (request, prompt) = architecture_approval::Request::prepare(keep, r, c, inputs)?;
        let approval = request.approval(keep, root, &r.worktree)?;
        Ok((approval, prompt, brief))
    };
    authorize()
        .map(Some)
        .context(architecture_approval::REFUSAL)
}

pub fn supervise(keep: &Path, id: &str, message: Option<String>, rework: bool) -> Result<()> {
    let run = state::read(keep, id)?;
    ensure!(
        !run.seat || super::lead::seat::seat_enabled(),
        "{}",
        super::lead::seat::SEAT_DISABLED_MSG
    );
    ensure!(scope::is_enabled(keep), "bridge is disabled");
    let mut holder = state::holder(&run.worktree)?;
    // A short attempt may have finished between reading state and taking the worktree lock.
    let mut r = state::read(keep, id)?;
    if rework {
        super::lead::require_current(keep, &r.room)?;
        ensure!(
            !r.seat && r.attempt > 0,
            "rework resume requires a prior worker attempt"
        );
    }
    let root = config::repo_root(&r.worktree)?;
    let c = config::load(keep, &root)?.config;
    let lane = c.lanes.get(&r.lane).context("lane removed")?;
    let defaulted = r.attempt == 0 && super::helper_assignment::defaulted(keep, &r)?;
    if defaulted {
        ensure!(
            automatic_worker_allowed(keep, &r.lane, lane, &r.model)
                && super::helper_assignment::default_call(keep, &r)?
                    .is_none_or(|call| super::routing::supports_call(keep, lane, &r.model, call)),
            "offered worker is no longer eligible or consented"
        );
    }
    worker_routing::effort(r.provider, &r.lane, lane, &r.model, r.seat)?;
    let architecture = architecture_attempt(keep, &root, &r, &c, message.as_deref(), rework)?;
    r.unguarded = unguarded(lane)?;
    // Before the start lock: the answer can take a while when the network is slow.
    let quiet = if lane.provider == Provider::Agy {
        let mut ask = Command::new(&lane.binary);
        ask.current_dir(&r.directory);
        for key in &lane.env_unset {
            ask.env_remove(key);
        }
        crate::companion::agy_login::before_run(ask, keep)?
    } else {
        Vec::new()
    };
    let global = state::lock(&state::registry(keep).join("start.lock"))?;
    fs2::FileExt::lock_exclusive(&global)?;
    if defaulted {
        ensure!(
            automatic_worker_allowed(keep, &r.lane, lane, &r.model)
                && super::helper_assignment::default_call(keep, &r)?
                    .is_none_or(|call| super::routing::supports_call(keep, lane, &r.model, call)),
            "offered worker is no longer eligible or consented"
        );
    }
    check_capacity(&c, lane, &r, keep)?;
    ensure!(
        r.attempt == 0 || r.conversation.is_some(),
        "resume requires a captured conversation"
    );
    if lane.provider == Provider::Agy && c.safety.agy_workdir_without_env {
        let top = PathBuf::from(state::git(&r.worktree, &["rev-parse", "--show-toplevel"])?);
        check_env(&r.worktree.canonicalize()?, &top)?;
        check_env(&r.directory.canonicalize()?, &top)?;
    }
    let names = gate_names(&c, lane, &r, keep);
    r.before = gates::readings(&c, keep, &names, &r.label, "before")?;
    gates::passed(&r.before)?;
    super::api_lane::room_for(&c, lane, &names, store::now_secs())?;
    if let Some(budget) = &mut r.budget {
        budget.prepare(keep, &c, lane, r.provider, &r.model, &r.before)?;
    }
    settings(&c, &r)?;
    let (approval, mut prompt, approved_brief) = match architecture {
        Some((approval, prompt, brief)) => (Some(approval), prompt, Some(brief)),
        None => {
            let prompt = match message {
                Some(s) => s,
                None if r.attempt > 0 => "Continue from the brief and inbox.".into(),
                None => fs::read_to_string(r.directory.join("KICKOFF.md"))?,
            };
            (None, super::sanitize::scrub_bridge_text(&prompt)?.0, None)
        }
    };
    if approval.is_none() && r.state == "stalled-background" {
        prompt.push_str("\nThe previous agy run stalled waiting on a background task. Its output was lost. Run long commands in the foreground with a long timeout.");
    }
    let attempt = r
        .attempt
        .checked_add(1)
        .context("run attempt counter exhausted")?;
    let log = r.directory.join(format!("log/agent-{attempt}.jsonl"));
    let mut log_file = private::open_private(&log, false, &r.directory)?;
    let mut cmd = command(&c, &r, &prompt)?;
    cmd.envs(quiet);
    let mut err_file =
        private::open_private(&r.directory.join("log/agent.stderr"), true, &r.directory)?;
    rework::admit(keep, &r, rework, attempt)?;
    r.attempt = attempt;
    let codex_usage = loop_guard::CodexUsage::before_start(&r);
    r.guard_incident = None;
    super::guard::clear_observations(keep, id)?;
    if let Some(approval) = approval {
        approval
            .recheck_launch(&r)
            .and_then(|()| approval.spend(&r.id))
            .context(architecture_approval::REFUSAL)?;
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Err(error) = super::helper_assignment::started(keep, &r, store::now_secs()) {
        tracing::debug!(error = %store::safe_err(&error), "helper assignment start skipped");
    }
    // An API worker is on the api-lanes ledger: a live file while it runs, one row when it ends.
    let api = super::api_lane::is_api(lane)
        .then(|| (store::now_secs(), super::api_ledger::dir()))
        .and_then(|(at, dir)| Some((at, dir?)));
    let mut api_out = super::api_ledger::Outcome::default();
    if let Some((at, dir)) = &api {
        let _ = super::api_ledger::live_start(dir, &r, lane, *at);
    }
    let result = (|| -> Result<()> {
        r.pid = child.id();
        r.supervisor = scope::proc_info(std::process::id()).map(|p| (p.pid, p.started_at_us));
        r.start = scope::proc_info(r.pid)
            .context("child process disappeared")?
            .started_at_us;
        r.argv = state::argv(r.pid).unwrap_or_default();
        r.state = "running".into();
        r.detail.clear();
        r.stopped_by = None;
        r.after.clear();
        r.window = Some(super::gate_delta::RunWindow::start(store::now_secs()));
        {
            let state_guard = state::lock(&state::control(keep, id)?.join("state.lock"))?;
            fs2::FileExt::lock_exclusive(&state_guard)?;
            let _state_guard = super::HeldFlock(state_guard);
            state::save(keep, &r)?;
        }
        state::mark_holder(&mut holder, &r)?;
        if r.seat {
            if let Some(sid) = r.conversation.as_deref() {
                super::lead::seat::reopen_for_wake(keep, &r, sid)?;
            }
        }
        drop(global);
        println!("{}", json!({"run":id,"pid":r.pid,"log":log}));
        std::io::stdout().flush()?;
        let mut bound = false;
        let mut watch = super::read_watch::ReadWatch::default();
        let mut scrub = super::sanitize::StreamScrub::default();
        let loop_limits = effective_loop_limits(keep, &c, lane, r.seat);
        let (status, stderr_tail) = loop_guard::supervise_stream(
            keep,
            &r,
            &mut child,
            &mut err_file,
            loop_limits,
            codex_usage,
            |line, event| {
                let redacted = if let Some(event) = event {
                    if api.is_some() {
                        api_out.see(event);
                    }
                    let clean = scrub.event(event)?;
                    serde_json::to_writer(&mut log_file, &clean)?;
                    writeln!(log_file)?;
                    capture_attempt(
                        keep,
                        &r,
                        &mut bound,
                        (event, &clean),
                        &mut watch,
                        &c,
                        approved_brief.as_deref(),
                    )?;
                    clean != *event
                } else {
                    let clean = scrub.text(line)?;
                    writeln!(log_file, "{clean}")?;
                    clean != line
                };
                Ok(redacted)
            },
        )?;
        api_out.exit = status.code();
        let stall = if r.provider == item::Provider::Agy {
            background_stall(&stderr_tail)
        } else {
            None
        };
        let lost_line = (!status.success())
            .then(|| lost_conversation_line(&stderr_tail))
            .flatten();
        let ended_at = store::now_secs();
        let processes = super::gate_delta::other_processes();
        let after = gates::readings(&c, keep, &names, &r.label, "after");
        state::update(keep, id, |r| {
            if let Some(window) = r.window.as_mut() {
                window.ended_at = Some(ended_at);
                window.processes = processes;
            }
            // The child is gone. Waiting for a fresh meter reading below must not make a
            // finished run look live to the callers that check the supervisor.
            r.supervisor = None;
            if state::supervisor_terminal(&r.state) {
                // The stop or stream guard already recorded the terminal state and diagnostic.
            } else if let Some(detail) = stall.filter(|_| r.state != "denied") {
                r.state = "stalled-background".into();
                r.detail = detail;
            } else if r.detail.starts_with("observed: ") {
                r.state = "denied".into();
            } else if r.state != "denied" {
                r.state = if status.success() && bound {
                    "done"
                } else {
                    "error"
                }
                .into();
                r.detail = lost_line.unwrap_or_else(|| status.to_string());
            }
            super::guard::replay_observations(keep, r);
            match after {
                Ok(a) => r.after = a,
                Err(e) => r.detail.push_str(&format!("; after gate: {e:#}")),
            }
            Ok(())
        })?;
        if r.seat {
            if let Ok(latest) = state::read(keep, id) {
                if let Some(sid) = latest.conversation.as_deref() {
                    let _ = super::lead::ended(keep, &latest.room, sid);
                }
            }
        }
        Ok(())
    })();
    if let Some((start, dir)) = &api {
        let ended = super::api_ledger::finish(dir, &r, lane, &api_out, *start, store::now_secs());
        if let Err(e) = ended {
            eprintln!("bridge: api ledger row for {id}: {e:#}");
        }
    }
    if let Err(e) = &result {
        if r.pid == child.id() && state::same_process(r.pid, r.start, &r.argv) {
            let _ = child.kill();
            let _ = child.wait();
        }
        state::update(keep, id, |r| {
            if !state::supervisor_terminal(&r.state) {
                r.state = "error".into();
                r.detail = e.to_string();
            }
            Ok(())
        })?;
    } else {
        // The state is final. Free the worktree for a resume or grant while this process waits
        // for a meter reading taken after the run ended.
        drop(holder);
        if let Err(e) = super::gate_delta::settle(keep, &c, id) {
            eprintln!("bridge: gate delta for {id}: {e:#}");
        }
    }
    result
}

fn lost_conversation_line(tail: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(tail);
    text.lines().rev().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        (lower.contains("conversation") && lower.contains("not found"))
            .then(|| line.trim().to_string())
    })
}

/// Inspect this attempt's raw tail, including a final unterminated line.
fn background_stall(tail: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(tail);
    let last = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("");
    let count = last
        .strip_prefix("root agent idle; waiting for ")
        .and_then(|s| s.strip_suffix(" background task(s) to finish"))
        .and_then(|s| s.parse::<usize>().ok());
    count.filter(|n| *n > 0).map(|_| last.to_owned())
}

#[cfg(test)]
#[path = "launch_seat_tests.rs"]
mod seat_tests;
