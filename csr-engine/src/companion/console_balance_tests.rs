use super::*;

const COOKIE: &str = "sk-ant-sid01-test-0123456789abcdefABCDEF_-xyz";
const ORG: &str = "11111111-2222-3333-4444-555555555555";
const OTHER: &str = "99999999-2222-3333-4444-555555555555";

fn orgs_json(extra: &str) -> String {
    format!(
        "[{{\"uuid\":\"{OTHER}\",\"name\":\"Chat only\",\"capabilities\":[\"chat\"]}},\
{{\"uuid\":\"{ORG}\",\"name\":\"Acme API\",\"capabilities\":[\"chat\",\"api\"]}}{extra}]"
    )
}

/// A `curl` that logs argv and stdin and answers by the URL it is given (the last argument):
/// the organization list with `orgs` and its status, the credits with `credits` and its status.
fn curl(dir: &Path, orgs: (&str, &str), credits: (&str, &str)) -> PathBuf {
    let path = dir.join("curl");
    let body = format!(
        "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"$@\" >> \"$D/argv.txt\"\ncat >> \"$D/stdin.txt\"\n\
for a; do url=$a; done\ncase \"$url\" in\n\
*/prepaid/credits) printf '%s\\n%s' '{}' {};;\n\
*) printf '%s\\n%s' '{}' {};;\nesac\n",
        credits.0, credits.1, orgs.0, orgs.1
    );
    crate::exec_script::write_executable(&path, body);
    path
}

/// A `security` that answers only the exact Console read, and keeps what `-i` is told.
fn security(dir: &Path, kept: Option<&str>) -> PathBuf {
    let path = dir.join("security");
    if let Some(k) = kept {
        std::fs::write(dir.join("kc"), k).unwrap();
    }
    let body = "#!/bin/sh\nD=\"$(dirname \"$0\")\"\n\
if [ \"$1\" = \"-i\" ]; then read line; for a in $line; do last=$a; done; printf '%s' \"$last\" > \"$D/kc\"; exit 0; fi\n\
if [ \"$*\" = \"find-generic-password -s csr-anthropic-console -w\" ] && [ -f \"$D/kc\" ]; then cat \"$D/kc\"; exit 0; fi\n\
exit 44\n";
    crate::exec_script::write_executable(&path, body);
    path
}

fn tools(dir: &Path, orgs: (&str, &str), credits: (&str, &str)) -> Tools {
    Tools {
        curl: curl(dir, orgs, credits),
        security: security(dir, Some(COOKIE)),
    }
}

fn pin() -> Pin {
    Pin {
        uuid: ORG.into(),
        name: "Acme API".into(),
    }
}

const NOW: f64 = 1_780_000_000.;

