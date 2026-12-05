use super::*;

const KEY: &str = "sk-ant-test-0123456789abcdef";

/// A `curl` that records its argv and stdin and answers with this status.
fn curl(dir: &Path, status: &str) -> PathBuf {
    let path = dir.join(format!("curl-{status}"));
    let body = format!(
        "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"$@\" > \"$D/argv.txt\"\ncat > \"$D/stdin.txt\"\nprintf '{{}}\\n{status}'\n"
    );
    crate::exec_script::write_executable(&path, body);
    path
}

/// A `security` that keeps what `-i` is told and answers `find-generic-password` from it.
fn security(dir: &Path) -> PathBuf {
    let path = dir.join("security");
    let body = "#!/bin/sh\nD=\"$(dirname \"$0\")\"\n\
if [ \"$1\" = \"-i\" ]; then read line; echo \"$line\" > \"$D/stored\"; exit 0; fi\n\
if [ \"$1\" = \"find-generic-password\" ]; then\n\
  [ -f \"$D/stored\" ] || exit 44\n\
  for a in $(cat \"$D/stored\"); do last=$a; done\n\
  case \"$*\" in *\" -w\") echo \"$last\";; esac\n\
  exit 0\nfi\nexit 9\n";
    crate::exec_script::write_executable(&path, body);
    path
}

fn tools(dir: &Path, status: &str) -> Tools {
    Tools {
        curl: curl(dir, status),
        security: security(dir),
    }
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()
}

#[test]
fn each_http_status_has_its_own_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let say = |status: &str| check_key(&tools(dir.path(), status), KEY);
    assert_eq!(say("200"), Check::Ok);
    assert_eq!(say("400"), Check::WorkspaceKey);
    assert_eq!(say("401"), Check::BadKey);
    assert_eq!(say("529"), Check::Other(529));
    assert!(Check::Ok.words().contains("HTTP 200"));
    assert!(Check::WorkspaceKey
        .words()
        .contains("not scoped to a workspace"));
    assert!(Check::BadKey.words().contains("HTTP 401"));
    assert!(Check::Other(529).words().contains("HTTP 529"));
    let gone = Tools {
        curl: dir.path().join("no-such-curl"),
        security: security(dir.path()),
    };
    assert_eq!(check_key(&gone, KEY), Check::Unreachable);
}

#[test]
fn the_key_is_on_curls_stdin_as_a_header_and_never_in_argv() {
    let dir = tempfile::tempdir().unwrap();
    check_key(&tools(dir.path(), "200"), KEY);
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    let stdin = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
    assert!(!argv.contains(KEY));
    assert!(argv.contains("-H @-"));
    assert!(argv.contains("v1/messages/count_tokens"));
    assert!(stdin.contains(&format!("x-api-key: {KEY}")));
}

#[test]
fn the_keychain_gets_the_key_through_stdin_and_gives_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let t = tools(dir.path(), "200");
    assert!(!api_source::keychain_has(&t.security));
    store_key(&t, KEY).unwrap();
    assert!(api_source::keychain_has(&t.security));
    assert_eq!(api_source::from_keychain(&t.security).as_deref(), Some(KEY));
    assert!(store_key(&t, "not a key; rm -rf").is_err());
}

#[test]
fn the_credit_file_is_the_one_lanes_py_writes_and_the_pane_reads() {
    let dir = tempfile::tempdir().unwrap();
    write_credit(dir.path(), 200., day()).unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("credit.json")).unwrap())
            .unwrap();
    assert_eq!(json["amount"], 200.0);
    assert_eq!(json["since"], "2026-12-05");
    let now = 1_800_000_000.;
    let credit = crate::companion::api_credit::read_in(dir.path(), now, &chrono::Utc).unwrap();
    assert_eq!(credit.left, 200.);
    assert!(write_credit(dir.path(), 0., day()).is_err());
}

