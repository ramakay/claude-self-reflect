use super::*;
use serde_json::json;

#[test]
fn waiter_install_upgrade_and_uninstall_preserve_other_stop_hooks() {
    let user = json!({"type":"command", "command":"/tmp/user-stop"});
    let mut settings = json!({"hooks":{"Stop":[{"matcher":"*", "hooks":[
        {"type":"command", "command":"/old/csr-engine hook stop"}, user.clone()
    ]}]}});
    assert!(missing_csr_hook_events_in(&settings).contains(&"Stop".into()));
    let config = generate_hook_config("/new/csr-engine");
    for _ in 0..2 {
        merge_hook_config(&mut settings, &config).unwrap();
        assert!(missing_csr_hook_events_in(&settings).is_empty());
        let stop = settings["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0], json!({"matcher":"*", "hooks":[user.clone()]}));
        assert_eq!(
            stop[1]["hooks"],
            json!([
                {"type":"command","command":"/new/csr-engine hook stop"},
                {"type":"command","command":"/new/csr-engine hook bridge-wait","asyncRewake":true,"timeout":86400}
            ])
        );
    }
    remove_csr_hooks(&mut settings);
    assert_eq!(
        settings,
        json!({"hooks":{"Stop":[{"matcher":"*","hooks":[user]}]}})
    );
}
