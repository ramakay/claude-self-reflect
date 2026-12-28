use super::*;

// There are seven sizes for every keyless fixture. Each scheduled fixture test handles the
// complete stack for those sizes, with independent mouse and close cases.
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
        fn all_keyless_fixtures_are_covered() {
            let mut scheduled = vec![$($fixture),*];
            let mut expected: Vec<_> = FIXTURES.iter().filter(|f| f.keys.is_empty()).map(|f| f.name).collect();
            scheduled.sort_unstable();
            expected.sort_unstable();
            assert_eq!(scheduled, expected);
            assert!([$($witness),*].contains(&true));
        }
    }
}

stack_tests! {
    lost_threads: "lost-threads", false;
    same_page: "same-page", false;
    few: "few", false;
    many: "many", true;
    all_dreams: "all-dreams", false;
    quiet: "quiet", false;
    long_text: "long-text", false;
    empty: "empty", false;
    offer: "offer", false;
    compacting: "compacting", false;
    compacted: "compacted", false;
    away: "away", false;
    native_warn: "native-warn", false;
    agents_bar: "agents-bar", false;
    perf_red: "perf-red", false;
    perf_long_label: "perf-long-label", false;
    every_kind: "every-kind", false;
    bridge_main: "bridge-main", false;
}

macro_rules! kind_tests {
    ($( $test:ident : $kind:literal; )*) => {
        $(#[test]
        fn $test() {
            every_should_be_kind_is_drawn_whole_and_overlaps_nothing($kind);
        })*
        #[test]
        fn all_should_be_kinds_are_covered() {
            let mut scheduled = vec![$($kind),*];
            let mut expected: Vec<_> = SHOULD_BE_KINDS.iter().map(|(raw, _)| *raw).collect();
            expected.push("an-unknown-kind");
            scheduled.sort_unstable();
            expected.sort_unstable();
            assert_eq!(scheduled, expected);
        }
    }
}

kind_tests! {
    should_be_skill: "skill";
    should_be_memory: "memory";
    should_be_hook: "hook";
    should_be_claude_md: "CLAUDE.md";
    should_be_claude_md_rule: "CLAUDE.md rule";
    should_be_claude_md_alias: "claude_md";
    should_be_rule: "rule";
    should_be_tool: "tool";
    should_be_empty: "";
    should_be_unknown: "an-unknown-kind";
}
