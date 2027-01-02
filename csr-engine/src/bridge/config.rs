use super::schema::*;
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use toml::{de::DeTable, Value};

pub struct Resolved {
    pub config: Config,
    pub values: Value,
    pub sources: BTreeMap<String, String>,
}

pub fn repo_root(worktree: &Path) -> Result<PathBuf> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(worktree)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    super::run_state::scrub_git_repo_env(&mut cmd);
    let out = cmd.output()?;
    ensure!(
        out.status.success(),
        "{} is outside a Git repository",
        worktree.display()
    );
    let git = PathBuf::from(String::from_utf8(out.stdout)?.trim_end());
    Ok(git
        .parent()
        .context("git common directory has no parent")?
        .to_owned())
}

fn positions(
    table: &DeTable<'_>,
    prefix: &str,
    path: &Path,
    input: &str,
    sources: &mut BTreeMap<String, String>,
) -> Result<()> {
    for (key, value) in table {
        let line = input[..key.span().start]
            .bytes()
            .filter(|b| *b == b'\n')
            .count()
            + 1;
        let key = key.get_ref().as_ref();
        ensure!(
            !key.contains('.') && !key.is_empty(),
            "{}:{line}: invalid key {key:?}",
            path.display()
        );
        let name = if prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{prefix}.{key}")
        };
        sources.insert(name.clone(), format!("{}:{line}", path.display()));
        if let Some(children) = value.get_ref().as_table() {
            positions(children, &name, path, input, sources)?;
        }
    }
    Ok(())
}

fn read(path: &Path, sources: &mut BTreeMap<String, String>) -> Result<(String, Value)> {
    let input = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let table = DeTable::parse(&input).with_context(|| path.display().to_string())?;
    positions(table.get_ref(), "", path, &input, sources)?;
    let v = toml::from_str(&input)?;
    Ok((input, v))
}

fn merge(
    base: &mut Value,
    patch: &Value,
    path: &mut Vec<String>,
    src: &BTreeMap<String, String>,
) -> Result<()> {
    let key = path.join(".");
    let loc = src.get(&key).map(String::as_str).unwrap_or("repo file");
    let parts: Vec<_> = path.iter().map(String::as_str).collect();
    if let (Some(a), Some(b)) = (base.as_table_mut(), patch.as_table()) {
        for (name, value) in b {
            path.push(name.clone());
            let k = path.join(".");
            let dst = a
                .get_mut(name)
                .ok_or_else(|| anyhow!("{}: {k}: repo cannot add a key", src[&k]))?;
            merge(dst, value, path, src)?;
            path.pop();
        }
        return Ok(());
    }
    let allowed = match parts.as_slice() {
        ["lanes", _, "grants", _] => patch
            .as_array()
            .zip(base.as_array())
            .is_some_and(|(p, b)| p.iter().all(|v| b.contains(v))),
        ["lanes", _, "max_live"] | ["safety", "max_live_runs"] => patch
            .as_integer()
            .zip(base.as_integer())
            .is_some_and(|(p, b)| (0..=b).contains(&p)),
        ["lanes", _, "kit"] => patch.is_str(),
        _ => base == patch,
    };
    ensure!(
        allowed,
        "{loc}: {key}: repo override widens or changes protected configuration"
    );
    *base = patch.clone();
    Ok(())
}

pub fn executable(value: &str) -> bool {
    let exec = |p: PathBuf| {
        fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if value.contains('/') || value.starts_with('~') {
        return Path::new(value).is_absolute() && exec(value.into());
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.is_absolute() && exec(d.join(value))))
}

pub fn forbidden(s: &Safety, arg: &str) -> bool {
    [
        "--dangerously-skip-permissions",
        "--dangerously-bypass-hook-trust",
        "--no-verify",
        "--headed",
    ]
    .into_iter()
    .chain(s.forbid_args.iter().map(String::as_str))
    .any(|bad| {
        arg.split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '=' | ';' | '|' | '&'))
            .any(|word| word == bad)
    })
}