#[test]
fn eighteen_dollars_forty_two() {
    let b = parse_credits(r#"{"amount":1842,"currency":"USD"}"#, NOW).unwrap();
    assert_eq!((b.minor, b.exponent), (1842, 2));
    assert_eq!(b.text(), "$18.42");
    assert_eq!(b.dollars(), Some(18.42));
    assert_eq!(b.promo_text(), None);
}

#[test]
fn zero_negative_string_and_other_exponents_are_real_figures() {
    let text = |body: &str| parse_credits(body, NOW).unwrap().text();
    assert_eq!(text(r#"{"amount":0,"currency":"USD"}"#), "$0.00");
    assert_eq!(text(r#"{"amount":-320,"currency":"USD"}"#), "-$3.20");
    assert_eq!(text(r#"{"amount":"1842","currency":"usd"}"#), "$18.42");
    assert_eq!(text(r#"{"amount":5,"currency":"USD"}"#), "$0.05");
    assert_eq!(
        text(r#"{"amount":1842,"currency":"EUR","balance":{"credits":{"exponent":3}}}"#),
        "1.842 EUR"
    );
    assert_eq!(
        text(r#"{"amount":7,"currency":"JPY","balance":{"credits":{"exponent":0}}}"#),
        "7 JPY"
    );
    let eur = parse_credits(r#"{"amount":1,"currency":"EUR"}"#, NOW).unwrap();
    assert_eq!(eur.dollars(), None);
}

#[test]
fn missing_or_malformed_fields_give_no_figure() {
    for body in [
        r#"{"currency":"USD"}"#,
        r#"{"amount":1842}"#,
        r#"{"amount":18.5,"currency":"USD"}"#,
        r#"{"amount":"018","currency":"USD"}"#,
        r#"{"amount":"1e3","currency":"USD"}"#,
        r#"{"amount":1842,"currency":"US"}"#,
        r#"{"amount":1842,"currency":"USD","balance":{"credits":{"exponent":5}}}"#,
        r#"{"amount":1842,"currency":"USD","balance":{"credits":{"exponent":-1}}}"#,
        r#"{"amount":1842,"currency":"USD","balance":7}"#,
        "<html>login</html>",
        "[]",
        "",
    ] {
        assert_eq!(parse_credits(body, NOW), None, "{body}");
    }
}

#[test]
fn promotional_credit_is_counted_unless_it_expired_and_never_exceeds_the_wallet() {
    let body = r#"{"amount":10000,"currency":"USD","tranches":[],
"promo_tranches":[{"remaining_amount_minor_units":500},
{"remaining_amount_minor_units":300,"expires_at":"2000-01-01T00:00:00Z"},
{"remaining_amount_minor_units":200,"expires_at":"2099-01-01T00:00:00Z"}]}"#;
    let b = parse_credits(body, NOW).unwrap();
    assert_eq!(b.text(), "$100.00");
    assert_eq!(b.promo_minor, 700);
    assert_eq!(b.promo_text().as_deref(), Some("incl. promo $7.00"));
    let big = r#"{"amount":100,"currency":"USD","promo_tranches":[{"remaining_amount_minor_units":900}]}"#;
    assert_eq!(parse_credits(big, NOW).unwrap().promo_minor, 100);
}

#[test]
fn only_api_capable_organizations_are_listed() {
    let orgs = parse_orgs(&orgs_json("")).unwrap();
    assert_eq!(
        orgs,
        vec![Org {
            uuid: ORG.into(),
            name: "Acme API".into()
        }]
    );
    assert_eq!(parse_orgs("{}"), None);
    assert_eq!(parse_orgs("<html>"), None);
    let bad = r#"[{"uuid":"a b/c","capabilities":["api"]}]"#;
    assert_eq!(parse_orgs(bad), None);
}

#[test]
fn a_pasted_cookie_line_gives_the_session_key_only() {
    assert_eq!(extract_cookie(COOKIE).as_deref(), Some(COOKIE));
    let line = format!("lastActiveOrg={ORG}; sessionKey={COOKIE}; other=1");
    assert_eq!(extract_cookie(&line).as_deref(), Some(COOKIE));
    assert_eq!(extract_cookie("short"), None);
    assert_eq!(extract_cookie("has space in it 0123456789"), None);
    assert_eq!(extract_cookie("quote'0123456789abcdefghij"), None);
}

#[test]
fn a_good_session_reads_the_pinned_wallet_and_keeps_the_cookie_out_of_argv() {
    let dir = tempfile::tempdir().unwrap();
    let t = tools(
        dir.path(),
        (&orgs_json(""), "200"),
        (r#"{"amount":1842,"currency":"USD"}"#, "200"),
    );
    let c = fetch(&t, COOKIE, &pin(), NOW, None);
    assert_eq!(c.state, State::Connected);
    assert_eq!(c.balance.as_ref().unwrap().text(), "$18.42");
    assert_eq!(c.org_name, "Acme API");
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    assert!(!argv.contains(COOKIE));
    assert!(argv.contains("-H @-"));
    assert!(argv.contains(&format!("{ORG}/prepaid/credits")));
    let stdin = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
    assert!(stdin.contains(&format!("Cookie: sessionKey={COOKIE}")));
    assert!(stdin.contains("Origin: https://platform.claude.com"));
    assert!(stdin.contains("Referer: https://platform.claude.com/settings/billing"));
    let json = serde_json::to_string(&c).unwrap();
    assert!(!json.contains(COOKIE));
}

#[test]
fn a_401_is_expired_and_a_403_on_the_organization_list_too() {
    let dir = tempfile::tempdir().unwrap();
    for (orgs, credits) in [
        (("{}", "401"), ("{}", "200")),
        (("{}", "403"), ("{}", "200")),
        ((orgs_json("").as_str(), "200"), ("{}", "401")),
    ] {
        let t = tools(dir.path(), orgs, credits);
        let c = fetch(&t, COOKIE, &pin(), NOW, None);
        assert_eq!(c.state, State::Expired);
        assert_eq!(c.balance, None);
    }
}

#[test]
fn a_403_on_the_wallet_says_the_member_needs_the_billing_role() {
    let dir = tempfile::tempdir().unwrap();
    let t = tools(dir.path(), (&orgs_json(""), "200"), ("{}", "403"));
    let c = fetch(&t, COOKIE, &pin(), NOW, None);
    assert_eq!(c.state, State::NoBilling);
    let home = dir.path().join("home");
    save_pin(&home, &pin()).unwrap();
    write_private(&cache_path(&home), &c).unwrap();
    let said = read(&home, NOW).needs_you().unwrap();
    assert_eq!(
        said,
        "this Console member cannot see billing (needs the Billing role)"
    );
}

#[test]
fn a_missing_pinned_org_is_never_replaced_by_another() {
    let dir = tempfile::tempdir().unwrap();
    let only_other =
        format!("[{{\"uuid\":\"{OTHER}\",\"name\":\"Other API\",\"capabilities\":[\"api\"]}}]");
    let t = tools(
        dir.path(),
        (&only_other, "200"),
        (r#"{"amount":99999,"currency":"USD"}"#, "200"),
    );
    let c = fetch(&t, COOKIE, &pin(), NOW, None);
    assert_eq!(c.state, State::OrgMissing);
    assert_eq!(c.balance, None);
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    assert!(!argv.contains("prepaid/credits"));
    let r = Reading {
        state: c.state,
        ..Default::default()
    };
    assert_eq!(r.needs_you().as_deref(), Some("Console org not found"));
}

#[test]
fn offline_keeps_the_last_figure_marked_old_and_a_refusal_drops_it() {
    let dir = tempfile::tempdir().unwrap();
    let good = fetch(
        &tools(
            dir.path(),
            (&orgs_json(""), "200"),
            (r#"{"amount":1842,"currency":"USD"}"#, "200"),
        ),
        COOKIE,
        &pin(),
        NOW,
        None,
    );
    let later = NOW + 700.;
    let down = fetch(
        &tools(dir.path(), ("{}", "503"), ("{}", "503")),
        COOKIE,
        &pin(),
        later,
        Some(&good),
    );
    assert_eq!(down.state, State::Offline);
    assert_eq!(down.fetched_at, NOW);
    assert_eq!(down.balance, good.balance);
    let missing_curl = Tools {
        curl: dir.path().join("no-such-curl"),
        security: security(dir.path(), None),
    };
    let gone = fetch(&missing_curl, COOKIE, &pin(), later, Some(&good));
    assert_eq!(gone.state, State::Offline);
    let other_pin = Pin {
        uuid: OTHER.into(),
        name: "x".into(),
    };
    let fresh = fetch(&missing_curl, COOKIE, &other_pin, later, Some(&good));
    assert_eq!(fresh.balance, None);
    let refused = fetch(
        &tools(dir.path(), ("{}", "401"), ("{}", "401")),
        COOKIE,
        &pin(),
        later,
        Some(&good),
    );
    assert_eq!(refused.balance, None);
}

fn home_with(dir: &Path, c: &Cache) -> PathBuf {
    let home = dir.join("home");
    save_pin(&home, &pin()).unwrap();
    write_private(&cache_path(&home), c).unwrap();
    home
}

#[test]
fn the_pane_reads_the_label_and_words_from_the_cache() {
    let dir = tempfile::tempdir().unwrap();
    let body = r#"{"amount":1842,"currency":"USD","promo_tranches":[{"remaining_amount_minor_units":500}]}"#;
    let mut c = Cache {
        attempted_at: NOW,
        fetched_at: NOW,
        state: State::Connected,
        org_uuid: ORG.into(),
        org_name: "Acme API".into(),
        balance: parse_credits(body, NOW),
    };
    let home = home_with(dir.path(), &c);
    let r = read(&home, NOW + 60.);
    assert_eq!(r.label(), "Console balance");
    assert_eq!(r.dollars(), Some(18.42));
    assert_eq!(
        r.words().as_deref(),
        Some("$18.42 · incl. promo $5.00 · Acme API")
    );
    assert_eq!(r.needs_you(), None);
    // Too old: the ledger figure is the one to show.
    let old = read(&home, NOW + STALE_AFTER + 1.);
    assert_eq!(old.label(), "by ledger");
    assert_eq!(old.dollars(), None);
    // Offline with a recent figure: still shown, marked old.
    c.state = State::Offline;
    let home = home_with(dir.path(), &c);
    let r = read(&home, NOW + 720.);
    assert_eq!(r.label(), "Console balance");
    assert!(r.words().unwrap().ends_with("12 min old"));
    // Expired: no figure, and the words name the setup step.
    c.state = State::Expired;
    c.balance = None;
    let home = home_with(dir.path(), &c);
    let r = read(&home, NOW);
    assert_eq!(r.label(), "by ledger");
    assert_eq!(
        r.needs_you().as_deref(),
        Some("Console session expired, run csr-engine companion api setup --console")
    );
}

#[test]
fn nothing_set_up_reads_as_unchecked() {
    let dir = tempfile::tempdir().unwrap();
    let r = read(dir.path(), NOW);
    assert_eq!(r.state, State::Unchecked);
    assert_eq!(r.label(), "by ledger");
    assert_eq!(r.words(), None);
    assert_eq!(r.needs_you(), None);
    // A cache for another organization than the pin is void.
    let other = Cache {
        org_uuid: OTHER.into(),
        state: State::Connected,
        fetched_at: NOW,
        balance: parse_credits(r#"{"amount":1,"currency":"USD"}"#, NOW),
        ..Default::default()
    };
    let home = home_with(dir.path(), &other);
    assert_eq!(read(&home, NOW).state, State::Unchecked);
}

#[test]
fn refresh_asks_at_most_once_in_ten_minutes_and_needs_a_pin_and_a_cookie() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let t = tools(
        dir.path(),
        (&orgs_json(""), "200"),
        (r#"{"amount":1842,"currency":"USD"}"#, "200"),
    );
    assert!(!refresh(&t, &home, NOW), "no pin, no ask");
    save_pin(&home, &pin()).unwrap();
    assert!(refresh(&t, &home, NOW));
    assert!(!refresh(&t, &home, NOW + TTL - 1.), "inside ten minutes");
    assert!(refresh(&t, &home, NOW + TTL + 1.));
    assert_eq!(read(&home, NOW + TTL + 2.).state, State::Connected);
    let no_cookie = Tools {
        curl: t.curl.clone(),
        security: dir.path().join("no-such-security"),
    };
    assert!(!refresh(&no_cookie, &home, NOW + 5. * TTL));
}

#[test]
fn the_cookie_is_found_only_under_the_console_service() {
    let dir = tempfile::tempdir().unwrap();
    let sec = security(dir.path(), Some(COOKIE));
    assert_eq!(from_keychain(&sec).as_deref(), Some(COOKIE));
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(from_keychain(&security(empty.path(), None)), None);
}
