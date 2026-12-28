use super::{fs, Fixture, Value};
use csr_engine::bridge::{item::Provider, scope};
use serde_json::json;
use std::path::Path;
use std::process::Command;

const SID: &str = "8769772b-0000-4000-8000-000000000001";

/// A hook gives git 150 ms, which a busy computer can use up. This git says where the fixture's
/// repository is from what the real one said before; everything else goes to the real one.
fn quick_git(f: &Fixture) {
    let ask = "rev-parse --path-format=absolute --show-toplevel --git-common-dir";
    let mut real = Command::new("git");
    real.arg("-C").arg(&f.repo).args(ask.split(' '));
    let place = super::ok(real.output().unwrap());
    let (repo, place) = (f.repo.display(), place.trim().replace('\n', "' '"));
    let quick = format!("'-C {repo} {ask}') printf '%s\\n' '{place}';;");
    let body = format!("case \"$*\" in\n{quick}\n*) exec /usr/bin/git \"$@\";;\nesac");
    super::script(&f.root.join("git"), &body);
}

fn fixture() -> Fixture {
    let f = Fixture::new();
    quick_git(&f);
    rusqlite::Connection::open(f.root.join(".claude-self-reflect/csr-engine.db"))
        .unwrap()
        .execute_batch(include_str!("../fixtures/companion/home.sql"))
        .unwrap();
    scope::set_enabled(&f.keep, true, "fixture", &[Provider::Claude, Provider::Agy]).unwrap();
    f
}

fn registry(f: &Fixture, pid: u32, name: &str, source: &str, since: i64) {
    let dir = f.root.join(".claude/sessions");
    fs::create_dir_all(&dir).unwrap();
    let entry = json!({"sessionId": SID, "name": name, "nameSource": source, "nameSince": since});
    fs::write(dir.join(format!("{pid}.json")), entry.to_string()).unwrap();
}

fn join(f: &Fixture) {
    f.call(&["join", "--provider", "claude", "--session", SID]);
}

fn agree(f: &Fixture, expected: &str) {
    agree_with_masthead(f, expected, expected);
}

fn agree_with_masthead(f: &Fixture, expected: &str, handle: &str) {
    let team: Value = serde_json::from_str(&f.call(&["team", "--json"])).unwrap();
    let me = team["team"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session"] == SID)
        .unwrap();
    assert_eq!(me["name"], expected);
    let brief: Value =
        serde_json::from_str(&f.call(&["brief", "--session", &format!("claude:{SID}"), "--json"]))
            .unwrap();
    assert_eq!(brief["you"]["name"], expected);
    let heading = pane_heading(f, &f.repo);
    assert!(heading.contains(handle), "{heading}");
}

fn engine(f: &Fixture, cwd: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
    cmd.env("HOME", &f.root)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", f.root.display()),
        )
        .env("CLAUDE_CONFIG_DIR", f.root.join(".claude"))
        .env_remove("CSR_NO_BRIDGE")
        .env_remove("CSR_BRIDGE_RUN")
        .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
        .current_dir(cwd);
    cmd
}

fn pane_heading(f: &Fixture, cwd: &Path) -> String {
    let frame = super::ok(
        engine(f, cwd)
            .args([
                "companion",
                "pane",
                "--sid",
                SID,
                "--frame",
                "--cols",
                "35",
                "--rows",
                "30",
            ])
            .output()
            .unwrap(),
    );
    frame.lines().next().unwrap_or_default().into()
}

fn hook(f: &Fixture, cwd: &Path, event: &str) -> String {
    hook_with_prompt(f, cwd, event, "check the room")
}

fn hook_with_prompt(f: &Fixture, cwd: &Path, event: &str, prompt: &str) -> String {
    let transcript = f
        .root
        .join(".claude/projects/repo")
        .join(format!("{SID}.jsonl"));
    hook_with_transcript(f, cwd, event, prompt, &transcript)
}