pub fn valid_grant(s: &Safety, kind: &str, value: &str) -> bool {
    matches!(
        kind,
        "command" | "mcp" | "read_file" | "write_file" | "read_url"
    ) && !value.trim().is_empty()
        && value.trim() == value
        && !value.contains(['*', '?', '(', ')', '\n', '\r'])
        && value != "/"
        && !s.forbid_grants.contains(&format!("{kind}({value})"))
        && (!matches!(kind, "read_file" | "write_file")
            || Path::new(value).is_absolute()
            || value.starts_with("{worktree}/"))
}

fn validate(c: &Config, src: &BTreeMap<String, String>) -> Result<()> {
    let check = |key: String, good: bool, why: &str| -> Result<()> {
        ensure!(
            good,
            "{}: {key}: {why}",
            src.get(&key).map(String::as_str).unwrap_or("bridge.toml")
        );
        Ok(())
    };
    check("schema".into(), c.schema == 1, "expected schema 1")?;
    for (field, positive) in [
        ("output_tokens", c.safety.loop_guard.output_tokens > 0),
        ("input_tokens", c.safety.loop_guard.input_tokens > 0),
        ("repeated_lines", c.safety.loop_guard.repeated_lines > 0),
    ] {
        check(
            format!("safety.loop_guard.{field}"),
            positive,
            "expected positive limit",
        )?;
    }
    check(
        "defaults.auto_handoff_margin_pct".into(),
        (0.0..=100.0).contains(&c.defaults.auto_handoff_margin_pct),
        "expected percent",
    )?;
    for (field, on) in [
        (
            "one_implementer_per_worktree",
            c.safety.one_implementer_per_worktree,
        ),
        ("stop_only_own_pid", c.safety.stop_only_own_pid),
    ] {
        check(
            format!("safety.{field}"),
            on,
            "required run ownership protection",
        )?;
    }
    check(
        "defaults.timezone".into(),
        Path::new(&c.defaults.timezone)
            .components()
            .all(|p| matches!(p, std::path::Component::Normal(_)))
            && Path::new("/usr/share/zoneinfo")
                .join(&c.defaults.timezone)
                .is_file(),
        "unknown timezone",
    )?;
    check(
        "defaults.watch_poll_secs".into(),
        c.defaults.watch_poll_secs > 0,
        "expected positive interval",
    )?;
    let argv = |key: String, args: &[String]| {
        check(
            key,
            !args.is_empty() && !args.iter().any(|a| forbidden(&c.safety, a)),
            "empty command or forbidden argument",
        )
    };
    for (name, k) in &c.kits {
        for (field, v) in [("rules", &k.rules), ("kickoff", &k.kickoff)] {
            check(
                format!("kits.{name}.{field}"),
                Path::new(v).is_absolute(),
                "expected absolute local path",
            )?;
        }
        check(
            format!("kits.{name}.studio"),
            matches!(k.studio.as_str(), "builder" | "none"),
            "expected builder or none",
        )?;
    }
    for (name, l) in &c.lanes {
        let k = |s: &str| format!("lanes.{name}.{s}");
        check(
            k("binary"),
            executable(&l.binary),
            "expected executable on disk",
        )?;
        if let Some(builder) = &l.builder {
            check(
                k("builder"),
                c.builders.contains_key(builder),
                "unknown builder",
            )?;
        }
        if let Some((field, why)) = super::api_lane::problem(l) {
            check(k(field), false, why)?;
        }
        if super::api_lane::is_api(l) {
            check(
                k("gates"),
                l.gates
                    .iter()
                    .any(|g| matches!(c.gates.get(g), Some(Gate::Credit { .. }))),
                "an API lane needs a gate of kind = \"credit\"",
            )?;
        }
        check(k("kit"), c.kits.contains_key(&l.kit), "unknown kit")?;
        let kit = &c.kits[&l.kit];
        if l.builder.is_some() {
            check(
                k("kit"),
                kit.studio == "builder",
                "lane with builder requires a kit with studio = \"builder\"",
            )?;
        } else {
            check(
                k("kit"),
                kit.studio == "none",
                "lane without builder requires a kit with studio = \"none\"",
            )?;
        }
        check(
            k("gates"),
            l.gates.iter().all(|g| c.gates.contains_key(g)),
            "unknown gate",
        )?;
        check(
            k("budget"),
            l.budget.is_none_or(super::budget::valid_points),
            "expected budget between 0 and 100 percentage points",
        )?;
        if l.builder.is_none() {
            check(
                k("gates"),
                !l.gates
                    .iter()
                    .any(|g| matches!(c.gates.get(g), Some(Gate::BuilderFree { .. }))),
                "builder_free gate is not allowed on a lane without a builder",
            )?;
        }
        check(
            k("args"),
            !l.args.iter().any(|a| {
                forbidden(&c.safety, a)
                    || a.contains("bypassPermissions")
                    || a == "--last"
                    || (l.provider == Provider::Agy && a.split('=').next() == Some("--effort"))
            }),
            "forbidden argument",
        )?;
        check(
            k("effort"),
            l.provider != Provider::Agy || l.effort.is_none(),
            "agy model includes effort",
        )?;
        if let Model::Resolve { resolve } = &l.model {
            argv(k("model.resolve"), resolve)?;
            check(
                k("model.resolve"),
                executable(&resolve[0]),
                "expected resolver executable",
            )?;
        }
        for (kind, v) in l.grants.iter() {
            check(
                k(&format!("grants.{kind}")),
                valid_grant(&c.safety, kind, v),
                "forbidden or wildcard grant",
            )?;
        }
        if let Some(lg) = l.loop_guard {
            for (field, positive) in [
                ("output_tokens", lg.output_tokens > 0),
                ("input_tokens", lg.input_tokens > 0),
                ("repeated_lines", lg.repeated_lines > 0),
            ] {
                check(
                    k(&format!("loop_guard.{field}")),
                    positive,
                    "expected positive limit",
                )?;
            }
        }
    }
    for (name, g) in &c.gates {
        let k = |s: &str| format!("gates.{name}.{s}");
        match g {
            Gate::Command {
                argv: a,
                when,
                min_left_pct,
                group,
                ..
            } => {
                argv(k("argv"), a)?;
                check(k("argv"), executable(&a[0]), "expected executable")?;
                check(
                    k("min_left_pct"),
                    min_left_pct.is_none_or(|pct| (0.0..=100.0).contains(&pct)),
                    "expected percent",
                )?;
                check(
                    k("group"),
                    group.as_deref().is_none_or(super::budget::is_meter_group),
                    "expected one of: Claude, Codex, Gemini Models, Claude and GPT models",
                )?;
                check(
                    k("when"),
                    !when.is_empty()
                        && when
                            .iter()
                            .all(|v| matches!(v.as_str(), "before" | "after")),
                    "invalid gate phase",
                )?;
            }
            Gate::BuilderFree { builder, .. } => check(
                k("builder"),
                c.builders.contains_key(builder),
                "unknown builder",
            )?,
            Gate::Reading { min_left_pct, .. } => check(
                k("min_left_pct"),
                (0.0..=100.0).contains(min_left_pct),
                "expected percent",
            )?,
            Gate::Credit { min_left_usd } => check(
                k("min_left_usd"),
                min_left_usd.is_finite() && *min_left_usd >= 0.,
                "expected dollars",
            )?,
        }
    }
    for (name, b) in &c.builders {
        let k = |s: &str| format!("builders.{name}.{s}");
        argv(k("sync"), &b.sync)?;
        argv(k("slot"), &b.slot)?;
        check(k("sync"), executable(&b.sync[0]), "expected executable")?;
        for (field, v) in [
            ("remote_root", &b.remote_root),
            ("commit_repo", &b.commit_repo),
            ("release_dir", &b.release_dir),
        ] {
            check(
                k(field),
                v.starts_with("~/") || Path::new(v).is_absolute(),
                "expected remote path",
            )?;
        }
    }
    for (name, r) in &c.recipes {
        let k = |s: &str| format!("recipes.{name}.{s}");
        check(
            k("from_builder"),
            c.builders.contains_key(&r.from_builder),
            "unknown builder",
        )?;
        for (field, v) in [("target", &r.target), ("backup_dir", &r.backup_dir)] {
            check(
                k(field),
                Path::new(v).is_absolute(),
                "expected absolute local path",
            )?;
        }
        argv(k("restart"), &r.restart)?;
        check(
            k("artifact"),
            r.artifact == "release_dir",
            "expected release_dir",
        )?;
        check(
            k("verify_sha256"),
            r.verify_sha256 == "from-report",
            "expected from-report",
        )?;
        check(k("mode"), r.mode == "0755", "expected 0755")?;
        let fields = toml::Value::try_from(r)?;
        for (field, value) in fields.as_table().unwrap() {
            if let Some(s) = value.as_str() {
                check(k(field), !forbidden(&c.safety, s), "forbidden argument")?;
            }
        }
    }
    Ok(())
}

