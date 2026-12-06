use super::*;

const COOKIE: &str = "sk-ant-sid01-test-0123456789abcdefABCDEF_-xyz";
const A: &str = "11111111-2222-3333-4444-555555555555";
const B: &str = "22222222-2222-3333-4444-555555555555";

fn orgs() -> String {
    format!(
        "[{{\"uuid\":\"{A}\",\"name\":\"Acme API\",\"capabilities\":[\"api\"]}},\
{{\"uuid\":\"{B}\",\"name\":\"Side API\",\"capabilities\":[\"api\",\"chat\"]}}]"
    )
}

fn tools(dir: &Path, orgs: &str, orgs_status: &str, credits_status: &str) -> Tools {
    let curl = dir.join("curl");
    let body = format!(
        "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"$@\" >> \"$D/argv.txt\"\ncat >> \"$D/stdin.txt\"\n\
for a; do url=$a; done\ncase \"$url\" in\n\
*/{A}/prepaid/credits) printf '%s\\n%s' '{{\"amount\":1842,\"currency\":\"USD\",\"promo_tranches\":[{{\"remaining_amount_minor_units\":500}}]}}' {credits_status};;\n\
*/{B}/prepaid/credits) printf '%s\\n%s' '{{\"amount\":999,\"currency\":\"USD\"}}' {credits_status};;\n\
*) printf '%s\\n%s' '{orgs}' {orgs_status};;\nesac\n"
    );
    crate::exec_script::write_executable(&curl, body);
    let security = dir.join("security");
    let sec = "#!/bin/sh\nD=\"$(dirname \"$0\")\"\n\
if [ \"$1\" = \"-i\" ]; then read line; echo \"$line\" > \"$D/stored\"; for a in $line; do last=$a; done; printf '%s' \"$last\" > \"$D/kc\"; exit 0; fi\n\
if [ \"$*\" = \"find-generic-password -s csr-anthropic-console -w\" ] && [ -f \"$D/kc\" ]; then cat \"$D/kc\"; exit 0; fi\n\
exit 44\n";
    crate::exec_script::write_executable(&security, sec);
    Tools { curl, security }
}

fn no_pick(_: &[cb::Org]) -> Option<usize> {
    None
}

#[test]
fn the_user_picks_by_name_and_only_that_org_is_pinned_and_the_key_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let t = tools(dir.path(), &orgs(), "200", "200");
    let mut seen = Vec::new();
    let mut pick = |list: &[cb::Org]| {
        seen = list.iter().map(|o| o.name.clone()).collect();
        Some(1)
    };
    let mut out = Vec::new();
    setup(COOKIE, None, &mut pick, &t, &home, 1e9, &mut out).unwrap();
    assert_eq!(seen, ["Acme API", "Side API"]);
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("Pinned the organization \"Side API\"."));
    assert!(out.contains("Console balance: $9.99"));
    assert!(!out.contains(COOKIE));
    assert_eq!(cb::load_pin(&home).unwrap().uuid, B);
    assert_eq!(cb::from_keychain(&t.security).as_deref(), Some(COOKIE));
    let cache = cb::load(&home).unwrap();
    assert_eq!(cache.state, cb::State::Connected);
    let on_disk = std::fs::read_to_string(cb::cache_path(&home)).unwrap()
        + &std::fs::read_to_string(cb::pin_path(&home)).unwrap();
    assert!(!on_disk.contains(COOKIE));
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    assert!(!argv.contains(COOKIE));
    assert!(!argv.contains(&format!("{A}/prepaid")));
}

#[test]
fn org_flag_by_uuid_or_name_skips_the_prompt_and_promo_is_said() {
    let dir = tempfile::tempdir().unwrap();
    for (n, wanted) in [A, "Acme API"].into_iter().enumerate() {
        let home = dir.path().join(format!("home{n}"));
        let t = tools(dir.path(), &orgs(), "200", "200");
        let mut out = Vec::new();
        setup(COOKIE, Some(wanted), &mut no_pick, &t, &home, 1e9, &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("Console balance: $18.42 (incl. promo $5.00)"));
        assert_eq!(cb::load_pin(&home).unwrap().uuid, A);
    }
    let home = dir.path().join("homex");
    let t = tools(dir.path(), &orgs(), "200", "200");
    let r = setup(
        COOKIE,
        Some("Nope"),
        &mut no_pick,
        &t,
        &home,
        1e9,
        &mut Vec::new(),
    );
    assert!(r.is_err());
    assert!(cb::load_pin(&home).is_none());
}

#[test]
fn one_api_org_needs_no_choice_and_no_choice_with_many_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let one = format!("[{{\"uuid\":\"{A}\",\"name\":\"Acme API\",\"capabilities\":[\"api\"]}}]");
    let home = dir.path().join("home");
    let t = tools(dir.path(), &one, "200", "200");
    setup(COOKIE, None, &mut no_pick, &t, &home, 1e9, &mut Vec::new()).unwrap();
    assert_eq!(cb::load_pin(&home).unwrap().uuid, A);
    let dir2 = tempfile::tempdir().unwrap();
    let home2 = dir2.path().join("home");
    let t2 = tools(dir2.path(), &orgs(), "200", "200");
    assert!(setup(
        COOKIE,
        None,
        &mut no_pick,
        &t2,
        &home2,
        1e9,
        &mut Vec::new()
    )
    .is_err());
    assert_eq!(cb::from_keychain(&t2.security), None);
    assert!(cb::load_pin(&home2).is_none());
}

#[test]
fn a_member_without_billing_gets_the_role_advice_and_nothing_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let t = tools(dir.path(), &orgs(), "200", "403");
    let e = setup(
        COOKIE,
        Some(A),
        &mut no_pick,
        &t,
        &home,
        1e9,
        &mut Vec::new(),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("cannot see billing (needs the Billing role)"));
    assert!(e.contains("Billing role"));
    assert!(!e.contains(COOKIE));
    assert_eq!(cb::from_keychain(&t.security), None);
    assert!(cb::load_pin(&home).is_none());
}

#[test]
fn a_refused_session_says_to_copy_a_fresh_one() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let t = tools(dir.path(), "{}", "401", "200");
    let e = setup(COOKIE, None, &mut no_pick, &t, &home, 1e9, &mut Vec::new())
        .unwrap_err()
        .to_string();
    assert!(e.contains("did not accept the session"));
    assert!(e.contains("csr-engine companion api setup --console"));
    assert_eq!(cb::from_keychain(&t.security), None);
    let bad = setup("short", None, &mut no_pick, &t, &home, 1e9, &mut Vec::new());
    assert!(bad.is_err());
}

#[test]
fn the_setup_text_recommends_the_billing_role_not_the_admin_login() {
    assert!(cb::BILLING_ADVICE.contains("Billing role"));
    assert!(cb::BILLING_ADVICE.contains("not your Admin login"));
}