#[test]
fn the_example_lane_is_added_once_and_leaves_a_file_that_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let said = edit_bridge_toml(dir.path(), None).unwrap();
    assert!(said[0].contains("disabled example API lane"));
    let text = std::fs::read_to_string(dir.path().join("bridge.toml")).unwrap();
    assert!(text.contains("# billing = \"api\""));
    assert!(text.contains("max_live = 0"));
    toml::from_str::<crate::bridge::schema::Config>(&text).unwrap();
    let again = edit_bridge_toml(dir.path(), None).unwrap();
    assert!(again[0].contains("left alone"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bridge.toml")).unwrap(),
        text
    );
}

#[test]
fn an_existing_api_lane_means_no_example_and_no_keychain_records_the_env_file() {
    let dir = tempfile::tempdir().unwrap();
    let lane = "\n[lanes.mine]\nprovider = \"claude\"\nbilling = \"api\"\ncap_usd = 2\n";
    crate::bridge::handoff_config::ensure_default(dir.path()).unwrap();
    let path = dir.path().join("bridge.toml");
    let base = std::fs::read_to_string(&path)
        .unwrap()
        .replace("lanes = {}\n", "");
    std::fs::write(&path, format!("{base}{lane}")).unwrap();
    let said = edit_bridge_toml(dir.path(), Some((Path::new("/tmp/keys.env"), "MY_KEY"))).unwrap();
    assert!(said[0].contains("[api] table"));
    assert!(said[1].contains("left alone"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(MARKER));
    let value: toml::Value = toml::from_str(&text).unwrap();
    assert_eq!(
        value["api"]["api_key_env_file"].as_str(),
        Some("/tmp/keys.env")
    );
    assert_eq!(value["api"]["api_key_var"].as_str(), Some("MY_KEY"));
}

#[test]
fn setup_checks_stores_records_and_never_says_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let (keep, lanes) = (dir.path().join("keep"), dir.path().join("lanes"));
    let t = tools(dir.path(), "200");
    let args = SetupArgs {
        credit: Some(200.),
        since: Some("2026-12-05".into()),
        ..Default::default()
    };
    let mut out = Vec::new();
    setup(&args, KEY, &t, &keep, &lanes, day(), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("The key works (HTTP 200)."));
    assert!(out.contains("Stored the key in the Keychain (service csr-anthropic-api)."));
    assert!(out.contains("Recorded $200.00 of credit since 2026-12-05."));
    assert!(!out.contains(KEY));
    assert!(lanes.join("credit.json").is_file());
    assert!(api_source::keychain_has(&t.security));
    assert!(has_source(&t.security, &keep));
}

#[test]
fn a_key_the_api_refuses_is_not_stored_and_no_credit_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let (keep, lanes) = (dir.path().join("keep"), dir.path().join("lanes"));
    for status in ["400", "401"] {
        let t = tools(dir.path(), status);
        let args = SetupArgs {
            credit: Some(10.),
            ..Default::default()
        };
        let mut out = Vec::new();
        assert!(setup(&args, KEY, &t, &keep, &lanes, day(), &mut out).is_err());
        assert!(!api_source::keychain_has(&t.security));
        assert!(!lanes.join("credit.json").exists());
        assert!(!keep.join("bridge.toml").exists());
    }
}

#[test]
fn no_keychain_keeps_the_key_in_its_env_file_and_the_note_stays_until_a_source_exists() {
    let dir = tempfile::tempdir().unwrap();
    let (keep, lanes) = (dir.path().join("keep"), dir.path().join("lanes"));
    let t = tools(dir.path(), "200");
    assert!(!has_source(&t.security, &keep));
    let args = SetupArgs {
        key_from_env_file: Some(dir.path().join("keys.env")),
        var: Some("MY_KEY".into()),
        no_keychain: true,
        ..Default::default()
    };
    let mut out = Vec::new();
    setup(&args, KEY, &t, &keep, &lanes, day(), &mut out).unwrap();
    assert!(!api_source::keychain_has(&t.security));
    assert!(has_source(&t.security, &keep));
}