pub fn load(keep: &Path, repo: &Path) -> Result<Resolved> {
    let path = keep.join("bridge.toml");
    let mut sources = BTreeMap::new();
    let (input, mut values) = read(&path, &mut sources)?;
    let original: Config = toml::from_str(&input).with_context(|| path.display().to_string())?;
    validate(&original, &sources)?;
    let overlay = repo.join(".csr/bridge.toml");
    if overlay.try_exists()? {
        let mut more = BTreeMap::new();
        let (_, patch) = read(&overlay, &mut more)?;
        if let Some(loc) = more.get("recipes") {
            bail!("{loc}: recipes: permitted only in the owner's file")
        }
        merge(&mut values, &patch, &mut Vec::new(), &more)?;
        sources.extend(more);
    }
    let config = values.clone().try_into()?;
    validate(&config, &sources)?;
    Ok(Resolved {
        config,
        values,
        sources,
    })
}

pub fn warnings(c: &Config) -> Vec<String> {
    if super::lead::seat::seat_enabled() {
        return Vec::new();
    }
    c.lanes
        .iter()
        .filter(|(_, l)| l.job == Some(super::routing::Job::Lead))
        .map(|(name, _)| {
            format!(
                "warning: lanes.{name}.job: this lane runs as an ordinary worker in {}",
                env!("CARGO_PKG_VERSION")
            )
        })
        .collect()
}

