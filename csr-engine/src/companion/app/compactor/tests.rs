//! The compactor's tests: 1:1 ports of the removed `compact.test.ts` (the rules without an engine,
//! the hooks against a scripted Claude Code), the removed `r5.test.ts` and the three marker tests
//! of the removed `companion.test.ts`. The Rust name of each is the TypeScript name, snake-cased.
//!
//! This file holds the rules, which need no engine. `kit` is the scripted Claude Code and the
//! fake outside the TypeScript's `world()` was (it answered `process.run`, `fs.*` and `env.get`),
//! and `engine` the tests that drive the hooks with it. Nothing reads or writes the real HOME.

pub(crate) mod kit;
mod owed;

use super::rules::rule_in;
use crate::companion::send::{own_words, strip_forwards};
use kit::{ask_claude, some};

const SEND_CARD: usize = 1200;

// Forward grammar v2, its required tests on this side; the removed `test_pane.py` emits the same
// forms from the removed `pane.py`'s real emitters. astra r3 #5: a closing quote was searched past
// a known cut; #6: a v1 body opening on a quoted phrase read as a closed envelope; #7: the band's
// question took the person's words on its line.
#[test]
fn forward_grammar_v2_each_kind_round_trips_to_exactly_the_reply_v1_is_never() {
    let pane = "CSR's dreamer asked this while you worked, quoted: “What if the pane said \
                \"fresh\" first?” Its reasoning: “Say \"fresh\". It reads oddly.”";
    let card = "CSR's compaction card (compacted by csr), quoted: “Context: 274k → 70k tokens. \
                Learnt: Never skip validation.”";
    let story = "CSR's story of this session, rev 2, quoted: “We moved the \"queue\".”";
    for sent in [pane, card, story] {
        assert_eq!(
            own_words(&format!("Before: {sent} after, keep it frozen.")),
            "Before: after, keep it frozen."
        );
        assert_eq!(own_words(&format!("2{sent}")), "");
        assert_eq!(own_words(&format!("{sent}\nmine")), "mine");
    }
    assert_eq!(
        rule_in(&format!("{card} Never compact on a Friday.")),
        some("Never compact on a Friday.")
    );
    let long = format!(
        "CSR's compaction card (compacting), quoted: “{}…”",
        "y".repeat(SEND_CARD - 47)
    );
    assert_eq!(long.chars().count(), SEND_CARD);
    assert_eq!(own_words(&format!("{long} mine")), "mine");
    // CJK body
    assert_eq!(
        own_words("CSR's compaction card (compacting), quoted: “カードの本文。”\u{3000}次は？"),
        "次は？"
    );
    // v2 band: words before the question on its line are the person's; a question with its own
    // quotes round-trips
    for line in ["What if we reuse the palette?", "What if “Queue” moved?"] {
        let fill = ask_claude(line, "Reuse “it”", "* Shared “colours”.");
        assert_eq!(
            strip_forwards(&format!(
                "Keep the deployment frozen. {fill}\nNo, keep the current palette."
            )),
            "Keep the deployment frozen.\n\nNo, keep the current palette."
        );
        assert_eq!(strip_forwards(&format!("{fill}\n\nNo.")), "No.");
        assert_eq!(strip_forwards(&format!("2{fill}")), "");
    }
    // v1 (header then ':'), each kind: cut to one_line's cut or the end of its line, whatever
    // quotes its body opens on
    let card_v1 = "CSR's compaction card (compacting): “Queue” was moved. Never skip validation.";
    assert_eq!(own_words(card_v1), "");
    assert_eq!(rule_in(card_v1), None);
    assert_eq!(
        own_words(
            "CSR's dreamer asked this while you worked: “What if?” Its reasoning: “Queue” \
             moved. Never wait.\nmine"
        ),
        "mine"
    );
    assert_eq!(
        own_words("CSR's story of this session, rev 3: “Queue” moved. Never wait."),
        ""
    );
    assert_eq!(
        own_words("CSR's compaction card (compacting): 「キュー」が移動。"),
        ""
    );
    let v1 = "CSR's dreamer asked this while you worked: “What if?” Its reasoning: ";
    // astra r3 #5: exactly 700, cut
    let at700 = format!("{v1}“{}…", "x".repeat(698 - v1.chars().count()));
    assert_eq!(at700.chars().count(), 700);
    assert_eq!(
        own_words(&format!("{at700} Keep “my words” exactly.")),
        "Keep “my words” exactly."
    );
    let card1200 = format!(
        "CSR's compaction card (compacting): {}…",
        "z".repeat(1199 - 36)
    );
    assert_eq!(card1200.chars().count(), 1200);
    assert_eq!(
        own_words(&format!("{card1200} Keep “my words” exactly.")),
        "Keep “my words” exactly."
    );
}
