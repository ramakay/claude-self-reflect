use super::*;
use std::fs;
use std::path::PathBuf;

const NOW: f64 = 1_798_000_000.;

#[test]
fn quota_probe_has_its_own_process_group_and_no_agent_pane_identity() {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            "ps -o pgid= -p $$; printf '%s' \"${HERDR_PANE_ID-unset}\"",
        ])
        .env("HERDR_PANE_ID", "scratch:p1");
    let answer = reply(command, Duration::from_secs(3)).unwrap();
    assert!(answer.ok);
    let mut lines = answer.out.lines();
    let group: i32 = lines.next().unwrap().trim().parse().unwrap();
    assert_ne!(group, unsafe { libc::getpgrp() });
    assert_eq!(lines.next(), Some("unset"));
}

/// A stand-in agy whose sign-in is the word in `login`: `in`, `out` or `offline`. It writes each
/// start to `starts`. Where the real one opens a browser it only looks up which `open` would
/// run, and writes that to `browser` unless it is CSR's own that does nothing.
const AGY: &str = r#"#!/bin/sh
echo "$*" >> DIR/starts
login=$(cat DIR/login)
refuse() { echo "Error: $1" >&2; exit 1; }
answer() { echo "{\"status\":\"SUCCESS\",\"command\":{\"data\":$1}}"; exit 0; }
case "$*" in
  --version) cat DIR/version; exit 0;;
  "login --status")
    [ $login = in ] && exit 0
    [ $login = offline ] && refuse "could not verify saved credentials: dial tcp"
    refuse "not signed in; run 'agy login' to sign in";;
  *"usage --json")
    [ $login = in ] || refuse "Please sign in to view account usage."
    answer '{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.8}]}]}';;
esac
if [ $login != in ]; then
  case "$(command -v open)" in */no-browser/open) ;; *) echo opened >> DIR/browser;; esac
  exit 1
fi
answer '{"remaining_credits":120}'
"#;

struct Rig {
    _home: tempfile::TempDir,
    paths: Paths,
    bin: PathBuf,
}

impl Rig {
    fn new(login: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().canonicalize().unwrap();
        let paths = Paths::new(dir.clone());
        fs::create_dir_all(dir.join(".gemini/antigravity-cli/log")).unwrap();
        let bin = dir.join("agy");
        crate::exec_script::write_executable(&bin, AGY.replace("DIR", dir.to_str().unwrap()));
        let rig = Self {
            _home: home,
            paths,
            bin,
        };
        rig.write("login", login);
        rig.write("version", "1.6.4");
        rig
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.paths.home.join(name), text).unwrap();
    }

    fn lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.paths.home.join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// One reader finds the reading due; whether it got to ask.
    fn read(&self, now: f64) -> bool {
        let refresh = super::super::agy::claim_refresh_with(&self.paths, self.bin.clone(), now);
        refresh.map(|ask| ask()).is_some()
    }

    fn state(&self) -> Value {
        read_json(&self.paths.keep.join(FILE))["state"].clone()
    }

    fn before_run(&self) -> Result<Vec<(&'static str, OsString)>, NotStarted> {
        before_run(Command::new(&self.bin), &self.paths.keep)
    }
}

#[test]
fn a_signed_out_agy_is_asked_once_opens_nothing_and_is_asked_again_after_a_sign_in() {
    let rig = Rig::new("out");
    assert!(rig.read(super::super::agy::now_secs()));
    assert_eq!(rig.state(), "signed-out");
    // The answer is dated when it comes, which on a busy host is seconds after the question.
    let now = super::super::agy::now_secs();
    let asked = rig.lines("starts");
    assert!(!asked.iter().any(|a| a.starts_with("-p")), "{asked:?}");
    assert_eq!(rig.lines("browser"), [""; 0]);
    assert_eq!(
        words(&rig.paths.keep),
        Some(["signed out", "run agy to sign in"])
    );

    // The next readers, for hours, do not start agy at all.
    for later in [1., 30., 300., 3600., SIGNED_OUT_WAIT - 5.] {
        assert!(!rig.read(now + later), "{later}");
    }
    assert_eq!(rig.lines("starts"), asked);
    assert!(!waits(&rig.paths, now + SIGNED_OUT_WAIT + 5.));

    // The person signs in: agy's login file appears, and the next reader asks.
    rig.write("login", "in");
    rig.write(
        ".gemini/antigravity-cli/antigravity-oauth-token",
        "not a token",
    );
    assert!(waits(&rig.paths, now + 5.), "not in the first minute");
    let kept = rig.paths.keep.join(FILE);
    let mut state = read_json(&kept);
    state["at"] = json!(now - SIGNED_IN_WAIT - 1.);
    fs::write(&kept, state.to_string()).unwrap();
    assert!(rig.read(now));
    let reading = read_json(&rig.paths.keep.join("agy-usage.json"));
    assert_eq!(reading["groups"][0]["buckets"][0]["left"], 0.8);
    assert_eq!(reading["credits"], 120.);
    assert!(!kept.exists());
}

