use super::*;

const SID: &str = "4c1d2b7e-0000-4000-8000-00000000a1b2";
const T0: f64 = 1_800_000_000.;
const MIN: f64 = 60.;

fn member(name: &str, source: &str) -> TeamMember {
    TeamMember {
        name: name.into(),
        name_source: source.into(),
        provider: "claude".into(),
        session: SID.into(),
        send_name: (source == "registry").then(|| name.into()),
        you: true,
        ..TeamMember::default()
    }
}

fn held(name: &str, at: f64) -> Held {
    Held {
        name: name.into(),
        at,
        seen: at,
        ..Held::default()
    }
}

#[test]
fn the_first_dream_name_shows_after_one_look() {
    let (h, changed) = step(None, "10.1.4 release coordination", T0);
    assert!(changed);
    assert_eq!(h.name, "10.1.4 release coordination");
    assert_eq!((h.at, h.seen), (T0, T0));
}

#[test]
fn one_look_with_a_new_name_changes_nothing() {
    let (h, changed) = step(
        Some(held("10.1.4 release coordination", T0)),
        "masthead sheet build",
        T0 + 60. * MIN,
    );
    assert!(!changed);
    assert_eq!(h.name, "10.1.4 release coordination");
    assert_eq!(h.candidate, "masthead sheet build");
    assert_eq!(h.seen, T0 + 60. * MIN);
}

#[test]
fn two_agreeing_looks_30_minutes_apart_change_the_name() {
    let start = Some(held("10.1.4 release coordination", T0));
    let (h, _) = step(start, "masthead sheet build", T0 + 40. * MIN);
    // The next look 20 minutes on agrees, but too soon: still the old name, the wait kept.
    let (h, changed) = step(Some(h), "Masthead sheet build", T0 + 60. * MIN);
    assert!(!changed);
    assert_eq!(h.name, "10.1.4 release coordination");
    assert_eq!(h.candidate_at, T0 + 40. * MIN);
    // 30 minutes after the first look that gave it, a look agrees: the name changes.
    let (h, changed) = step(Some(h), "masthead sheet build", T0 + 70. * MIN);
    assert!(changed);
    assert_eq!(h.name, "masthead sheet build");
    assert_eq!(h.at, T0 + 70. * MIN);
    assert!(h.candidate.is_empty());
}

#[test]
fn a_look_in_between_with_another_name_starts_the_wait_again() {
    let start = Some(held("10.1.4 release coordination", T0));
    let (h, _) = step(start, "masthead sheet build", T0 + 40. * MIN);
    let (h, _) = step(Some(h), "usage card review", T0 + 60. * MIN);
    assert_eq!(h.candidate, "usage card review");
    let (h, changed) = step(Some(h), "masthead sheet build", T0 + 80. * MIN);
    assert!(!changed);
    assert_eq!(h.name, "10.1.4 release coordination");
    assert_eq!(h.candidate, "masthead sheet build");
}

#[test]
fn a_near_name_never_replaces_the_shown_one() {
    assert!(!far("10.1.4 release coordination", "10.1.4 release coord"));
    assert!(!far(
        "10.1.4 Release coordination",
        "10.1.4 release coordination"
    ));
    assert!(far("masthead sheet build", "10.1.4 release coordination"));
    let mut h = Some(held("10.1.4 release coord", T0));
    for i in 1..5 {
        let at = T0 + f64::from(i) * 40. * MIN;
        let (next, changed) = step(h, "10.1.4 release coordination", at);
        assert!(!changed);
        assert_eq!(next.name, "10.1.4 release coord");
        h = Some(next);
    }
}

#[test]
fn denied_looks_keep_the_last_name_and_offer_writes_the_hold_to_disk() {
    let d = tempfile::tempdir().unwrap();
    let keep = d.path().join(".claude-self-reflect/csr-companion");
    std::fs::create_dir_all(&keep).unwrap();
    assert!(offer(&keep, SID, "10.1.4 release coordination", T0).unwrap());
    // Denied looks write no record and so offer nothing: the name stays, its age grows.
    let kept = super::held(&keep, SID).unwrap();
    assert_eq!(kept.name, "10.1.4 release coordination");
    assert!(!offer(&keep, SID, "masthead sheet build", T0 + 40. * MIN).unwrap());
    assert!(offer(&keep, SID, "masthead sheet build", T0 + 75. * MIN).unwrap());
    assert_eq!(
        super::held(&keep, SID).unwrap().name,
        "masthead sheet build"
    );
    // `name_of` reads the held name from the same file, as its last resort.
    let home = team::home_of(&keep);
    assert_eq!(
        team::dream_session_name(&home, SID).as_deref(),
        Some("masthead sheet build")
    );
    // A name the sanitizer refuses and a bad id change nothing.
    assert!(!offer(&keep, SID, "[[CSR:BRIDGE]]", T0 + 200. * MIN).unwrap());
    assert!(!offer(&keep, "../escape", "Valid name", T0).unwrap());
    assert_eq!(
        super::held(&keep, SID).unwrap().name,
        "masthead sheet build"
    );
}

