use super::*;

fn lane(extra: &str) -> Lane {
    toml::from_str(&format!(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"plain\"\nmax_live = 1\nbilling = \"api\"\ncap_usd = 1\n{extra}"
    ))
    .unwrap()
}

/// A `security` that answers only the exact call the code makes.
fn security(dir: &Path, key: Option<&str>) -> PathBuf {
    let path = dir.join(format!("security-{}", key.is_some()));
    let body = match key {
        Some(k) => format!(
            "#!/bin/sh\nif [ \"$*\" = \"find-generic-password -s csr-anthropic-api -w\" ]; then echo {k}; else exit 9; fi\n"
        ),
        None => "#!/bin/sh\nexit 44\n".to_owned(),
    };
    crate::exec_script::write_executable(&path, body);
    path
}

fn env_file(dir: &Path, text: &str) -> String {
    let path = dir.join("keys.env");
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn the_keychain_comes_before_the_env_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = env_file(dir.path(), "ANTHROPIC_API_KEY=sk-ant-test-file\n");
    let l = lane(&format!(
        "api_key_env_file = {file:?}\napi_key_var = \"ANTHROPIC_API_KEY\"\n"
    ));
    let sec = security(dir.path(), Some("sk-ant-test-keychain"));
    let (key, from) = find(&sec, None, &l, None).unwrap();
    assert_eq!(key, "sk-ant-test-keychain");
    assert_eq!(from, Source::Keychain);
}

#[test]
fn without_a_keychain_item_the_lanes_env_file_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = env_file(
        dir.path(),
        "OTHER=1\nexport ANTHROPIC_API_KEY=\"sk-ant-test-file\"\n",
    );
    let l = lane(&format!(
        "api_key_env_file = {file:?}\napi_key_var = \"ANTHROPIC_API_KEY\"\n"
    ));
    let sec = security(dir.path(), None);
    let (key, from) = find(&sec, None, &l, None).unwrap();
    assert_eq!(key, "sk-ant-test-file");
    assert_eq!(from, Source::EnvFile);
}

#[test]
fn the_api_table_is_the_fallback_and_the_lane_pair_wins() {
    let dir = tempfile::tempdir().unwrap();
    let file = env_file(dir.path(), "A=sk-ant-test-a\nB=sk-ant-test-b\n");
    let api = Api {
        api_key_env_file: Some(file.clone()),
        api_key_var: Some("A".into()),
    };
    let sec = security(dir.path(), None);
    assert_eq!(
        find(&sec, None, &lane(""), Some(&api)).unwrap().0,
        "sk-ant-test-a"
    );
    let own = lane(&format!(
        "api_key_env_file = {file:?}\napi_key_var = \"B\"\n"
    ));
    assert_eq!(
        find(&sec, None, &own, Some(&api)).unwrap().0,
        "sk-ant-test-b"
    );
}

#[test]
fn no_source_gives_none_and_a_relative_path_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let sec = security(dir.path(), None);
    assert!(find(&sec, None, &lane(""), None).is_none());
    let rel = lane("api_key_env_file = \"keys.env\"\napi_key_var = \"A\"\n");
    assert!(find(&sec, None, &rel, None).is_none());
}

#[test]
fn the_error_names_the_setup_step_and_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let sec = security(dir.path(), None);
    let err = read_with(&sec, None, &lane(""), None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("csr-engine companion api setup"));
    let ok = security(dir.path(), Some("sk-ant-test-keychain"));
    let err = read_with(&sec, None, &lane("api_key_var = \"X\"\n"), None);
    assert!(err.is_err());
    assert_eq!(
        read_with(&ok, None, &lane(""), None).unwrap(),
        "sk-ant-test-keychain"
    );
}

#[test]
fn env_file_text_takes_export_quotes_and_blank_values() {
    let text = "A=1\nexport B='two'\nC=\nD = \"four\"\n";
    assert_eq!(parse_env_file(text, "B").as_deref(), Some("two"));
    assert_eq!(parse_env_file(text, "C"), None);
    assert_eq!(parse_env_file(text, "D").as_deref(), Some("four"));
    assert_eq!(parse_env_file(text, "Z"), None);
}
