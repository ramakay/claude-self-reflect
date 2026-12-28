use super::{
    config,
    gates::{self, quote, remote_path},
    launch,
    run_state::{self as state, Run},
    schema::{Builder, Config, Gate},
};
use crate::companion::private;
use anyhow::{bail, ensure, Context, Result};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Ask the lead a numbered question and wait up to four minutes.
    Ask { slug: String, file: PathBuf },
    /// Send an outbox note to the lead.
    Note { slug: String, file: PathBuf },
    /// Sync and stream a build command in the configured builder slot.
    Build {
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Commit selected paths through the builder pre-commit hook and fast-forward.
    Commit {
        #[arg(long)]
        message: PathBuf,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Build the worker's clean tip and record the artifact and SHA-256.
    Release,
}
fn post(keep: &Path, id: &str, slug: &str, file: &Path, ask: bool) -> Result<()> {
    state::valid_name(slug)?;
    let text = state::input(file)?;
    let (answer, room) = state::update(keep, id, |r| {
        let out = r.directory.join("outbox");
        let n = fs::read_dir(out)?
            .filter_map(|e| {
                e.ok()?
                    .file_name()
                    .to_str()?
                    .split_once('-')?
                    .0
                    .parse::<usize>()
                    .ok()
            })
            .max()
            .unwrap_or(0)
            + 1;
        ensure!(n <= 999, "outbox numbers exhausted");
        state::write(r, &format!("outbox/{n:03}-{slug}.md"), &text)?;
        if !ask && slug == "ready-for-review" {
            state::write(r, "outbox/ready-for-review.md", &text)?;
        }
        r.last_item = state::emit_numbered(
            keep,
            r,
            if ask {
                super::item::ItemKind::Ask
            } else {
                super::item::ItemKind::Decision
            },
            &text,
            true,
            ask.then_some(n),
        )?;
        if ask && r.state != "stopped" {
            r.state = "waiting on lead".into();
        }
        Ok((
            r.directory.join(format!("inbox/{n:03}-answer.md")),
            r.room.clone(),
        ))
    })?;
    let projects = super::claude_agents::projects_dir().unwrap_or_default();
    let _ = super::lead::drive::tick(keep, &projects, &room, super::store::now_secs());
    if ask {
        let deadline = Instant::now() + Duration::from_secs(240);
        while Instant::now() < deadline {
            if answer.try_exists()? {
                let (text, _) = super::sanitize::scrub_bridge_text(&fs::read_to_string(answer)?)?;
                print!("{text}");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        bail!("answer pending at {}", answer.display());
    }
    Ok(())
}

struct Remote<'a> {
    host: &'a str,
    b: &'a Builder,
    r: &'a Run,
    name: String,
    root: String,
}
fn scrub_output(input: impl Read, mut output: impl Write) -> Result<()> {
    const MAX_LINE: u64 = 2 * 1024 * 1024;
    let mut input = BufReader::new(input);
    let mut scrub = super::sanitize::StreamScrub::default();
    let mut bytes = Vec::new();
    while (&mut input)
        .take(MAX_LINE + 1)
        .read_until(b'\n', &mut bytes)?
        != 0
    {
        ensure!(
            bytes.len() as u64 <= MAX_LINE,
            "oversized builder diagnostic"
        );
        let newline = bytes.last() == Some(&b'\n');
        if newline {
            bytes.pop();
        }
        let line = String::from_utf8_lossy(&bytes);
        let text = match serde_json::from_str::<serde_json::Value>(&line) {
            Ok(event) => serde_json::to_string(&scrub.event(&event)?)?,
            Err(_) => scrub.text(&line)?,
        };
        output.write_all(text.as_bytes())?;
        if newline {
            output.write_all(b"\n")?;
        }
        output.flush()?;
        bytes.clear();
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn builder_output_scrubs_private_spans_and_credentials() {
    let private = "synthetic-build-body-916";
    let credential = "Synthetic_Build-568";
    let input = format!(
        "compiled\n<private>\n{private}\n</private>\n{{\"api_key\":\"{credential}\"}}\nerror API_TOKEN={credential} visible"
    );
    let mut output = Vec::new();
    scrub_output(input.as_bytes(), &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(!output.contains(private), "private builder text persisted");
    assert!(!output.contains(credential), "builder credential persisted");
    assert!(output.starts_with("compiled\n"));
    assert!(output.ends_with(" visible"));
}

fn builder_status(cmd: &mut Command, input: Option<&str>) -> Result<()> {
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().context("missing builder stdout")?;
    let stderr = child.stderr.take().context("missing builder stderr")?;
    let code = std::thread::scope(|scope| -> Result<_> {
        let out = scope.spawn(|| scrub_output(stdout, std::io::stdout().lock()));
        let err = scope.spawn(|| scrub_output(stderr, std::io::stderr().lock()));
        let write = input.map(|text| child.stdin.take().unwrap().write_all(text.as_bytes()));
        let code = child.wait();
        out.join()
            .map_err(|_| anyhow::anyhow!("builder stdout reader failed"))??;
        err.join()
            .map_err(|_| anyhow::anyhow!("builder stderr reader failed"))??;
        let code = code?;
        // A command that fails before it reads its input closes the pipe. Its exit is the
        // reason then, not the write.
        if code.success() {
            write.transpose()?;
        }
        Ok(code)
    })?;
    ensure!(code.success(), "builder command exited {code}");
    Ok(())
}
impl<'a> Remote<'a> {
    fn open(c: &'a Config, r: &'a Run, keep: &Path) -> Result<Self> {
        let lane = c.lanes.get(&r.lane).context("lane was removed")?;
        let builder_name = lane.builder.as_deref().context("lane has no builder")?;
        let b = &c.builders[builder_name];
        let names: Vec<_> = c
            .gates
            .iter()
            .filter(|(_, g)| matches!(g,Gate::BuilderFree{builder,..} if builder == builder_name))
            .map(|(n, _)| n.clone())
            .collect();
        gates::passed(&gates::readings(c, keep, &names, &r.label, "now")?)?;
        let host = gates::host(b)?;
        let name = r
            .worktree
            .file_name()
            .and_then(|n| n.to_str())
            .context("invalid worktree name")?
            .to_owned();
        state::valid_name(&name)?;
        let root = format!("{}/{}", b.remote_root.trim_end_matches('/'), name);
        Ok(Self {
            host,
            b,
            r,
            name,
            root,
        })
    }
    fn sync(&self) -> Result<()> {
        let a: Vec<_> = self
            .b
            .sync
            .iter()
            .map(|s| launch::expand(s, self.r))
            .collect();
        builder_status(
            Command::new(&a[0])
                .args(&a[1..])
                .env("STUDIO_REQUIRED", "1")
                .env("STUDIO_HOST", self.host),
            None,
        )
    }
    fn slot(&self, dir: &str, script: &str) -> Result<Command> {
        slot(self.b, self.host, dir, script, |s| {
            launch::expand(s, self.r)
        })
    }
    fn build(&self, cmd: &[String], c: &Config) -> Result<()> {
        ensure!(
            !cmd.is_empty() && !cmd.iter().any(|a| config::forbidden(&c.safety, a)),
            "forbidden build argument"
        );
        ensure!(
            matches!(cmd[0].as_str(), "cargo" | "node" | "npm"),
            "expected cargo, node or npm build command"
        );
        self.sync()?;
        let dir = if cmd[0] == "cargo" && self.r.worktree.join("csr-engine/Cargo.toml").exists() {
            format!("{}/csr-engine", self.root)
        } else {
            self.root.clone()
        };
        let script = cmd.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" ");
        builder_status(&mut self.slot(&dir, &script)?, None)
    }
    fn commit(&self, msg: &str, files: &[PathBuf]) -> Result<()> {
        let w = &self.r.worktree;
        let (existing, removed, _) = validate_commit_files(w, msg, files, true)?;
        let base = state::git(w, &["rev-parse", "HEAD"])?;
        let prefix = launch::expand(&self.b.commit_branch_prefix, self.r);
        state::valid_name(&prefix)?;
        let repo = remote_path(&self.b.commit_repo);
        let dest = format!(
            "{}:{}",
            self.host,
            self.b.commit_repo.trim_start_matches("~/")
        );
        let mut n = 1;
        let branch = loop {
            let candidate = format!("{prefix}{n}");
            let mut git = Command::new("git");
            git.arg("-C")
                .arg(w)
                .args(["ls-remote", "--heads", &dest, &candidate]);
            if gates::output(&mut git)?.is_empty() {
                break candidate;
            }
            n += 1;
        };
        // Empty expected old value makes concurrent creation of the same ref fail.
        state::git(
            w,
            &[
                "push",
                &format!("--force-with-lease=refs/heads/{branch}:"),
                &dest,
                &format!("HEAD:refs/heads/{branch}"),
            ],
        )?;
        let remote = format!("{}/{}-commit-{n}", self.b.remote_root, self.name);
        let dir = remote_path(&remote);
        gates::output(&mut gates::ssh(
            self.host,
            &format!("git -C {repo} worktree add {dir} {}", quote(&branch)),
        ))?;
        if !existing.is_empty() {
            let mut tar = Command::new("tar")
                .arg("-C")
                .arg(w)
                .args(["-cf", "-", "--"])
                .args(&existing)
                .stdout(Stdio::piped())
                .spawn()?;
            let copy = builder_status(
                gates::ssh(self.host, &format!("tar -xf - -C {dir}"))
                    .stdin(tar.stdout.take().unwrap()),
                None,
            );
            ensure!(
                tar.wait()?.success() && copy.is_ok(),
                "file transfer failed"
            );
        }
        let words = |names: &[&str]| {
            names
                .iter()
                .map(|p| quote(&literal_pathspec(p)))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut script = String::from("set -eu\n");
        if !removed.is_empty() {
            script.push_str(&format!("git rm -- {}\n", words(&removed)));
        }
        if !existing.is_empty() {
            script.push_str(&format!("git add -- {}\n", words(&existing)));
        }
        script.push_str("git diff --cached --check\ntest -x \"$(git rev-parse --git-path hooks/pre-commit)\"\ngit commit -F -");
        builder_status(&mut self.slot(&remote, &script)?, Some(msg))
            .with_context(|| format!("commit failed in {remote}"))?;
        state::git(w, &["fetch", &dest, &branch])?;
        let tip = state::git(w, &["rev-parse", "FETCH_HEAD"])?;
        ensure!(
            state::git(w, &["rev-parse", &format!("{tip}^")])? == base
                && state::git(w, &["rev-parse", "HEAD"])? == base,
            "commit base changed"
        );
        let changed = state::git(
            w,
            &["diff", "--no-renames", "--name-only", "-z", &base, &tip],
        )?;
        for p in changed.split('\0').filter(|p| !p.is_empty()) {
            ensure!(
                existing.contains(&p) || removed.contains(&p),
                "unexpected path in builder commit: {p}"
            );
            if existing.contains(&p) {
                let object = state::git(w, &["rev-parse", &format!("{tip}:{p}")])?;
                ensure!(
                    state::git(w, &["hash-object", "--no-filters", "--", p])? == object,
                    "local and remote differ: {p}"
                );
            } else {
                ensure!(!w.join(p).try_exists()?, "deleted path reappeared: {p}");
            }
        }
        let paths: Vec<String> = files
            .iter()
            .map(|f| literal_pathspec(f.to_str().unwrap()))
            .collect();
        let mut args = vec!["restore", "--staged", "--source", &tip, "--"];
        args.extend(paths.iter().map(String::as_str));
        state::git(w, &args)?;
        state::git(w, &["merge", "--ff-only", &tip])?;
        gates::output(&mut gates::ssh(
            self.host,
            &format!(
                "git -C {repo} worktree remove {dir} && git -C {repo} update-ref -d {} {}",
                quote(&format!("refs/heads/{branch}")),
                quote(&tip)
            ),
        ))?;
        println!("{tip}");
        Ok(())
    }
    fn release(&self, keep: &Path) -> Result<()> {
        let w = &self.r.worktree;
        let status_args = release_status_args();
        let status_refs: Vec<&str> = status_args.iter().map(String::as_str).collect();
        ensure!(
            state::git(w, &status_refs)?.is_empty(),
            "release requires a clean tip"
        );
        let tip = state::git(w, &["rev-parse", "HEAD"])?;
        self.sync()?;
        let path = launch::expand(&self.b.release_dir, self.r).replace("{tip12}", &tip[..12]);
        let dest = remote_path(&path);
        let dir = if w.join("csr-engine/Cargo.toml").exists() {
            format!("{}/csr-engine", self.root)
        } else {
            self.root.clone()
        };
        let script = release_script(&tip, &dest);
        let out = gates::output(&mut self.slot(&dir, &script)?)?;
        let sha = out
            .lines()
            .last()
            .and_then(|l| l.split_whitespace().next())
            .context("missing sha256")?;
        ensure!(
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid release digest"
        );
        let report = Report {
            tip,
            sha: sha.into(),
            path,
            builder: self.b.host.clone(),
        };
        let root = keep.join("bridge-releases");
        private::write_atomic(
            &root.join(&report.tip),
            &serde_json::to_string(&report)?,
            &root,
        )?;
        println!("{}", serde_json::to_string(&report)?);
        Ok(())
    }
}
pub(super) fn slot(
    b: &Builder,
    host: &str,
    dir: &str,
    script: &str,
    expand: impl Fn(&str) -> String,
) -> Result<Command> {
    let mut args = vec!["env".into()];
    for (k, v) in &b.slot_env {
        ensure!(
            k.bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit()),
            "invalid slot environment key"
        );
        args.push(quote(&format!("{k}={v}")));
    }
    args.extend(b.slot.iter().map(|s| remote_path(&expand(s))));
    args.extend(["sh".into(), "-ec".into(), quote(script)]);
    Ok(gates::ssh(host,&format!(". \"$HOME/.cargo/env\" && export PATH=\"/opt/homebrew/bin:$HOME/.local/bin:$PATH\" && cd {} && exec {}",remote_path(dir),args.join(" "))))
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Report {
    pub tip: String,
    pub sha: String,
    pub path: String,
    pub builder: String,
}
/// Top-level worktree directories owned by the bridge harness, never committed
/// and ignored by the release clean-tree check on both laptop and builder.
const BRIDGE_WORKTREE_DIRS: [&str; 2] = [".csr", ".agents"];

fn release_status_args() -> Vec<String> {
    let mut args = vec![
        "status".into(),
        "--porcelain".into(),
        "--".into(),
        ":(top)".into(),
    ];
    for dir in BRIDGE_WORKTREE_DIRS {
        args.push(format!(":(top,exclude){dir}"));
    }
    args
}

fn release_script(tip: &str, dest: &str) -> String {
    let status_args = release_status_args()
        .iter()
        .map(|a| quote(a))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "set -eu\ntest \"$(git rev-parse HEAD)\" = {}\ntest -z \"$(git {status_args})\"\ncargo build --release --locked\nmkdir -p \"$(dirname {dest})\"\ncp \"$CARGO_TARGET_DIR/release/csr-engine\" {dest}\nshasum -a 256 {dest}",
        quote(tip),
    )
}

fn literal_pathspec(path: &str) -> String {
    format!(":(literal){path}")
}

fn validate_commit_files<'a>(
    w: &Path,
    msg: &str,
    files: &'a [PathBuf],
    require_empty_index: bool,
) -> Result<(Vec<&'a str>, Vec<&'a str>, bool)> {
    ensure!(!msg.trim().is_empty(), "empty commit message");
    ensure!(!files.is_empty(), "commit requires at least one path");
    let staged: Vec<String> = state::git(w, &["diff", "--cached", "--name-only", "-z"])?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if require_empty_index {
        ensure!(staged.is_empty(), "commit requires an empty local index");
    }
    let w_canon = w.canonicalize()?;
    let mut existing = Vec::new();
    let mut removed = Vec::new();
    for f in files {
        ensure!(
            f.components()
                .all(|p| matches!(p, Component::Normal(s) if !s.eq_ignore_ascii_case(".git")))
                && !BRIDGE_WORKTREE_DIRS.iter().any(|d| f.starts_with(d)),
            "invalid commit path {}",
            f.display()
        );
        let raw = f.to_str().context("non-UTF8 commit path")?;
        ensure!(
            !raw.starts_with(['-', ':']) && !raw.contains(['\n', '\r']),
            "invalid git path"
        );
        let spec = literal_pathspec(raw);
        if !require_empty_index {
            let overlap = staged.iter().any(|s| s == raw)
                || (!staged.is_empty()
                    && !state::git(w, &["diff", "--cached", "--name-only", "-z", "--", &spec])?
                        .is_empty());
            ensure!(!overlap, "commit path already staged: {raw}");
        }
        let path = w.join(f);
        if path.try_exists()? {
            ensure!(
                path.is_file() && !path.is_symlink() && path.canonicalize()?.starts_with(&w_canon),
                "unsupported file {}",
                path.display()
            );
            existing.push(raw);
        } else {
            state::git(w, &["ls-files", "--error-unmatch", "--", &spec])?;
            removed.push(raw);
        }
    }
    Ok((existing, removed, !staged.is_empty()))
}

fn has_head(w: &Path) -> bool {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(w)
        .args(["rev-parse", "--verify", "-q", "HEAD"]);
    state::scrub_git_repo_env(&mut cmd);
    cmd.output().is_ok_and(|o| o.status.success())
}

fn unstage_paths(w: &Path, paths: &[&str], head_exists: bool) {
    if paths.is_empty() {
        return;
    }
    let specs: Vec<String> = paths.iter().map(|p| literal_pathspec(p)).collect();
    let mut args = if head_exists {
        vec!["reset", "-q", "HEAD", "--"]
    } else {
        vec!["rm", "--cached", "-q", "--ignore-unmatch", "--"]
    };
    args.extend(specs.iter().map(String::as_str));
    let _ = state::git(w, &args);
}

fn local_commit(r: &Run, msg: &str, files: &[PathBuf]) -> Result<()> {
    let w = &r.worktree;
    let (existing, removed, has_unrelated_staged) = validate_commit_files(w, msg, files, false)?;
    let head_exists = has_head(w);
    let mut touched = Vec::with_capacity(removed.len() + existing.len());
    touched.extend(removed.iter().copied());
    touched.extend(existing.iter().copied());
    if !removed.is_empty() {
        let specs: Vec<String> = removed.iter().map(|p| literal_pathspec(p)).collect();
        let mut args = vec!["rm", "--"];
        args.extend(specs.iter().map(String::as_str));
        if let Err(e) = state::git(w, &args) {
            unstage_paths(w, &touched, head_exists);
            return Err(e);
        }
    }
    if !existing.is_empty() {
        let specs: Vec<String> = existing.iter().map(|p| literal_pathspec(p)).collect();
        let mut args = vec!["add", "--"];
        args.extend(specs.iter().map(String::as_str));
        if let Err(e) = state::git(w, &args) {
            unstage_paths(w, &touched, head_exists);
            return Err(e);
        }
    }
    let touched_specs: Vec<String> = touched.iter().map(|p| literal_pathspec(p)).collect();
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(w).args(["commit", "-F", "-"]);
    if has_unrelated_staged {
        cmd.arg("--").args(&touched_specs);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    state::scrub_git_repo_env(&mut cmd);
    let out = (|| -> Result<std::process::Output> {
        let mut child = cmd.spawn()?;
        let told = child.stdin.take().unwrap().write_all(msg.as_bytes());
        let out = child.wait_with_output()?;
        // Git runs the pre-commit hook before it reads the message. A hook that blocks at once
        // closes the pipe, and the reason is in the output, not in the write.
        if out.status.success() {
            told?;
        }
        Ok(out)
    })();
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            unstage_paths(w, &touched, head_exists);
            return Err(e);
        }
    };
    if !out.status.success() {
        unstage_paths(w, &touched, head_exists);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        let (detail, _) = super::sanitize::scrub_bridge_text(&detail)?;
        bail!("local commit failed ({}): {detail}", out.status);
    }
    println!("{}", state::git(w, &["rev-parse", "HEAD"])?);
    Ok(())
}

pub fn run(keep: &Path, cmd: &Commands) -> Result<()> {
    run_command(keep, cmd).map_err(super::sanitize::scrub_diagnostic)
}

fn run_command(keep: &Path, cmd: &Commands) -> Result<()> {
    let id = std::env::var("CSR_BRIDGE_RUN").context("agent commands require CSR_BRIDGE_RUN")?;
    let r = state::read(keep, &id)?;
    ensure!(super::scope::is_enabled(keep), "bridge disabled");
    match cmd {
        Commands::Ask { slug, file } => post(keep, &id, slug, file, true),
        Commands::Note { slug, file } => post(keep, &id, slug, file, false),
        _ => {
            let c = config::load(keep, &config::repo_root(&r.worktree)?)?.config;
            let lane = c.lanes.get(&r.lane).context("lane was removed")?;
            if lane.builder.is_none() {
                return match cmd {
                    Commands::Build { .. } => {
                        bail!(
                            "bridge build is not available: lane {} has no builder",
                            r.lane
                        )
                    }
                    Commands::Release => {
                        bail!(
                            "bridge release is not available: lane {} has no builder",
                            r.lane
                        )
                    }
                    Commands::Commit { message, files } => {
                        let guard = state::lock(&state::control(keep, &id)?.join("builder.lock"))?;
                        fs2::FileExt::lock_exclusive(&guard)?;
                        local_commit(&r, &state::input(message)?, files)
                    }
                    _ => unreachable!(),
                };
            }
            let builder = Remote::open(&c, &r, keep)?;
            let guard = state::lock(&state::control(keep, &id)?.join("builder.lock"))?;
            fs2::FileExt::lock_exclusive(&guard)?;
            match cmd {
                Commands::Build { command } => builder.build(command, &c),
                Commands::Commit { message, files } => {
                    builder.commit(&state::input(message)?, files)
                }
                Commands::Release => builder.release(keep),
                _ => unreachable!(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn git_ok(repo: &Path, args: &[&str]) -> String {
        state::git(repo, args).unwrap()
    }

    struct ReleaseFixture {
        _tmp: TempDir,
        repo: PathBuf,
        bin_dir: PathBuf,
        target_dir: PathBuf,
        dest: PathBuf,
        tip: String,
    }

    fn init_release_fixture() -> ReleaseFixture {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let repo = root.join("repo");
        let bin_dir = root.join("bin");
        let target_dir = root.join("target");
        let dest = root.join("out/csr-engine");
        fs::create_dir_all(repo.join("csr-engine")).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&target_dir).unwrap();

        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.name", "Builder"]);
        git_ok(&repo, &["config", "user.email", "builder@invalid"]);
        fs::write(repo.join("README.md"), "hello\n").unwrap();
        fs::write(
            repo.join("csr-engine/Cargo.toml"),
            "[package]\nname = \"x\"\n",
        )
        .unwrap();
        git_ok(&repo, &["add", "README.md", "csr-engine/Cargo.toml"]);
        git_ok(&repo, &["commit", "-q", "-m", "init"]);
        let tip = git_ok(&repo, &["rev-parse", "HEAD"]);

        let fake_cargo = bin_dir.join("cargo");
        crate::exec_script::write_executable(
            &fake_cargo,
            "#!/bin/sh\nset -eu\nmkdir -p \"$CARGO_TARGET_DIR/release\"\nprintf 'built-binary\\n' > \"$CARGO_TARGET_DIR/release/csr-engine\"\n",
        );

        ReleaseFixture {
            _tmp: tmp,
            repo,
            bin_dir,
            target_dir,
            dest,
            tip,
        }
    }

    fn run_release_script(f: &ReleaseFixture, cwd: &Path, tip: &str) -> std::process::Output {
        let dest_arg = quote(f.dest.to_str().unwrap());
        let script = release_script(tip, &dest_arg);
        let path_env = format!("{}:/usr/bin:/bin", f.bin_dir.display());
        let mut cmd = Command::new("sh");
        cmd.arg("-ec")
            .arg(&script)
            .current_dir(cwd)
            .env("PATH", path_env)
            .env("CARGO_TARGET_DIR", &f.target_dir);
        state::scrub_git_repo_env(&mut cmd);
        cmd.output().unwrap()
    }

    #[test]
    fn release_clean_check_ignores_bridge_run_folder_and_agents_harness() {
        let f = init_release_fixture();
        fs::create_dir_all(f.repo.join(".csr/bridge-runs/run-1")).unwrap();
        fs::write(f.repo.join(".csr/bridge-runs/run-1/brief.md"), "brief\n").unwrap();
        fs::create_dir_all(f.repo.join(".agents")).unwrap();
        fs::write(f.repo.join(".agents/hooks.json"), "{}\n").unwrap();

        let status_args = release_status_args();
        let status_refs: Vec<&str> = status_args.iter().map(String::as_str).collect();
        assert!(git_ok(&f.repo, &status_refs).is_empty());

        let out = run_release_script(&f, &f.repo.join("csr-engine"), &f.tip);
        assert!(out.status.success(), "release script failed");
        assert!(f.dest.is_file());
        let stdout = String::from_utf8_lossy(&out.stdout);
        let sha = stdout
            .lines()
            .last()
            .and_then(|l| l.split_whitespace().next())
            .unwrap();
        assert_eq!(sha.len(), 64);
        assert!(sha.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn release_clean_check_rejects_stray_file_outside_bridge_dirs() {
        let f = init_release_fixture();
        fs::create_dir_all(f.repo.join(".csr/bridge-runs/run-1")).unwrap();
        fs::write(f.repo.join(".csr/bridge-runs/run-1/brief.md"), "brief\n").unwrap();

        let status_args = release_status_args();
        let status_refs: Vec<&str> = status_args.iter().map(String::as_str).collect();

        // 1. Root untracked file must fail even when script runs from csr-engine/.
        let root_stray = f.repo.join("stray.txt");
        fs::write(&root_stray, "stray\n").unwrap();
        assert!(!git_ok(&f.repo, &status_refs).is_empty());
        let out = run_release_script(&f, &f.repo.join("csr-engine"), &f.tip);
        assert!(!out.status.success());
        assert!(!f.dest.exists());
        fs::remove_file(&root_stray).unwrap();

        // 2. Sibling prefix `.csr-stray` must not be matched by `.csr` exclusion.
        let prefix_stray = f.repo.join(".csr-stray");
        fs::write(&prefix_stray, "stray\n").unwrap();
        assert!(!git_ok(&f.repo, &status_refs).is_empty());
        let out = run_release_script(&f, &f.repo.join("csr-engine"), &f.tip);
        assert!(!out.status.success());
        assert!(!f.dest.exists());
        fs::remove_file(&prefix_stray).unwrap();

        // 3. Subdirectory untracked file must fail.
        let sub_stray = f.repo.join("csr-engine/stray.rs");
        fs::write(&sub_stray, "fn stray() {}\n").unwrap();
        assert!(!git_ok(&f.repo, &status_refs).is_empty());
        let out = run_release_script(&f, &f.repo.join("csr-engine"), &f.tip);
        assert!(!out.status.success());
        assert!(!f.dest.exists());
        fs::remove_file(&sub_stray).unwrap();

        // 4. Modified tracked file must fail.
        fs::write(f.repo.join("README.md"), "modified\n").unwrap();
        assert!(!git_ok(&f.repo, &status_refs).is_empty());
        let out = run_release_script(&f, &f.repo.join("csr-engine"), &f.tip);
        assert!(!out.status.success());
        assert!(!f.dest.exists());
    }

    /// More text than a pipe holds, so a reader that stops first always breaks the write.
    fn long_text() -> String {
        format!("feat: long message\n\n{}\n", "x".repeat(400_000))
    }

    #[test]
    fn a_commit_blocked_before_git_reads_the_message_reports_the_hook_not_the_pipe() {
        let f = init_release_fixture();
        crate::exec_script::write_executable(
            &f.repo.join(".git/hooks/pre-commit"),
            "#!/bin/sh\necho 'blocked by the hook' >&2\nexit 1\n",
        );
        fs::write(f.repo.join("new.txt"), "new\n").unwrap();
        let run: Run = serde_json::from_value(serde_json::json!({
            "id": "run", "lane": "plain", "worktree": f.repo, "directory": f.repo,
            "label": "run", "room": "room",
            "lead": {"provider":"claude","session":"lead","worktree":"/tmp"},
            "task_key": "task", "conversation": null, "provider": "codex",
            "model": "test-model", "created": 1.0, "pid": 0, "start": 0,
            "argv": "", "state": "done", "detail": "", "last_item": "",
            "grants": [], "before": [], "after": [], "attempt": 1
        }))
        .unwrap();
        let error = local_commit(&run, &long_text(), &[PathBuf::from("new.txt")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("blocked by the hook"), "{error}");
        assert_eq!(git_ok(&f.repo, &["rev-parse", "HEAD"]), f.tip);
        assert!(git_ok(&f.repo, &["diff", "--cached", "--name-only"]).is_empty());
    }

    #[test]
    fn a_builder_command_that_fails_before_it_reads_its_input_reports_its_exit() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exit 7"]);
        let error = builder_status(&mut cmd, Some(&long_text()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("builder command exited"), "{error}");
    }

    #[test]
    fn release_script_rejects_mismatched_head() {
        let f = init_release_fixture();
        fs::create_dir_all(f.repo.join(".csr/bridge-runs/run-1")).unwrap();
        fs::write(f.repo.join(".csr/bridge-runs/run-1/brief.md"), "brief\n").unwrap();

        let other_tip = "0".repeat(40);
        let out = run_release_script(&f, &f.repo.join("csr-engine"), &other_tip);
        assert!(!out.status.success());
        assert!(!f.dest.exists());
    }
}
