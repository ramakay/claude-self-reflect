//! Lead-side qualification of one commit. The stamp names the immutable copy
//! produced by its build, independently of ordinary worker release reports.
use super::{
    builder::{self, Report},
    config,
    gates::{self, quote, remote_path},
    run_state as state,
    schema::{Config, Gate, Recipe},
};
use crate::companion::private;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const RECIPE: &str = "install-csr-engine";
mod goal_replay;
const STEPS: [&str; 5] = ["fmt", "clippy", "test", "installer", "build"];

#[derive(Serialize, Deserialize)]
struct Step {
    name: String,
    started: String,
    ended: String,
    code: Option<i32>,
    failed_tests: Vec<String>,
    other_failure: bool,
}

impl Step {
    fn check(&self, allowed: &[String]) -> Result<()> {
        if self.code == Some(0) && !self.other_failure && self.failed_tests.is_empty() {
            return Ok(());
        }
        ensure!(
            self.name == "test"
                && self.code == Some(101)
                && !self.other_failure
                && !self.failed_tests.is_empty(),
            "{} failed (exit {:?})",
            self.name,
            self.code
        );
        for test in &self.failed_tests {
            ensure!(allowed.contains(test), "unexpected failed test {test}");
        }
        Ok(())
    }
}

fn result(name: &str, code: Option<i32>, output: &str, started: String, ended: String) -> Step {
    let mut failures = Vec::new();
    let mut total = 0usize;
    let mut other = false;
    if name == "test" {
        let mut in_harness = false;
        let mut summaries = 0;
        for line in output.lines() {
            let line = line.trim_start();
            if [
                "Running unittests ",
                "Running tests/",
                "Running benches/",
                "Doc-tests ",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
            {
                other |= in_harness;
                in_harness = false;
            }
            other |= line.starts_with("process didn't exit successfully:");
            if let Some(count) = line
                .strip_prefix("running ")
                .and_then(|s| s.split_whitespace().next())
            {
                in_harness |= count.parse::<usize>().is_ok();
            }
            if line.starts_with("test result: ") {
                in_harness = false;
                summaries += 1;
            }
            if let Some(test) = line
                .strip_prefix("test ")
                .and_then(|s| s.strip_suffix(" ... FAILED"))
            {
                failures.push(test.to_owned());
            }
            if line.starts_with("test result: FAILED.") {
                total += line
                    .split(';')
                    .find_map(|s| s.trim().strip_suffix(" failed")?.parse::<usize>().ok())
                    .unwrap_or(0);
            }
            if let Some(msg) = line.strip_prefix("error: ").filter(|_| !in_harness) {
                let summary = msg
                    .split_once(" targets failed:")
                    .is_some_and(|(n, rest)| n.parse::<usize>().is_ok() && rest.is_empty());
                if !msg.starts_with("test failed, to rerun pass ") && !summary {
                    other = true;
                }
            }
            other |= !in_harness && line.starts_with("error[");
        }
        other |= in_harness || summaries == 0 || total != failures.len();
    } else if name == "installer" {
        failures.extend(output.lines().filter_map(|line| {
            let failure = line.trim_start().strip_prefix("not ok ")?;
            let (_, name) = failure.split_once(" - ")?;
            Some(name.to_owned())
        }));
    }
    failures.sort();
    failures.dedup();
    Step {
        name: name.into(),
        started,
        ended,
        code,
        failed_tests: failures,
        other_failure: other,
    }
}

#[derive(Serialize, Deserialize)]
struct Stamp {
    tip: String,
    started: String,
    ended: Option<String>,
    steps: Vec<Step>,
    artifact: Option<Report>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal_observation: Option<crate::bridge::goals::measurement::Observation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal_replay_error: Option<String>,
    passed: bool,
    error: Option<String>,
}

fn stamp_path(keep: &Path, tip: &str) -> PathBuf {
    keep.join("bridge-verifications").join(tip)
}

impl Stamp {
    fn finish_goal(&mut self, replay: Result<crate::bridge::goals::measurement::Observation>) {
        match replay {
            Ok(o) => self.goal_observation = Some(o),
            Err(e) => {
                let reason = crate::bridge::item::truncate_utf8(&e.to_string(), 160).to_owned();
                println!("goal replay unavailable: {reason}");
                self.goal_replay_error = Some(reason);
            }
        }
    }
    fn artifact(&self, tip: &str, builder: &str, allowed: &[String]) -> Result<&Report> {
        ensure!(self.tip == tip, "verification stamp is for another commit");
        ensure!(
            self.steps.iter().map(|s| s.name.as_str()).eq(STEPS),
            "incomplete verification steps"
        );
        for step in &self.steps {
            step.check(allowed)?;
        }
        let report = self
            .artifact
            .as_ref()
            .context("verification artifact missing")?;
        ensure!(
            report.tip == tip && report.builder == builder,
            "verification artifact has another commit or builder"
        );
        ensure!(
            report.sha.len() == 64 && report.sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid verification sha256"
        );
        Ok(report)
    }
}

pub(super) fn for_install(
    keep: &Path,
    tip: &str,
    builder: &str,
    allowed: &[String],
) -> Result<Report> {
    let bytes =
        fs::read(stamp_path(keep, tip)).context("missing verification stamp; run bridge verify")?;
    let stamp: Stamp = serde_json::from_slice(&bytes).context("invalid verification stamp")?;
    let artifact = stamp.artifact(tip, builder, allowed)?;
    ensure!(
        stamp.passed && stamp.ended.is_some(),
        "verification did not pass: {}",
        stamp.error.as_deref().unwrap_or("incomplete")
    );
    for test in stamp.steps.iter().flat_map(|s| &s.failed_tests) {
        println!("allowed known red {test}");
    }
    Ok(artifact.clone())
}

pub(super) fn resolve_tip(work: &Path, tip: Option<&str>) -> Result<String> {
    let raw = tip.unwrap_or("HEAD");
    ensure!(
        raw == "HEAD"
            || ((7..=40).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit())),
        "expected a commit SHA"
    );
    state::git(
        work,
        &["rev-parse", "--verify", &format!("{raw}^{{commit}}")],
    )
}