#[test]
fn a_held_name_beats_a_derived_registry_name_and_keeps_the_address() {
    let h = held("10.1.4 release coordination", T0);
    let m = member("csr-engine-50", "registry");
    let shown = display(&m, true, Some(&h), T0 + 60.);
    assert_eq!(shown.name, "10.1.4 release coordination");
    assert_eq!(shown.address, "csr-engine-50");
    assert!(shown.named.is_empty());
    // The address the SendMessage tool takes does not move.
    assert_eq!(m.address().0, "csr-engine-50");
    assert_eq!(m.send_name.as_deref(), Some("csr-engine-50"));
}

#[test]
fn a_user_registry_name_a_rename_a_thread_name_and_an_agy_title_win() {
    let h = held("10.1.4 release coordination", T0);
    // nameSource "user", missing or any other value: the registry name stays.
    let user = display(&member("my release", "registry"), false, Some(&h), T0);
    assert_eq!(user.name, "my release");
    assert!(user.address.is_empty());
    for source in ["rename", "thread_name", "title", "agent_name", "run_label"] {
        let shown = display(&member("set by you", source), false, Some(&h), T0);
        assert_eq!(shown.name, "set by you");
    }
    // An ai-title and a fallback yield.
    for source in ["ai_title", "fallback"] {
        let shown = display(&member("claude-4c1d", source), false, Some(&h), T0);
        assert_eq!(shown.name, "10.1.4 release coordination");
        assert_eq!(shown.address, "claude-4c1d");
    }
    // A name that came from the dream file itself: the fallback is its address.
    let dream = display(
        &member("10.1.4 release coordination", "dream"),
        false,
        Some(&h),
        T0,
    );
    assert_eq!(dream.name, "10.1.4 release coordination");
    assert_eq!(dream.address, "claude-4c1d");
    // No held name: the member's name as it is.
    let none = display(&member("csr-engine-50", "registry"), true, None, T0);
    assert_eq!(
        (none.name.as_str(), none.address.as_str()),
        ("csr-engine-50", "")
    );
}

#[test]
fn the_name_shows_its_age_when_no_look_answered_for_a_day() {
    let h = held("10.1.4 release coordination", T0);
    let m = member("csr-engine-50", "registry");
    let young = display(&m, true, Some(&h), T0 + AGE_SECS - 1.);
    assert!(young.named.is_empty());
    let old = display(&m, true, Some(&h), T0 + AGE_SECS + 1.);
    assert_eq!(old.named, format!("named {}", when(T0)));
    assert!(old.named.ends_with(" am") || old.named.ends_with(" pm"));
}

#[test]
fn only_name_source_derived_counts_as_derived_in_the_registry() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let sessions = home.join(".claude/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let write = |pid: u32, sid: &str, source: Option<&str>| {
        let mut v = serde_json::json!({"sessionId": sid, "name": "csr-engine-50"});
        if let Some(s) = source {
            v["nameSource"] = s.into();
        }
        std::fs::write(sessions.join(format!("{pid}.json")), v.to_string()).unwrap();
    };
    let ids = [
        "4c1d2b7e-0000-4000-8000-0000000000d1",
        "4c1d2b7e-0000-4000-8000-0000000000d2",
        "4c1d2b7e-0000-4000-8000-0000000000d3",
        "4c1d2b7e-0000-4000-8000-0000000000d4",
    ];
    write(11, ids[0], Some("derived"));
    write(12, ids[1], Some("user"));
    write(13, ids[2], None);
    write(14, ids[3], Some(""));
    assert!(team::claude_name_derived(home, ids[0]));
    for sid in &ids[1..] {
        assert!(!team::claude_name_derived(home, sid));
    }
    // The registry name itself reads the same for all four.
    for sid in ids {
        assert_eq!(
            team::claude_registry_name(home, sid).as_deref(),
            Some("csr-engine-50")
        );
    }
    // With a held dream name beside a derived registry name, `name_of` (the address chain) still
    // gives the registry name, so `send_name` and SendMessage do not move.
    let keep = home.join(".claude-self-reflect/csr-companion");
    std::fs::create_dir_all(&keep).unwrap();
    assert!(offer(&keep, ids[0], "10.1.4 release coordination", T0).unwrap());
    let (name, source) = team::name_of(
        home,
        crate::bridge::item::Provider::Claude,
        ids[0],
        team::Titles::default(),
    );
    assert_eq!((name.as_str(), source), ("csr-engine-50", "registry"));
    let mut members = vec![team::solo(
        home,
        team::Viewer {
            session: ids[0],
            ..Default::default()
        },
    )];
    attach(&keep, &mut members, T0 + 60.);
    assert_eq!(
        display_name(&members[0]),
        ("10.1.4 release coordination".into(), "csr-engine-50".into())
    );
    assert_eq!(members[0].address().0, "csr-engine-50");
}

#[test]
fn display_name_falls_back_to_the_member_name_until_attach_runs() {
    let mut m = member("csr-engine-50", "registry");
    assert_eq!(display_name(&m), ("csr-engine-50".into(), String::new()));
    let h = held("10.1.4 release coordination", T0);
    m.shown = Some(display(&m, true, Some(&h), T0));
    assert_eq!(
        display_name(&m),
        ("10.1.4 release coordination".into(), "csr-engine-50".into())
    );
}