pub fn check(keep: &Path, cwd: &Path) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    check_to(keep, cwd, &mut stdout)
}

pub fn check_to(keep: &Path, cwd: &Path, out: &mut impl std::io::Write) -> Result<()> {
    let r = load(keep, &repo_root(cwd)?)?;
    for warning in warnings(&r.config) {
        writeln!(out, "{warning}")?;
    }
    for (k, loc) in &r.sources {
        let mut v = &r.values;
        for part in k.split('.') {
            v = &v[part];
        }
        if !v.is_table() {
            writeln!(out, "{k} = {v}    # {loc}")?;
        }
    }
    let policy = super::lead::policy::Policy::load(keep)?;
    let policy_path = super::lead::policy::path(keep);
    let src = if policy_path.is_file() {
        policy_path.display().to_string()
    } else {
        "compiled default".to_owned()
    };
    writeln!(
        out,
        "lead_policy.ladder.lead_min_rung = {}    # {src}",
        policy.ladder.lead_min_rung
    )?;
    writeln!(
        out,
        "lead_policy.election.prefer_mode = {:?}    # {src}",
        policy.election.prefer_mode
    )?;
    writeln!(
        out,
        "lead_policy.election.min_term_secs = {}    # {src}",
        policy.election.min_term_secs
    )?;
    writeln!(
        out,
        "lead_policy.election.challenge = false    # not configurable: a live lead keeps its seat"
    )?;
    writeln!(
        out,
        "lead_policy.lease = claude_1h:{} claude_5m:{} codex:{} agy:{} default:{}    # {src}",
        policy.lease.claude_1h,
        policy.lease.claude_5m,
        policy.lease.codex,
        policy.lease.agy,
        policy.lease.default
    )?;
    writeln!(
        out,
        "lead_policy.seat = settle:{} gap:{} max_wakes_per_hour:{} loop_input_tokens:{}    # {src}",
        policy.seat.settle_secs,
        policy.seat.min_gap_secs,
        policy.seat.max_wakes_per_hour,
        policy.seat.loop_input_tokens
    )?;
    Ok(())
}