fn qualify(
    work: &Path,
    keep: &Path,
    config: &Config,
    recipe: &Recipe,
    stamp: &mut Stamp,
    goals: Option<&goal_replay::Targets>,
) -> Result<()> {
    let b = &config.builders[&recipe.from_builder];
    let disk: Vec<_> = config.gates.iter().filter(|(_, gate)|matches!(gate, Gate::BuilderFree{builder,..} if builder==&recipe.from_builder)).map(|(n,_)|n.clone()).collect();
    gates::passed(&gates::readings(config, keep, &disk, "verify", "now")?)?;
    let host = gates::host(b)?;
    let name = work
        .file_name()
        .and_then(|v| v.to_str())
        .context("missing worktree name")?;
    state::valid_name(name)?;
    let unique = uuid::Uuid::new_v4();
    let tip = stamp.tip.clone();
    let expand = |s: &str| s.replace("{name}", name).replace("{tip12}", &tip[..12]);
    let repo = remote_path(&b.commit_repo);
    let tree = format!(
        "{}/{name}-verify-{unique}",
        b.remote_root.trim_end_matches('/')
    );
    let dir = remote_path(&tree);
    let ssh = |cmd: &str| gates::output(&mut gates::ssh(host, cmd));
    let reference = format!(
        "refs/heads/{}-verify-{unique}",
        expand(&b.commit_branch_prefix)
    );
    let missing = !gates::ssh(host, &format!("git -C {repo} cat-file -e {tip}^{{commit}}"))
        .status()?
        .success();
    if missing {
        let remote = format!("{host}:{}", b.commit_repo.trim_start_matches("~/"));
        gates::output(Command::new("git").arg("-C").arg(work).args([
            "push",
            "--",
            &remote,
            &format!("{tip}:{reference}"),
        ]))?;
    }
    let added = ssh(&format!("git -C {repo} worktree add --detach {dir} {tip}"));
    let unpin = if missing {
        ssh(&format!(
            "git -C {repo} update-ref -d {} {tip}",
            quote(&reference)
        ))
    } else {
        Ok(String::new())
    };
    added?;
    let result = (|| -> Result<()> {
        unpin?;
        let dest = expand(&b.release_dir);
        let parent = Path::new(&dest)
            .parent()
            .and_then(|p| p.to_str())
            .context("invalid release directory")?;
        let artifact = format!("{parent}/verified-{unique}/csr-engine");
        let path = remote_path(&artifact);
        let steps = [
            ("fmt", "cd csr-engine && cargo fmt --check".into()),
            ("clippy", "cd csr-engine && cargo clippy --release --lib --tests --locked -- -D warnings".into()),
            ("test", "cd csr-engine && cargo test --release --locked --no-fail-fast".into()),
            ("installer", "tmp=$(mktemp -d); trap 'rm -rf -- \"$tmp\"' EXIT; HOME=\"$tmp\" node --test --test-reporter=tap installer/tests/*.test.js".into()),
            ("build", format!("test \"$(git rev-parse HEAD)\" = {tip} && git diff --quiet HEAD && cd csr-engine && cargo build --release --locked && mkdir -p \"$(dirname {path})\" && cp \"$CARGO_TARGET_DIR/release/csr-engine\" {path} && shasum -a 256 {path}")),
        ];
        for (step, script) in steps {
            let mut call = builder::slot(b, host, &tree, &format!("exec 2>&1\n{script}"), expand)?;
            let started = gates::time("America/Los_Angeles")?;
            let out = call.output()?;
            let log = String::from_utf8_lossy(&out.stdout);
            let status = result(
                step,
                out.status.code(),
                &log,
                started,
                gates::time("America/Los_Angeles")?,
            );
            match status.check(&recipe.known_red) {
                Ok(()) => println!("{step} passed"),
                Err(e) => println!("{step} failed: {e}"),
            }
            if step == "build" && out.status.success() {
                let sha = log
                    .lines()
                    .last()
                    .and_then(|s| s.split_whitespace().next())
                    .context("missing artifact sha256")?;
                stamp.artifact = Some(Report {
                    tip: tip.clone(),
                    sha: sha.into(),
                    path: artifact.clone(),
                    builder: b.host.clone(),
                });
            }
            stamp.steps.push(status);
        }
        let artifact = stamp.artifact(&tip, &b.host, &recipe.known_red)?;
        if let Some(targets) = goals {
            let replay = targets.observe(
                &goal_replay::ContextOfRun {
                    config,
                    recipe,
                    tree: &tree,
                    host,
                    name,
                    run_id: unique,
                },
                artifact,
            );
            stamp.finish_goal(replay);
        }
        Ok(())
    })();
    let removed = ssh(&format!("git -C {repo} worktree remove --force {dir}"));
    result?;
    removed?;
    Ok(())
}