fn hook_with_transcript(
    f: &Fixture,
    cwd: &Path,
    event: &str,
    prompt: &str,
    transcript: &Path,
) -> String {
    let input = f.root.join("hook-input.json");
    fs::write(
        &input,
        json!({"prompt":prompt, "session_id":SID, "cwd":cwd, "transcript_path":transcript})
            .to_string(),
    )
    .unwrap();
    super::ok(
        engine(f, cwd)
            .args(["hook", event, "--db-path"])
            .arg(f.root.join(".claude-self-reflect/csr-engine.db"))
            .stdin(fs::File::open(input).unwrap())
            .output()
            .unwrap(),
    )
}

#[test]
fn joined_native_handle_and_later_rename_survive_auto_titles_and_late_captures() {
    let f = fixture();
    registry(&f, 1002, "csr-engine-4e", "derived", 300);
    join(&f);
    registry(&f, 1002, "Auto work title", "auto", 400);
    agree(&f, "csr-engine-4e");
    registry(&f, 1001, "Bravo", "user", 20);
    agree(&f, "Bravo");
    registry(&f, 1001, "Auto work title", "auto", 410);
    registry(&f, 1002, "Stale native", "derived", 500);
    agree(&f, "Bravo");
    registry(&f, 1002, "Another auto title", "auto", 550);
    agree(&f, "Bravo");
}

#[test]
fn live_user_beats_another_pid_and_same_name_advances_the_stored_revision() {
    let f = fixture();
    registry(&f, 1001, "Bravo", "user", 1);
    // The hook sees its parent (this test process) as the host. Its PID file holds
    // a derived name for the very same session as the live explicit rename.
    registry(&f, std::process::id(), "Alpha", "derived", 2);
    join(&f);
    let input = f.root.join("hook-input.json");
    fs::write(
        &input,
        json!({"prompt":"check the room", "session_id":SID, "cwd": f.repo}).to_string(),
    )
    .unwrap();
    let hook = super::ok(
        engine(&f, &f.repo)
            .args(["hook", "prompt-submit", "--db-path"])
            .arg(f.root.join(".claude-self-reflect/csr-engine.db"))
            .stdin(fs::File::open(input).unwrap())
            .output()
            .unwrap(),
    );
    assert!(hook.contains("You: Bravo"), "{hook}");
    registry(&f, 1001, "Bravo", "user", 3);
    agree(&f, "Bravo");
    registry(&f, 1001, "Alpha", "user", 2);
    agree(&f, "Alpha");
    registry(&f, 1001, "Auto title", "auto", 8);
    agree(&f, "Bravo");
}

#[test]
fn never_observing_a_handle_leaves_the_session_id_fallback() {
    let f = fixture();
    registry(&f, 1001, "Autogenerated", "auto", 5);
    join(&f);
    agree_with_masthead(&f, "Autogenerated", "claude-8769");
    fs::remove_file(f.root.join(".claude/sessions/1001.json")).unwrap();
    agree(&f, "claude-8769");
}

#[test]
fn stored_user_beats_an_older_transcript_in_cold_brief_and_team() {
    let f = fixture();
    registry(&f, 1001, "Bravo", "user", 20);
    join(&f);
    fs::remove_file(f.root.join(".claude/sessions/1001.json")).unwrap();
    let projects = f.root.join(".claude/projects/repo");
    fs::create_dir_all(&projects).unwrap();
    fs::write(
        projects.join(format!("{SID}.jsonl")),
        r#"{"type":"custom-title","customTitle":"Alpha"}"#,
    )
    .unwrap();
    let first = hook(&f, &f.repo, "prompt-submit");
    assert!(first.contains("You: Bravo"), "{first}");
    agree(&f, "Bravo");
}

fn ordered_entries(f: &Fixture, first: Value, second: Value) {
    let dir = f.root.join(".claude/sessions");
    fs::create_dir_all(&dir).unwrap();
    for file in ["1001.json", "1002.json"] {
        fs::write(dir.join(file), "{}").unwrap();
    }
    for (entry, mut value) in fs::read_dir(dir).unwrap().zip([first, second]) {
        value["sessionId"] = SID.into();
        fs::write(entry.unwrap().path(), value.to_string()).unwrap();
    }
}

