#[path = "fake_herdr.rs"]
mod fake_herdr;
use super::*;
use fake_herdr::FakeHerdr;

#[test]
fn bridge_popup_send_accepts_its_vendor_alias_and_refuses_a_different_session() {
    for provider in [Provider::Codex, Provider::Agy] {
        // Versioned executables pass the foreground check. Follow reports a bare
        // session ID for these executable names.
        let fake = FakeHerdr::new(&format!("{}-cli", provider.as_str()));
        let (room, sid, _) = vendor_fixture(provider);
        let mut a = args("main", &sid, 35, 30);
        a.repo.clone_from(&room.repo);
        a.agent = Some("fake-agent".into());
        let mut pane = Pane::new(room.paths.clone(), &a);
        pane.pixels = false;
        pane.frame(35, 30, NOW);
        pane.key("g");
        pane.frame(35, 30, NOW);
        pane.key("1");
        pane.frame(35, 30, NOW);
        for (id, expected) in [("other", false), ("vendor-fixture", true), ("", true)] {
            let info = json!({"result":{"pane":{"agent_session":{"kind":"id", "value":id}}}});
            fs::write(fake.dir.path().join("session"), info.to_string()).unwrap();
            let before = fake.calls().len();
            pane.key("s");
            let calls = fake.calls();
            let added = &calls[before..];
            assert!(
                added.iter().any(|c| c.starts_with("pane send-text")) == expected,
                "Bridge draft follows the session reported at the keypress"
            );
            assert!(
                added
                    .iter()
                    .filter(|c| c.starts_with("pane process-info"))
                    .count()
                    == 1,
                "send checks the foreground process once"
            );
            assert!(
                added.iter().filter(|c| c.starts_with("pane get")).count() == 1,
                "send checks the pane record once"
            );
        }
    }
}
