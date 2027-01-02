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
