use super::*;

#[test]
fn automatic_wake_defaults_on_and_file_and_environment_can_turn_it_off() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path();
    assert!(enabled_with_env(keep, None));
    write(keep, false).unwrap();
    assert!(!enabled_with_env(keep, None));
    assert!(!enabled_with_env(keep, Some("1")));
    assert_eq!(line(keep), "Auto Bridge wake: off");
    write(keep, true).unwrap();
    assert!(enabled_with_env(keep, None));
    assert!(!enabled_with_env(keep, Some("0")));
}
