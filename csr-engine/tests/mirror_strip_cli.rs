use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
};

struct Cli {
    _temp: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    db: PathBuf,
    projects: PathBuf,
}

impl Cli {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let data = temp.path().join("data");
        let db = data.join("csr-engine.db");
        let projects = temp.path().join("projects");
        fs::create_dir(&home).unwrap();
        fs::create_dir_all(projects.join("p")).unwrap();
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        // A complete PNG with enough distinct pixels to clear the run threshold.
        let pixels = image::RgbImage::from_fn(64, 64, |x, y| {
            let word = blake3::hash(&[x as u8, y as u8]);
            image::Rgb([word.as_bytes()[0], word.as_bytes()[1], word.as_bytes()[2]])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let payload = STANDARD.encode(png.into_inner());
        let line = serde_json::json!({
            "type": "user",
            "message": {"content": [{"type": "image", "source": {"type": "base64", "data": payload}}]}
        });
        fs::write(projects.join("p/first.jsonl"), format!("{line}\n")).unwrap();
        Self {
            _temp: temp,
            home,
            data,
            db,
            projects,
        }
    }

    fn command(&self, args: &[&str], keep: Option<&str>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            .env_remove("CSR_NO_MIRROR")
            .env_remove("CSR_MIRROR_KEEP_IMAGES")
            .arg("--db-path")
            .arg(&self.db)
            .arg("--projects-dir")
            .arg(&self.projects)
            .arg("mirror")
            .args(args);
        if let Some(value) = keep {
            command.env("CSR_MIRROR_KEEP_IMAGES", value);
        }
        command.output().unwrap()
    }

    fn seed(&self) {
        check(self.command(&["sync"], Some("1")), 0);
    }

    fn archive(&self) -> PathBuf {
        self.data.join("mirror/transcripts/p/first.jsonl.zst")
    }
}

fn check(output: Output, code: i32) -> String {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{stdout}\n{stderr}");
    stdout
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn collect(base: &Path, dir: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let bytes = if path.is_dir() {
                collect(base, &path, entries);
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            entries.insert(path.strip_prefix(base).unwrap().to_path_buf(), bytes);
        }
    }
    let mut entries = BTreeMap::new();
    collect(dir, dir, &mut entries);
    entries
}

#[test]
fn mirror_strip_dry_run_is_byte_identical_and_names_a_torn_tail_without_sidecars() {
    let cli = Cli::new();
    cli.seed();
    let conn = rusqlite::Connection::open(&cli.db).unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    drop(conn);
    let mirror = cli.data.join("mirror");
    fs::remove_file(mirror.join(".mirror.lock")).unwrap();
    assert!(!cli.data.join("csr-engine.db-wal").exists());
    assert!(!cli.data.join("csr-engine.db-shm").exists());

    let before = snapshot(&cli.data);
    let clean = check(cli.command(&["strip-images"], None), 0);
    assert!(clean.contains("png images: 1"), "{clean}");
    assert_eq!(snapshot(&cli.data), before);

    let frame = zstd::stream::encode_all(&b"a different whole frame\n"[..], 3).unwrap();
    let torn = &frame[..frame.len() / 2];
    fs::OpenOptions::new()
        .append(true)
        .open(cli.archive())
        .unwrap()
        .write_all(torn)
        .unwrap();
    let before = snapshot(&cli.data);
    let partial = check(cli.command(&["strip-images"], None), 3);
    assert!(partial.contains("first.jsonl.zst"), "{partial}");
    assert!(
        partial.contains(&format!("{} unverified bytes", torn.len())),
        "{partial}"
    );
    assert_eq!(snapshot(&cli.data), before);
}

#[test]
fn mirror_strip_apply_reports_retained_original_and_purges_only_with_yes() {
    let cli = Cli::new();
    cli.seed();
    let original = fs::read(cli.archive()).unwrap();
    let help = check(cli.command(&["strip-images", "--help"], None), 0);
    assert!(help.contains("Do not run uninstall or restore the data folder"));
    let refused = cli.command(&["strip-images", "--apply"], Some("0"));
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("CSR_MIRROR_KEEP_IMAGES"));
    assert_eq!(fs::read(cli.archive()).unwrap(), original);