pub(super) fn run(keep: &Path, requested: Option<&str>) -> Result<()> {
    ensure!(
        std::env::var_os("CSR_BRIDGE_RUN").is_none(),
        "verify requires the lead"
    );
    let cwd = std::env::current_dir()?;
    super::lead::require_cwd(keep, &cwd)?;
    let work = PathBuf::from(state::git(&cwd, &["rev-parse", "--show-toplevel"])?);
    let config = config::load(keep, &config::repo_root(&work)?)?.config;
    let recipe = config
        .recipes
        .get(RECIPE)
        .context("missing install-csr-engine recipe")?;
    let tip = resolve_tip(&work, requested)?;
    let _duty = super::lead::Duty::start(keep, format!("Verify running on {}", &tip[..8]));
    let path = stamp_path(keep, &tip);
    let root = path.parent().unwrap();
    private::ensure_dir(root, root)?;
    let lock = state::lock(&path.with_extension("lock"))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    let time = || gates::time("America/Los_Angeles");
    let goals = goal_replay::Targets::selected(keep, &work).unwrap_or_else(|e| {
        println!("goal selection unavailable: {e}");
        None
    });
    let mut stamp = Stamp {
        tip: tip.clone(),
        started: time()?,
        ended: None,
        steps: vec![],
        artifact: None,
        goal_observation: None,
        goal_replay_error: None,
        passed: false,
        error: None,
    };
    let save = |s: &Stamp| -> Result<()> {
        Ok(private::write_atomic(
            &path,
            &serde_json::to_string(s)?,
            root,
        )?)
    };
    save(&stamp)?;
    let verdict = qualify(&work, keep, &config, recipe, &mut stamp, goals.as_ref());
    stamp.ended = Some(time()?);
    stamp.passed = verdict.is_ok();
    if let Err(e) = verdict {
        stamp.error = Some(format!("{e:#}"));
    }
    save(&stamp)?;
    if let Some(e) = &stamp.error {
        println!("not verified: {e}");
        bail!("verification failed");
    }
    if let Some(targets) = &goals {
        if let Err(e) = targets.record(
            &tip,
            stamp.goal_observation.as_ref(),
            stamp.goal_replay_error.as_deref(),
        ) {
            println!("goal receipt unavailable: {e}");
        } else if let Some(o) = &stamp.goal_observation {
            let r = &o.replay;
            println!(
                "{}: default {}/{}, control {}/{}, Gemma 256 {}/{}, Gemma 768 {}/{}; {} bytes; {}",
                o.producer,
                r.default,
                r.total,
                r.baseline,
                r.total,
                r.gemma256,
                r.total,
                r.gemma768,
                r.total,
                o.bytes,
                o.source
            );
        }
    }
    println!(
        "verified {} sha256 {}",
        &tip[..8],
        stamp.artifact.as_ref().unwrap().sha
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_allowed_failure_never_covers_an_aborted_test_target() {
        let log = "running 1 test\ntest known ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\nerror: test failed, to rerun pass `--test one`\n";
        let classify = |log: &str| result("test", Some(101), log, String::new(), String::new());
        assert!(classify(log).check(&["known".into()]).is_ok());
        let aborted = format!("{log}Running tests/two.rs\nrunning 1 test\nCaused by:\n  process didn't exit successfully: signal\nRunning tests/three.rs\nrunning 1 test\ntest unrelated ... ok\ntest result: ok. 1 passed; 0 failed\n");
        assert!(classify(&aborted).check(&["known".into()]).is_err());
    }
}
