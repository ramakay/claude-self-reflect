use super::*;

#[test]
fn the_picture_panel_is_the_default_wherever_it_can_be_drawn() {
    // Nothing set, a terminal with pictures.
    assert_eq!(choose(true, None, false, true), Choice::Picture);
    // The value the panel sets for itself, carried into its own exec, is no wish for another.
    assert_eq!(
        choose(true, Some(SETTINGS[0].1), false, true),
        Choice::Picture
    );
    assert_eq!(choose(true, Some(""), false, true), Choice::Picture);
}

#[test]
fn each_reason_for_the_classic_panel_is_enough_by_itself() {
    let classic = |built, switch, gave_up, pictures| {
        matches!(choose(built, switch, gave_up, pictures), Choice::Classic(_))
    };
    assert!(classic(false, None, false, true), "not in this build");
    assert!(classic(true, Some(CLASSIC), false, true), "switched off");
    assert!(classic(true, Some(" classic "), false, true));
    assert!(classic(true, None, true, true), "it failed once");
    assert!(
        classic(true, None, false, false),
        "a terminal without pictures"
    );
}

#[test]
fn the_classic_panel_starts_without_the_picture_panel_s_settings() {
    let names = |env: &[(OsString, OsString)]| -> Vec<String> {
        env.iter()
            .map(|(n, _)| n.to_string_lossy().into_owned())
            .collect()
    };
    let env = classic_env("a\nreason");
    let names = names(&env);
    for (name, _) in &SETTINGS[..2] {
        assert!(!names.iter().any(|n| n == name), "{name}");
    }
    assert_eq!(names.iter().filter(|n| *n == GAVE_UP).count(), 1);
    let (_, why) = env.iter().find(|(n, _)| n == GAVE_UP).unwrap();
    assert_eq!(why, "a reason");
    // Its first failed try: the next one is due in a minute.
    let (_, next) = env.iter().find(|(n, _)| n == AGAIN).unwrap();
    let next = Again::read(next.to_str().unwrap()).unwrap();
    assert_eq!(next.failed, 1);
    assert!((next.at - paths::now() - 60.).abs() < 5., "{next:?}");
}

#[test]
fn a_failed_try_is_followed_by_another_after_1_5_30_and_then_every_60_minutes() {
    let short = Duration::from_secs(3);
    let mut next = None;
    for (n, minutes) in [1., 5., 30., 60., 60.].into_iter().enumerate() {
        let again = Again::after(next, short, 1000.);
        assert_eq!((again.failed, again.at), (n + 1, 1000. + 60. * minutes));
        assert!(!again.due(again.at - 1.));
        assert!(again.due(again.at));
        assert_eq!(Again::read(&again.write()), Some(again));
        next = Some(again);
    }
    // A picture panel that was well for a while starts the count again.
    assert_eq!(Again::after(next, WELL, 1000.).failed, 1);
    // The clock was set back by a day.
    assert!(next.unwrap().due(1000. - 86_400.));
    assert_eq!(Again::read("noted"), None);
}