    let applied = check(cli.command(&["strip-images", "--apply"], None), 0);
    assert!(
        applied.starts_with("Do not run uninstall or restore the data folder"),
        "{applied}"
    );
    assert!(applied.contains("Files stripped: 1. Files resumed: 0."));
    assert!(applied.contains("png images: 1"));
    let retained = fs::read_dir(cli.data.join("mirror"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b"strip-old-")
        })
        .unwrap();
    assert_eq!(
        fs::read(retained.join("p/first.jsonl.zst")).unwrap(),
        original
    );
    assert!(applied.contains("mirror strip-images --purge-old --yes"));
    let listed = check(cli.command(&["strip-images", "--purge-old"], None), 0);
    assert!(listed.contains(&retained.display().to_string()));
    assert!(retained.is_dir());
    let current = fs::read(cli.archive()).unwrap();
    check(
        cli.command(&["strip-images", "--purge-old", "--yes"], None),
        0,
    );
    assert!(!retained.exists());
    assert_eq!(fs::read(cli.archive()).unwrap(), current);
    assert!(check(cli.command(&["strip-images"], None), 0).contains("png images: 0"));
}

#[test]
fn live_record_on_this_store_refuses_a_different_or_unreadable_build() {
    let cli = Cli::new();
    cli.seed();
    let records = cli.data.join("run");
    let exe = csr_engine::binary_identity::FileIdentity::capture(Path::new(env!(
        "CARGO_BIN_EXE_csr-engine"
    )))
    .unwrap();
    let path = csr_engine::binary_identity::write_run_record(&records, "mcp_stdio", exe).unwrap();
    let good = fs::read(&path).unwrap();
    let mut old: serde_json::Value = serde_json::from_slice(&good).unwrap();
    old["git_sha"] = serde_json::json!("older-fixture");
    for (bytes, reason) in [
        (serde_json::to_vec(&old).unwrap(), "different build record"),
        (b"{".to_vec(), "unreadable build record"),
    ] {
        fs::write(&path, bytes).unwrap();
        let before = snapshot(&cli.data);
        let refused = cli.command(&["strip-images", "--apply"], None);
        assert_eq!(refused.status.code(), Some(75));
        let diagnostic = String::from_utf8_lossy(&refused.stderr);
        assert!(
            diagnostic.contains(reason) && diagnostic.contains(&std::process::id().to_string()),
            "{diagnostic}"
        );
        assert_eq!(snapshot(&cli.data), before);
    }
    fs::write(&path, good).unwrap();
    check(cli.command(&["strip-images", "--apply"], None), 0);
}

#[test]
fn status_names_paused_capture_and_the_recovery_action() {
    let cli = Cli::new();
    cli.seed();
    let work = cli.data.join("mirror/strip-work");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("PENDING"), b"fixture").unwrap();
    let mirror = cli.command(&["status"], None);
    let global = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .env_clear()
        .env("HOME", &cli.home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .arg("--db-path")
        .arg(&cli.db)
        .args(["status", "--compact"])
        .output()
        .unwrap();
    for result in [mirror, global] {
        let diagnostic = String::from_utf8_lossy(&result.stderr);
        assert!(
            diagnostic
                .lines()
                .any(|s| s.contains("Mirror capture is paused")
                    && s.contains("mirror strip-images --apply")
                    && s.contains(work.to_str().unwrap())),
            "{diagnostic}"
        );
    }
}

#[test]
fn real_second_process_holding_this_database_refuses_without_changes() {
    let cli = Cli::new();
    cli.seed();
    struct Running(Child);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let holder = Running(
        Command::new("tail")
            .args(["-n", "0", "-f"])
            .arg(&cli.db)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !csr_engine::maintenance::other_holders(&cli.db)
        .unwrap()
        .iter()
        .any(|h| h.pid == holder.0.id())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture holder never opened the temp database"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let before = snapshot(&cli.data);
    let refused = cli.command(&["strip-images", "--apply"], None);
    let reason = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(75), "{reason}");
    assert!(
        reason.contains(&holder.0.id().to_string()) && reason.contains("database or WAL open"),
        "{reason}"
    );
    assert_eq!(snapshot(&cli.data), before);
}