/// Other programs write to the login store all day, and a person can use agy with no Google login.
#[test]
fn a_login_store_that_keeps_moving_does_not_bring_the_question_back_every_minute() {
    let rig = Rig::new("out");
    private::ensure_dir(&rig.paths.keep, &rig.paths.keep).unwrap();
    fs::create_dir_all(rig.paths.home.join("Library/Keychains")).unwrap();
    remember(&rig.paths, Trouble::SignedOut, NOW);
    rig.write("Library/Keychains/login.keychain-db", "moved");
    for later in [61., 120., IN_USE_WAIT - 1.] {
        assert!(waits(&rig.paths, NOW + later), "{later}");
    }
    assert!(!waits(&rig.paths, NOW + IN_USE_WAIT + 1.));
}

#[test]
fn a_machine_with_no_network_is_not_called_signed_out_and_is_asked_within_the_hour() {
    let rig = Rig::new("offline");
    let now = super::super::agy::now_secs();
    assert!(rig.read(now));
    assert_eq!(rig.state(), "failed");
    assert_eq!(words(&rig.paths.keep), None);
    assert!(waits(&rig.paths, now + 60.));
    assert!(!waits(&rig.paths, now + FAILED_WAIT + 5.));
    assert_eq!(rig.lines("browser"), [""; 0]);
}

#[test]
fn an_agy_too_old_for_the_safe_question_gets_only_its_version_asked() {
    let rig = Rig::new("out");
    rig.write("version", "1.5.21");
    assert!(rig.read(super::super::agy::now_secs()));
    assert_eq!(rig.lines("starts"), ["--version"]);
    assert_eq!(rig.state(), "too-old");
    assert_eq!(
        words(&rig.paths.keep),
        Some(["agy is too old", "run agy update"])
    );
}

#[test]
fn versions_are_read_from_what_agy_prints() {
    assert_eq!(version("1.6.4\n"), Some([1, 6, 4]));
    assert_eq!(version("agy v1.5.22-beta"), Some([1, 5, 22]));
    assert_eq!(version("Welcome to agy"), None);
    assert!(NEEDED <= [1, 5, 22] && NEEDED > [1, 5, 21] && NEEDED < [1, 10, 0]);
}

#[test]
fn a_clock_set_back_does_not_hold_the_question() {
    let rig = Rig::new("out");
    private::ensure_dir(&rig.paths.keep, &rig.paths.keep).unwrap();
    remember(&rig.paths, Trouble::SignedOut, NOW);
    assert!(waits(&rig.paths, NOW + 10.));
    assert!(!waits(&rig.paths, NOW - 10.));
}

#[test]
fn a_folder_only_csr_wrote_to_does_not_count_as_agy_in_use() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".gemini/antigravity-cli");
    assert!(!used(home.path()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["settings.json", "settings.json.csr-backup-1", ".DS_Store"] {
        fs::write(dir.join(name), "{}").unwrap();
    }
    assert!(!used(home.path()));
    fs::write(dir.join("installation_id"), "x").unwrap();
    assert!(used(home.path()));
}

#[test]
fn a_run_does_not_start_signed_out_or_with_no_network_and_says_what_to_do() {
    let rig = Rig::new("out");
    let why = rig.before_run().unwrap_err();
    assert!(matches!(why, NotStarted::SignedOut));
    assert!(why.to_string().contains("Run `agy` in a terminal"), "{why}");
    rig.write("login", "offline");
    assert!(matches!(rig.before_run(), Err(NotStarted::Offline)));

    // Signed in, it starts with an `open` and `xdg-open` that do nothing.
    rig.write("login", "in");
    let quiet = rig.before_run().unwrap();
    let path = &quiet.iter().find(|(key, _)| *key == "PATH").unwrap().1;
    let first = std::env::split_paths(path).next().unwrap();
    for name in ["open", "xdg-open"] {
        let ran = Command::new(first.join(name)).arg("x").output().unwrap();
        assert!(!ran.status.success() && ran.stdout.is_empty());
    }
    // A sign-in lost between the question and the run still opens nothing.
    rig.write("login", "out");
    let mut late = Command::new(&rig.bin);
    late.args(["-p", "work"]).envs(quiet);
    assert!(!late.status().unwrap().success());
    assert_eq!(rig.lines("browser"), [""; 0]);
}

#[tokio::test]
async fn a_dream_read_does_not_start_a_signed_out_agy() {
    let rig = Rig::new("out");
    let keep = &rig.paths.keep;
    fs::create_dir_all(keep).unwrap();
    fs::write(keep.join("reader"), "neon").unwrap();
    // A reading from just before the login ended.
    let meter = json!({"at": NOW, "groups": [{"name": "Gemini Models",
        "buckets": [{"window": "weekly", "left": 0.5}]}]});
    fs::write(keep.join("agy-usage.json"), meter.to_string()).unwrap();
    let seat = super::super::neon::Seat {
        paths: rig.paths.clone(),
        binary: rig.bin.clone(),
    };
    let said = seat.ask("Read", NOW + 60.).await;
    assert_eq!(said, Err("neon-denied:Gemini signed out"));
    assert_eq!(rig.lines("starts"), ["login --status"]);
    assert_eq!(rig.lines("browser"), [""; 0]);
}