#[test]
fn first_auto_registry_entry_then_dream_then_id_match_the_release() {
    let f = fixture();
    ordered_entries(
        &f,
        json!({"name":"Roadmap","nameSource":"auto"}),
        json!({"name":"Legacy"}),
    );
    join(&f);
    agree_with_masthead(&f, "Roadmap", "claude-8769");
    fs::remove_dir_all(f.root.join(".claude/sessions")).unwrap();
    csr_engine::bridge::team::write_dream_name(&f.keep, SID, "Lantern", 1.).unwrap();
    agree_with_masthead(&f, "Lantern", "claude-8769");
}

#[test]
fn first_unclassified_entry_is_only_the_brief_and_team_fallback() {
    let f = fixture();
    ordered_entries(
        &f,
        json!({"name":"Legacy"}),
        json!({"name":"Roadmap","nameSource":"auto"}),
    );
    join(&f);
    agree_with_masthead(&f, "Legacy", "claude-8769");
}

#[test]
fn unversioned_derived_beats_an_earlier_unclassified_entry() {
    let f = fixture();
    ordered_entries(
        &f,
        json!({"name":"Legacy"}),
        json!({"name":"Native","nameSource":"derived"}),
    );
    join(&f);
    agree(&f, "Native");
}

#[test]
fn brief_and_team_rank_derived_revisions_and_transcript_titles() {
    let f = fixture();
    registry(&f, 1001, "Native", "derived", 10);
    join(&f);
    registry(&f, 1001, "Stale", "derived", 2);
    agree(&f, "Native");
    registry(&f, 1001, "New", "derived", 11);
    agree(&f, "New");
    fs::remove_file(f.root.join(".claude/sessions/1001.json")).unwrap();
    let projects = f.root.join(".claude/projects/repo");
    fs::create_dir_all(&projects).unwrap();
    let transcript = projects.join(format!("{SID}.jsonl"));
    fs::write(
        &transcript,
        r#"{"type":"custom-title","customTitle":"Rename"}"#,
    )
    .unwrap();
    agree(&f, "Rename");

    let cold = fixture();
    join(&cold);
    let dir = cold.root.join(".claude/projects/repo");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{SID}.jsonl")),
        r#"{"type":"ai-title","aiTitle":"Title"}"#,
    )
    .unwrap();
    csr_engine::bridge::team::write_dream_name(&cold.keep, SID, "Lantern", 1.).unwrap();
    let delivered = hook(&cold, &cold.repo, "prompt-submit");
    assert!(delivered.contains("You: Lantern ("), "{delivered}");
    agree_with_masthead(&cold, "Title", "claude-8769");
}

#[test]
fn prompt_ignores_a_same_sid_transcript_outside_claude_projects() {
    let f = fixture();
    registry(&f, 1001, "Native", "derived", 10);
    join(&f);
    registry(&f, 1001, "Roadmap", "auto", 11);
    let projects = f.root.join(".claude/projects/repo");
    fs::create_dir_all(&projects).unwrap();
    let filename = format!("{SID}.jsonl");
    fs::write(
        projects.join(&filename),
        r#"{"type":"custom-title","customTitle":"Bravo"}"#,
    )
    .unwrap();
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let unrelated = tmp.path().join(filename);
    fs::write(
        &unrelated,
        r#"{"type":"custom-title","customTitle":"Other"}"#,
    )
    .unwrap();
    let delivered =
        hook_with_transcript(&f, &f.repo, "prompt-submit", "check the room", &unrelated);
    assert!(delivered.contains("You: Native ("), "{delivered}");
    agree(&f, "Bravo");
}

