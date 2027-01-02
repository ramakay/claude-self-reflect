use super::*;

const STACK_WITNESSES: &[&str] = &[
    "lost-threads",
    "many",
    "all-dreams",
    "long-text",
    "compacting",
    "compacted",
    "native-warn",
    "every-kind",
    "perf-long-label",
    "bridge-main",
];

// Pane-matrix checks retain every fixture at selected geometry boundaries. The costlier stack
// open/tap/close journeys stay on ten witnesses spanning stack density and content classes.
macro_rules! stack_tests {
    ($( $test:ident : $fixture:literal, $witness:literal; )*) => {
        $(
            #[test]
            fn $test() {
                let fixture = FIXTURES.iter().find(|f| f.name == $fixture).unwrap();
                every_folded_card_opens_from_the_stack(fixture, $witness);
            }
        )*
        #[test]
        fn stack_witnesses_cover_registry_and_special_contents() {
            let mut scheduled = vec![$($fixture),*];
            let mut expected = STACK_WITNESSES.to_vec();
            scheduled.sort_unstable();
            expected.sort_unstable();
            assert_eq!(scheduled, expected);
            assert!(scheduled.iter().all(|name| FIXTURES.iter().any(|f| f.name == *name && f.keys.is_empty())));
            assert!([$($witness),*].contains(&true));
        }
    }
}

stack_tests! {
    lost_threads: "lost-threads", false;
    many: "many", true;
    all_dreams: "all-dreams", false;
    long_text: "long-text", false;
    compacting: "compacting", false;
    compacted: "compacted", false;
    native_warn: "native-warn", false;
    perf_long_label: "perf-long-label", false;
    every_kind: "every-kind", false;
    bridge_main: "bridge-main", false;
}

#[test]
fn all_should_be_kinds_are_drawn_whole_including_the_fallback() {
    for (kind, _) in SHOULD_BE_KINDS {
        every_should_be_kind_is_drawn_whole_and_overlaps_nothing(kind);
    }
    every_should_be_kind_is_drawn_whole_and_overlaps_nothing("an-unknown-kind");
}
