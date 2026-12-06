use super::{builder::Report, config, gates, run_state as state, schema::Recipe};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

fn digest(path: &Path) -> Result<String> {
    crate::format::file_sha256(path).with_context(|| format!("hash {}", path.display()))
}
fn matches_pane(argv: &str, pattern: &str) -> bool {
    let mut args = argv.split_whitespace();
    let mut wanted = pattern.split_whitespace();
    let (Some(exe), Some(name)) = (args.next(), wanted.next()) else {
        return false;
    };
    Path::new(exe).file_name().is_some_and(|n| n == name)
        && wanted.all(|word| args.next() == Some(word))
}
fn pane_processes(pattern: &str) -> Result<BTreeSet<u32>> {
    ensure!(!pattern.trim().is_empty(), "empty reload process");
    let lines = gates::output(Command::new("ps").args(["-axo", "pid=,command="]))?;
    let mut ids = BTreeSet::new();
    for line in lines.lines() {
        let Some((pid, argv)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        if matches_pane(argv, pattern) {
            ids.insert(pid.parse()?);
        }
    }
    Ok(ids)
}
fn verify(file: &Path, report: &Report, embedded: bool) -> Result<()> {
    ensure!(
        digest(file)? == report.sha,
        "verify_sha256: artifact digest mismatch"
    );
    if embedded {
        let mut f = fs::File::open(file)?;
        let mut block = [0; 65536];
        let mut tail = Vec::new();
        loop {
            let n = f.read(&mut block)?;
            if n == 0 {
                bail!(
                    "verify_embedded_sha: artifact does not contain {}",
                    report.tip
                );
            }
            tail.extend_from_slice(&block[..n]);
            if memchr::memmem::find(&tail, report.tip.as_bytes()).is_some() {
                break;
            }
            let keep = report.tip.len().saturating_sub(1);
            tail.drain(..tail.len().saturating_sub(keep));
        }
    }
    Ok(())
}

// A watching pane replaces its image with exec, preserving its PID. lsof
// matches the installed file's inode, including after an atomic replacement.
fn panes_loaded(target: &Path, pids: &BTreeSet<u32>, limit: Duration) -> Result<BTreeSet<u32>> {
    use crate::process::CommandDeadline;
    if pids.is_empty() || !target.try_exists()? {
        return Ok(BTreeSet::new());
    }
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let result = Command::new("lsof")
        .args(["-nP", "-a", "-p", &list, "-d", "txt", "-t", "--"])
        .arg(target)
        .output_with_deadline(limit)
        .context("checking loaded pane executables")?;
    ensure!(
        result.status.success() || (result.status.code() == Some(1) && result.stderr.is_empty()),
        "lsof: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let loaded = String::from_utf8(result.stdout)?
        .split_whitespace()
        .map(str::parse::<u32>)
        .collect::<Result<BTreeSet<_>, _>>()?;
    Ok(loaded.intersection(pids).copied().collect())
}
fn backup(source: &Path, dest: &Path) -> Result<()> {
    if !source.try_exists()? {
        return Ok(());
    }
    ensure!(
        source.is_file() && !source.is_symlink(),
        "backup: invalid existing target"
    );
    let parent = dest.parent().context("backup has no parent")?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    std::io::copy(&mut fs::File::open(source)?, tmp.as_file_mut())?;
    tmp.as_file()
        .set_permissions(fs::metadata(source)?.permissions())?;
    tmp.as_file().sync_all()?;
    if dest.try_exists()? {
        ensure!(
            digest(dest)? == digest(source)?,
            "backup: name already used"
        );
    } else {
        tmp.persist_noclobber(dest)?;
    }
    Ok(())
}

fn install(
    r: &Recipe,
    report: &Report,
    host: &str,
    label: &str,
    dry: bool,
    engine_keep: Option<&Path>,
) -> Result<()> {
    state::valid_name(label)?;
    ensure!(
        report.tip.len() == 40 && report.tip.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid release tip"
    );
    let backup_name = r
        .backup_name
        .replace("{label}", label)
        .replace("{tip8}", &report.tip[..8]);
    state::valid_name(&backup_name)?;
    let target = PathBuf::from(&r.target);
    let dest = Path::new(&r.backup_dir).join(backup_name);
    let source = format!("{host}:{}", report.path.trim_start_matches("~/"));
    let restart: Vec<_> = r
        .restart
        .iter()
        .map(|s| s.replace("{uid}", &unsafe { libc::getuid() }.to_string()))
        .collect();
    ensure!(!restart.is_empty(), "restart: missing command");
    println!("{} {source} -> {}\nverify sha256 {} and embedded tip {}\nbackup {}\ncodesign {} ({})\nchmod 0755 and rename\nrestart {:?}\nwait for {}",if dry{"dry-run scp"}else{"scp"},target.display(),report.sha,report.tip,dest.display(),r.codesign_identity,r.codesign_id,restart,r.wait_reload.process);
    if dry {
        return Ok(());
    }
    let parent = target.parent().context("target has no parent")?;
    let staged = tempfile::NamedTempFile::new_in(parent).context("stage artifact beside target")?;
    gates::output(Command::new("scp").args(["--", &source]).arg(staged.path())).context("scp")?;
    verify(staged.path(), report, r.verify_embedded_sha)?;
    backup(&target, &dest)?;
    gates::output(
        Command::new("codesign")
            .args([
                "--force",
                "--sign",
                &r.codesign_identity,
                "--identifier",
                &r.codesign_id,
            ])
            .arg(staged.path()),
    )
    .context("codesign")?;
    gates::output(
        Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(staged.path()),
    )
    .context("verify codesign")?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o755)).context("chmod 0755")?;
    let panes = pane_processes(&r.wait_reload.process)?;
    let timeout = Duration::from_secs(r.wait_reload.timeout_secs);
    let before = panes_loaded(&target, &panes, timeout)?;
    let dormant: Vec<_> = before
        .iter()
        .filter_map(|&pid| {
            let start = super::scope::proc_info(pid)?.started_at_us;
            let argv = state::argv(pid).ok()?;
            (matches_pane(&argv, &r.wait_reload.process)
                && argv.split_whitespace().any(|a| a == "--dormant"))
            .then_some((pid, start, argv))
        })
        .collect();
    let older: Vec<_> = panes.difference(&before).map(u32::to_string).collect();
    if !older.is_empty() {
        let description = if older.len() == 1 {
            "pane on an older build"
        } else {
            "panes on older builds"
        };
        println!("{} {description} (PID {})", older.len(), older.join(", "));
    }
    staged.as_file().sync_all()?;
    let stopped = engine_keep
        .map(crate::setup::install::prepare_install)
        .transpose()?
        .flatten();
    let swapped = staged.persist(&target);
    if let Some(daemon) = &stopped {
        gates::output(
            Command::new("launchctl")
                .arg("bootstrap")
                .arg(format!("gui/{}", unsafe { libc::getuid() }))
                .arg(&daemon.plist),
        )
        .context("restart stopped daemon")?;
    }
    swapped.context("atomic install")?;
    for (pid, start, argv) in dormant {
        if state::same_process(pid, start, &argv) {
            let pid = i32::try_from(pid)?;
            if unsafe { libc::kill(pid, libc::SIGWINCH) } != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error).context("wake dormant pane");
                }
            }
        }
    }
    let daemon_restart = restart.get(1).is_some_and(|word| word == "kickstart")
        && Path::new(&restart[0])
            .file_name()
            .is_some_and(|name| name == "launchctl")
        && stopped
            .as_ref()
            .is_some_and(|daemon| restart.last() == Some(&daemon.job));
    if !daemon_restart {
        gates::output(Command::new(&restart[0]).args(&restart[1..])).context("restart")?;
    }
    let deadline = Instant::now() + timeout;
    while !before.is_empty() {
        let now = pane_processes(&r.wait_reload.process)?;
        let remaining = before.intersection(&now).copied().collect();
        if remaining
            == panes_loaded(
                &target,
                &remaining,
                deadline.saturating_duration_since(Instant::now()),
            )?
        {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "wait_reload: timed out waiting for {} panes",
            before.len()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}
pub fn run(
    keep: &Path,
    name: &str,
    tip: Option<&str>,
    label: Option<&str>,
    dry: bool,
) -> Result<()> {
    ensure!(
        std::env::var_os("CSR_BRIDGE_RUN").is_none(),
        "recipe requires the lead"
    );
    let cwd = std::env::current_dir()?;
    super::lead::require_cwd(keep, &cwd)?;
    let repo = config::repo_root(&cwd)?;
    let c = config::load(keep, &repo)?.config;
    let r = c.recipes.get(name).context("unknown owner recipe")?;
    let tip = super::verify::resolve_tip(&cwd, tip)?;
    let b = &c.builders[&r.from_builder];
    let report: Report = if name == "install-csr-engine" {
        super::verify::for_install(keep, &tip, &b.host, &r.known_red)?
    } else {
        serde_json::from_slice(
            &fs::read(keep.join("bridge-releases").join(&tip))
                .context("read clean-tip release report")?,
        )?
    };
    ensure!(
        report.tip == tip && report.builder == b.host,
        "release report has a different tip or builder"
    );
    let host = if dry { &b.host } else { gates::host(b)? };
    install(
        r,
        &report,
        host,
        label.unwrap_or(name),
        dry,
        (name == "install-csr-engine").then_some(keep),
    )
}
