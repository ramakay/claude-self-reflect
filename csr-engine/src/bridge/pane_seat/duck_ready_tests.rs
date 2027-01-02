//! The screens are copied from Claude Code 2.1.358 and Codex 0.180.0 in a scratch herdr 0.9.5
//! (Dec 25, 2026), with shorter rules.
use super::*;

const RULE: &str = "\u{1b}[0m\u{1b}[38;2;136;136;136m────────────────────\u{1b}[0m";

fn boxed(rows: &str, under: &str) -> String {
    format!("  said before ❯ not the prompt\n{RULE}\n{rows}\n{RULE}\n{under}\n")
}

#[test]
fn an_empty_prompt_is_empty_with_its_cursor_or_its_hint() {
    for row in [
        "❯\u{a0}\u{1b}[0m\u{1b}[7m \u{1b}[0m",
        "❯\u{a0}",
        "\u{1b}[0m\u{1b}[38;2;168;168;168m❯\u{a0}\u{1b}[0m\u{1b}[7mP\u{1b}[0m\u{1b}[2mress up to edit queued messages\u{1b}[0m",
        "\u{1b}[0m\u{1b}[1m›\u{1b}[0m \u{1b}[0m\u{1b}[2mAsk Codex to do anything\u{1b}[0m",
    ] {
        for provider in [Provider::Claude, Provider::Codex] {
            assert_eq!(prompt(&boxed(row, "  auto mode on"), provider), Prompt::Empty, "{row}");
        }
    }
}

#[test]
fn words_in_the_prompt_are_a_draft_wherever_the_cursor_stands() {
    for row in [
        "❯\u{a0}hello there\u{1b}[0m\u{1b}[7m \u{1b}[0m",
        "\u{1b}[0m\u{1b}[1m›\u{1b}[0m hello there",
        // One letter with the cursor on it, and a draft whose cursor went back to its start.
        "❯\u{a0}\u{1b}[7ma\u{1b}[0m",
        "❯\u{a0}\u{1b}[7mh\u{1b}[0mello",
        // Words on a later row only.
        "❯\u{a0}\n  second line",
        // A colour whose numbers read like "dim" is no hint.
        "❯\u{a0}\u{1b}[38;5;2mgreen words\u{1b}[0m",
        "❯\u{a0}\u{1b}[38;2;2;2;2mdark words\u{1b}[0m",
    ] {
        for provider in [Provider::Claude, Provider::Codex] {
            assert_eq!(prompt(&boxed(row, ""), provider), Prompt::Draft, "{row}");
        }
    }
}

#[test]
fn a_screen_without_the_prompt_s_box_is_not_read_as_empty() {
    for screen in [
        String::new(),
        "❯ \n".into(),
        // Codex's hook review: idle by herdr's word, and no prompt on the screen.
        "\u{1b}[7m› SessionStart   1  0  1\u{1b}[0m\n  t trust all · esc close\n".into(),
        format!("{RULE}\n❯ \n"),
        boxed("  1. Yes\n  2. No", "Enter to select"),
        boxed("", ""),
    ] {
        for provider in [Provider::Claude, Provider::Codex] {
            assert_eq!(prompt(&screen, provider), Prompt::Unknown, "{screen}");
        }
    }
}

#[test]
fn agy_bare_prompt_is_empty_only_for_agy_and_words_are_a_draft() {
    let empty = boxed(
        "\u{1b}[38;5;245m>\u{1b}[0m",
        "? for shortcuts   auto · Orchestrator",
    );
    let draft = boxed(
        "\u{1b}[38;5;245m>\u{1b}[0m half typed",
        "? for shortcuts   auto · Orchestrator",
    );
    assert_eq!(prompt(&empty, Provider::Agy), Prompt::Empty);
    assert_eq!(prompt(&draft, Provider::Agy), Prompt::Draft);
    for provider in [Provider::Claude, Provider::Codex] {
        assert_eq!(prompt(&empty, provider), Prompt::Unknown);
        assert_eq!(prompt(&draft, provider), Prompt::Unknown);
    }
}

#[test]
fn agy_timer_below_prompt_preserves_empty_draft_and_dialog_distinction() {
    let footer = format!(
        "  \x1b[38;2;224;175;104m●\x1b[0m [11:00:18] \x1b[38;2;122;162;247m15m timer\x1b[0m running\n{RULE}\n? for shortcuts           auto · Gemini Carbon · high"
    );
    let mark = "\x1b[38;2;122;162;247m>\x1b[0m";
    let screen = boxed(mark, &footer);
    assert_eq!(prompt(&screen, Provider::Agy), Prompt::Empty);
    for suffix in [" unfinished", "\n  unfinished"] {
        let draft = boxed(&format!("{mark}{suffix}"), &footer);
        assert_eq!(prompt(&draft, Provider::Agy), Prompt::Draft);
    }
    for provider in [Provider::Claude, Provider::Codex] {
        assert_eq!(prompt(&screen, provider), Prompt::Unknown);
    }
    for substitute in [
        "Approve this command?",
        "15m timer running\nAlert",
        "15m timer running extra",
    ] {
        let changed = screen.replace("15m timer\x1b[0m running", substitute);
        assert_eq!(prompt(&changed, Provider::Agy), Prompt::Unknown);
    }
}
