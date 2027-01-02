use super::*;

// ---- the popup's type: a hierarchy, one line to a row, every key on the panel

const LONG: &str = "Fresh Studio trees have no pre-commit hook, so workers must copy it from the main \
        repo before committing, and a commit on a tree without the hook would skip the quality gate \
        unnoticed until a reviewer found it. A second sentence follows it, to be its own item.";

fn popup_detail(card: ObsCard) -> Detail {
    use crate::companion::handoff::{Section, View};
    let lost = (card == ObsCard::Lost).then(|| View {
        title: LONG.into(),
        kicker: "Quiet since 10-18 10:37 · carried through 3 compactions".into(),
        sections: vec![
            Section {
                heading: "CSR's summary",
                lines: vec![
                    format!("Asked: {LONG}"),
                    format!("Done before it stopped: {LONG}"),
                    format!("Outcome: {LONG}"),
                ],
            },
            Section {
                heading: "The session",
                lines: vec![
                    "27 turns (12 yours, 12 Claude's) over 41 min".into(),
                    "From 2026-10-18 09:58 to 2026-10-18 10:39".into(),
                    "5 tool calls (0 failed), 2 files touched, 3 compactions".into(),
                    "Shape: mixed (Tools 0%, Context 36%, Other 64%)".into(),
                ],
            },
            Section {
                heading: "Where CSR keeps it",
                lines: vec![
                    "Conversation: 0123456789abcdef-0123-4567-89ab-cdef01234567 (project folder -Users-someone-projects-a-long-name)".into(),
                    "Transcript: /Users/someone/.claude/projects/-Users-someone-projects-a-long-name/0123456789abcdef-0123-4567-89ab-cdef01234567.jsonl".into(),
                    "Mirror: /Users/someone/.claude-self-reflect/mirror/0123456789abcdef.jsonl.zst (12 KB from 40 KB of transcript, 12 frames, sealed, updated 2026-10-18)".into(),
                    "Database: /Users/someone/.claude-self-reflect/csr-engine.db (conv_0123 chunks, episodes and summary)".into(),
                ],
            },
        ],
        reading: false,
        mix: Some(([0., 0.36, 0.64], "mixed")),
    });
    Detail {
        can_make_goal: false,
        same_page: false,
        card,
        viewer: crate::bridge::item::Provider::Claude,
        heading: if card == ObsCard::More {
            "Where the work stands".into()
        } else {
            card.title().into()
        },
        place: (1, 4),
        kind: (card == ObsCard::ShouldBe).then_some("memory"),
        line: LONG.into(),
        evidence: format!("Turns 2, 3: \"{LONG}\""),
        explain: LONG.into(),
        next: LONG.into(),
        copy: String::new(),
        copied: true,
        note: Some(("Claude is not at its prompt. Nothing was typed.", false)),
        send: String::new(),
        bridge_recipient: None,
        lost,
        handed: None,
        stands: None,
    }
}

type Runs = Vec<(f32, f32, f32, f32, String)>;
fn drawn(d: &Detail, height: f32) -> (Runs, Vec<KeyBox>) {
    let f = Fonts::bundled();
    let mut canvas = Canvas::new(W, height);
    let keys = overlay(&mut canvas, &f, d, height, height, &theme::DARK);
    (canvas.runs.clone(), keys)
}

#[test]
fn every_popup_row_is_one_line_inside_the_panel_and_every_key_is_on_it() {
    for height in [800., 887., 1052., 1118.] {
        for card in [
            ObsCard::Confusing,
            ObsCard::ShouldBe,
            ObsCard::More,
            ObsCard::Lost,
        ] {
            let d = popup_detail(card);
            let (runs, keys) = drawn(&d, height);
            let what = format!("{card:?} at {height} pt");
            // The panel's text column and the pane's height bound every run.
            for (l, t, r, b, w) in &runs {
                assert!(*l >= TEXT_X - 0.5, "{what}: {w:?} starts at {l}");
                assert!(*r <= TEXT_X + TEXT_W + 0.5, "{what}: {w:?} ends at {r}");
                assert!(
                    *t >= M - 0.5 && *b <= height - M + 0.5,
                    "{what}: {w:?} {t}-{b}"
                );
            }
            // No two runs share any area, and a row is one run on one line: no words repeat
            // on a second line of the same run (the "In full" popup's words are its one wrap).
            for i in 0..runs.len() {
                for j in i + 1..runs.len() {
                    let (a, b) = (&runs[i], &runs[j]);
                    let (w, h) = (a.2.min(b.2) - a.0.max(b.0), a.3.min(b.3) - a.1.max(b.1));
                    assert!(
                        !(w > 0.5 && h > 0.5),
                        "{what}: {:?} overlaps {:?}",
                        a.4,
                        b.4
                    );
                }
            }
            // Every key is whole: its label is drawn as one run, and its pill is on the panel.
            let want = cta_keys(Some(&d));
            assert_eq!(keys.len(), want.len(), "{what}");
            for ((key, label), k) in want.iter().zip(&keys) {
                assert_eq!(k.0, *key, "{what}");
                assert!(runs.iter().any(|r| r.4 == *label), "{what}: {label:?} cut");
                assert!(
                    k.1 >= TEXT_X - 0.5 && k.2 <= TEXT_X + TEXT_W + 0.5,
                    "{what}: {k:?}"
                );
                assert!(k.3 >= M && k.4 <= height - M, "{what}: {k:?}");
                assert!(
                    k.4 - k.3 >= POP_CTA_SIZE,
                    "{what}: {k:?} is shorter than its words"
                );
            }
            // Title above CTA above body above caption, by the sizes the runs were drawn at.
            let size = |w: &str| {
                runs.iter()
                    .find(|r| r.4 == w)
                    .map(|r| (r.3 - r.1) / 0.92)
                    .unwrap_or_else(|| panic!("{what}: no run {w:?}"))
            };
            assert!(
                (size(&d.heading.clone()) - POP_TITLE_SIZE).abs() < 0.05,
                "{what}"
            );
            assert!((size(want[0].1) - POP_CTA_SIZE).abs() < 0.05, "{what}");
        }
    }
}