#[test]
fn transcript_rename_beats_a_derived_pin_after_the_registry_auto_titles() {
    let f = fixture();
    registry(&f, 1001, "Native", "derived", 10);
    join(&f);
    registry(&f, 1001, "Roadmap", "auto", 11);
    let dir = f.root.join(".claude/projects/repo");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{SID}.jsonl")),
        r#"{"type":"custom-title","customTitle":"Bravo"}"#,
    )
    .unwrap();
    let delivered = hook(&f, &f.repo, "prompt-submit");
    let (name, _) = delivered
        .split_once("You: ")
        .and_then(|(_, rest)| rest.split_once(" ("))
        .unwrap_or_else(|| panic!("missing viewer in prompt brief: {delivered}"));
    assert_eq!(name, "Bravo", "{delivered}");
    agree(&f, name);
}

#[test]
fn team_json_preserves_spaces_inside_transcript_rename() {
    let f = fixture();
    join(&f);
    let dir = f.root.join(".claude/projects/repo");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{SID}.jsonl")),
        r#"{"type":"custom-title","customTitle":"Release  Plan"}"#,
    )
    .unwrap();
    let team: Value = serde_json::from_str(&f.call(&["team", "--json"])).unwrap();
    let member = team["team"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session"] == SID)
        .unwrap();
    assert_eq!(member["name"], "Release  Plan");
}

#[test]
fn goals_sheet_and_frame_resolve_new_names_without_updating_the_pin() {
    use clap::Parser;
    use csr_engine::companion::{cli::PaneArgs, pane::Pane, paths::Paths};

    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        pane: PaneArgs,
    }

    let f = fixture();
    registry(&f, 1001, "Earlier", "user", 1);
    join(&f);
    let path = f.keep.join("companion.db");
    let stored = || {
        let db = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row(
            "SELECT value FROM kv WHERE sid = ?1 AND key = 'claudeRegistryHandle'",
            [SID],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    };
    let pin = stored();
    assert_eq!(
        serde_json::from_str::<Value>(&pin).unwrap(),
        json!([2, 1, "Earlier"])
    );
    let before = fs::read(&path).unwrap();
    let assert_unchanged = || {
        assert_eq!(stored(), pin);
        assert_eq!(fs::read(&path).unwrap(), before);
    };
    let mut args = Args::parse_from(["pane", "--watch", "--page", "goals", "--sid", SID]).pane;
    args.repo.clone_from(&f.repo);
    let mut pane = Pane::new(Paths::new(f.root.clone()), &args);
    pane.pixels = false;
    let now = csr_engine::bridge::store::now_secs();
    for (rev, name) in [(2, "New name"), (3, "Newest name")] {
        registry(&f, 1001, name, "user", rev);
        let sheet = pane.frame(35, 30, now + rev as f64).join("\n");
        assert!(sheet.contains("Derived goals"), "{sheet}");
        assert_unchanged();
        let heading = pane_heading(&f, &f.repo);
        assert!(heading.contains(name), "{heading}");
        assert_unchanged();
    }
    registry(&f, 1001, "Derived", "derived", 4);
    assert!(pane_heading(&f, &f.repo).contains("Earlier"));
    assert_unchanged();
    registry(&f, 1001, "Live again", "user", 5);
    pane.key("escape");
    pane.frame(35, 30, now + 5.);
    assert_eq!(
        serde_json::from_str::<Value>(&stored()).unwrap(),
        json!([2, 5, "Live again"])
    );
}

#[test]
fn solo_frame_resolves_a_new_name_without_creating_a_pin_store() {
    let f = fixture();
    let cwd = f.root.join("solo");
    fs::create_dir(&cwd).unwrap();
    registry(&f, 1001, "Solo name", "user", 1);
    let path = f.keep.join("companion.db");
    assert!(!path.try_exists().unwrap());
    assert!(pane_heading(&f, &cwd).contains("Solo name"));
    assert!(!path.try_exists().unwrap());
}

