use super::*;

const T0: f64 = 1_800_000_000.;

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