#[test]
fn failed_capture_still_displays_the_live_user_for_that_prompt() {
    let f = fixture();
    registry(&f, 1001, "Alpha", "user", 1);
    join(&f);
    let db = rusqlite::Connection::open(f.keep.join("companion.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    registry(&f, 1001, "Bravo", "user", 2);
    let first = hook(&f, &f.repo, "prompt-submit");
    assert!(first.contains("You: Bravo"), "{first}");
    db.execute_batch("COMMIT").unwrap();
    registry(&f, 1001, "Auto title", "auto", 3);
    agree(&f, "Alpha");
}

#[test]
fn first_prompt_captures_native_before_a_solo_pane_outside_a_room() {
    assert_first_prompt_captures_native("check the room");
}

#[test]
fn first_slash_command_captures_native_before_a_solo_pane_outside_a_room() {
    assert_first_prompt_captures_native("/help");
}

fn assert_first_prompt_captures_native(prompt: &str) {
    let f = Fixture::new();
    scope::set_enabled(&f.keep, true, "fixture", &[Provider::Claude, Provider::Agy]).unwrap();
    let db_path = f.root.join(".claude-self-reflect/csr-engine.db");
    drop(csr_engine::storage::Storage::open(&db_path).unwrap());
    let cwd = f.root.join("solo");
    fs::create_dir(&cwd).unwrap();
    hook(&f, &cwd, "session-start");
    registry(&f, 1001, "Native", "derived", 10);
    hook_with_prompt(&f, &cwd, "prompt-submit", prompt);
    registry(&f, 1001, "Auto title", "auto", 11);
    assert!(pane_heading(&f, &cwd).contains("Native"));
}

#[test]
#[ignore = "manually regenerate the two Studio review images"]
fn render_native_handle_after_auto_title() {
    let f = fixture();
    registry(&f, 1001, "csr-engine-4e", "derived", 10);
    join(&f);
    registry(&f, 1001, "日本語の仕事", "auto", 11);
    let shots = Path::new("/tmp/w2-masthead-r8-shots");
    for (cols, heading) in [
        ("35", "日本語の仕事 · csr-engine-4e"),
        ("20", "日… · csr-engine-4e"),
    ] {
        let dir = shots.join(format!("{cols}x30"));
        fs::create_dir_all(&dir).unwrap();
        super::ok(
            engine(&f, &f.repo)
                .env("CSR_COMPANION_CELL", "26x58")
                .args([
                    "companion",
                    "pane",
                    "--sid",
                    SID,
                    "--cols",
                    cols,
                    "--rows",
                    "30",
                    "--now",
                    "1800000000",
                    "--png",
                ])
                .arg(&dir)
                .output()
                .unwrap(),
        );
        let frame = fs::read_to_string(dir.join("instrument-text.txt")).unwrap();
        assert!(frame.contains(heading), "{frame}");
        let path = shots.join(format!("r8-after-{cols}x30.png"));
        fs::copy(dir.join("instrument-dark.png"), &path).unwrap();
        println!("{}", path.display());
    }
}

#[cfg(unix)]
#[test]
fn first_prompt_retries_the_busy_capture_before_auto_replaces_bravo() {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};
    let f = fixture();
    registry(&f, 1001, "Alpha", "user", 1);
    join(&f);
    let path = f.root.join(".claude/sessions/1001.json");
    fs::remove_file(&path).unwrap();
    assert!(Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let lock = rusqlite::Connection::open(f.keep.join("companion.db")).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    // The FIFO handshake waits for the hook to read its snapshot. Release the
    // writer six milliseconds after that read instead of timing process startup.
    let writer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut fifo = loop {
            match fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
            {
                Ok(file) => break file,
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("waiting for the hook to read the registry: {e}"),
            }
        };
        fs::remove_file(&path).unwrap();
        let bravo = json!({"sessionId":SID,"name":"Bravo","nameSource":"user","nameSince":2});
        fs::write(&path, bravo.to_string()).unwrap();
        fifo.write_all(bravo.to_string().as_bytes()).unwrap();
        drop(fifo);
        std::thread::sleep(std::time::Duration::from_millis(6));
        lock.execute_batch("COMMIT").unwrap();
    });
    let first = hook(&f, &f.repo, "prompt-submit");
    writer.join().unwrap();
    assert!(first.contains("You: Bravo"), "{first}");
    registry(&f, 1001, "Auto title", "auto", 3);
    agree(&f, "Bravo");
}
