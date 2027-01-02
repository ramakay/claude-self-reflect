//! Vendor-aware copy and helpers so Codex and agy sessions read like Claude sessions.

use std::borrow::Cow;

use serde_json::Value;

use crate::bridge::item::Provider;

use super::{
    bridge_view::provider_display,
    dreams, paths,
    render::{
        instrument::{evidence_receipt, should_be_kind, Composition},
        theme::Tokens,
    },
    string,
};

/// Whether the active composition viewer is Claude Code.
pub(crate) fn is_claude(c: &Composition) -> bool {
    composition_provider(c) == Provider::Claude
}

/// Whether a session ID belongs to Claude Code (not `codex:` or `agy:`).
pub(crate) fn is_claude_sid(sid: &str) -> bool {
    session_provider(sid) == Provider::Claude
}

/// Human-facing vendor name (`Claude`, `Codex`, or `agy`).
pub(crate) fn vendor_name(provider: Provider) -> &'static str {
    provider_display(provider)
}

/// The active viewer's provider for a frame composition, falling back to Claude when unknown.
pub(crate) fn composition_provider(c: &Composition) -> Provider {
    c.bridge
        .card
        .viewer_provider
        .or_else(|| {
            c.bridge
                .team
                .iter()
                .find(|m| m.you)
                .and_then(|m| Provider::parse(&m.provider))
        })
        .unwrap_or(Provider::Claude)
}

/// The session's provider from its qualified session ID (`codex:<id>`, `agy:<id>`), else Claude.
pub(crate) fn session_provider(sid: &str) -> Provider {
    paths::vendor_session(sid).map_or(Provider::Claude, |(provider, _)| provider)
}

/// What CSR can do here: the sell lines under an empty session or the dreams-off offer.
pub(crate) fn sells(provider: Provider) -> [String; 3] {
    [
        "Ask about past work. CSR finds it.".to_owned(),
        format!("Code changed? CSR warns {}.", vendor_name(provider)),
        "CSR keeps the threads you dropped.".to_owned(),
    ]
}

/// Map a should-be kind label to the active vendor's rules file where applicable.
pub(crate) fn should_be_kind_for(kind: &'static str, provider: Provider) -> &'static str {
    match (kind, provider) {
        ("CLAUDE.md rule", Provider::Codex) => "AGENTS.md rule",
        ("CLAUDE.md rule", Provider::Agy) => "GEMINI.md rule",
        _ => kind,
    }
}

pub(crate) fn composition_sells(c: &Composition) -> [String; 3] {
    sells(composition_provider(c))
}

pub(crate) fn composition_should_be_kind(c: &Composition, item: &Value) -> &'static str {
    should_be_kind_for(should_be_kind(item), composition_provider(c))
}

pub(crate) fn obs_text(c: &Composition, item: &Value, should: bool) -> String {
    observation_text_for(item, should, composition_provider(c))
}

pub(crate) fn session_answer_word<'a>(s: &Value, word: &'a str) -> Cow<'a, str> {
    answer_word_for(word, session_provider(string(&s["id"])))
}

/// One observation row as the plain-text pane writes it, naming the viewer's vendor rules file.
pub(crate) fn observation_text_for(item: &Value, should: bool, provider: Provider) -> String {
    if item["same_page"] == true {
        return string(&item["line"]).to_owned();
    }
    let kind = should_be_kind_for(should_be_kind(item), provider);
    format!(
        "{}{} · {}",
        if should {
            format!("{kind}: ")
        } else {
            String::new()
        },
        string(&item["line"]),
        evidence_receipt(item)
    )
}

/// Human-readable dream answer label for the active session vendor.
pub(crate) fn answer_word_for<'a>(word: &'a str, provider: Provider) -> Cow<'a, str> {
    if word == "sent" {
        Cow::Owned(format!("sent to {}", vendor_name(provider)))
    } else {
        Cow::Borrowed(dreams::answer_word(word))
    }
}

/// Fallback header context ink color when raw token counts are absent (e.g. Codex / agy).
pub(crate) fn ctx_percent_color(percent: u32, t: &Tokens) -> [u8; 4] {
    if percent >= 85 {
        t.risk
    } else if percent >= 70 {
        t.amber
    } else {
        t.quiet
    }
}

/// Outcome of attempting to type a popup draft into the agent pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendOutcome {
    NoPane,
    Typed,
    NotAtPrompt,
}

/// Status note for `s` / `r` popup send attempts, naming the active session's vendor.
pub(crate) fn send_popup_note(provider: Provider, outcome: SendOutcome) -> (&'static str, bool) {
    match (provider, outcome) {
        (Provider::Pi, _) => ("Use Pi’s native receiver.", false),
        (Provider::Claude, SendOutcome::NoPane) => ("No Claude pane to type into.", false),
        (Provider::Codex, SendOutcome::NoPane) => ("No Codex pane to type into.", false),
        (Provider::Agy, SendOutcome::NoPane) => ("No agy pane to type into.", false),
        (Provider::Claude, SendOutcome::Typed) => (
            "Typed into Claude's prompt. Press Enter there to send.",
            true,
        ),
        (Provider::Codex, SendOutcome::Typed) => (
            "Typed into Codex's prompt. Press Enter there to send.",
            true,
        ),
        (Provider::Agy, SendOutcome::Typed) => {
            ("Typed into agy's prompt. Press Enter there to send.", true)
        }
        (Provider::Claude, SendOutcome::NotAtPrompt) => {
            ("Claude is not at its prompt. Nothing was typed.", false)
        }
        (Provider::Codex, SendOutcome::NotAtPrompt) => {
            ("Codex is not at its prompt. Nothing was typed.", false)
        }
        (Provider::Agy, SendOutcome::NotAtPrompt) => {
            ("agy is not at its prompt. Nothing was typed.", false)
        }
    }
}

/// Footer key label for entering a Lost and found handoff into the active session's prompt.
pub(crate) fn enter_in_label(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "enter in Claude Code",
        Provider::Codex => "enter in Codex",
        Provider::Pi => "copy for Pi",
        Provider::Agy => "enter in agy",
    }
}

/// Active vendor encoded on `page["head"]["vendor"]`, defaulting to Claude.
pub(crate) fn page_vendor(page: &Value) -> Provider {
    page["head"]["vendor"]
        .as_str()
        .and_then(Provider::parse)
        .unwrap_or(Provider::Claude)
}

/// Prompt-send hint line for a row in `pages::draw_page`.
pub(crate) fn page_prompt_hint<'a>(
    item: &'a Value,
    sent: &Value,
    provider: Provider,
) -> Cow<'a, str> {
    if let Some(h) = item["hint"].as_str() {
        return Cow::Borrowed(h);
    }
    let who = vendor_name(provider);
    Cow::Owned(if sent[0] == item["key"] {
        if sent[1] == true {
            format!("✓ now in {who}'s prompt")
        } else {
            format!("✗ couldn't reach {who}'s pane")
        }
    } else {
        format!("↳ click again → {who}'s prompt")
    })
}

/// True when a Codex or agy session has recorded messages, prompts, talk, or replies.
pub(crate) fn has_vendor_activity(s: &Value) -> bool {
    paths::vendor_session(string(&s["id"])).is_some()
        && (s["messages"].as_u64().unwrap_or(0) > 0
            || !super::array(&s["typed"]).is_empty()
            || !super::array(&s["talk"]).is_empty()
            || s["said"].as_array().is_some_and(|a| !a.is_empty()))
}

/// A session's own live bridge turns also prove it is active.
pub(crate) fn apply_bridge_activity(c: &mut Composition, sid: &str) {
    let Some((_, id)) = paths::vendor_session(sid) else {
        return;
    };
    if c.bridge.turns.iter().any(|turn| turn.origin_session == id) {
        c.empty_session = false;
        if c.dream.state == super::render::instrument::Batch::Empty {
            c.dream.state = super::render::instrument::Batch::Nothing;
        }
    }
}

/// Footer keys shown on the Usage card (`i figure` applies only to Claude sessions).
pub(crate) fn usage_keys(c: &Composition) -> &'static [(&'static str, &'static str)] {
    if is_claude(c) {
        &[("v", "back"), ("i", "figure")]
    } else {
        &[("v", "back")]
    }
}

/// Plain text footer line rendered under the instrument view.
pub(crate) fn instrument_footer(c: &Composition) -> String {
    format!(
        "{}l changes  t threads  {}b theme  q close",
        if c.dream.queue.is_empty() {
            ""
        } else {
            "d queue  "
        },
        if is_claude(c) { "i figure  " } else { "" }
    )
}

/// Append observed context age onto the active session node in the bridge card.
pub(crate) fn attach_observed_age(
    bridge: &mut super::bridge_view::BridgeSnapshot,
    c: &Composition,
    now: f64,
) {
    if let Some(at) = c.figure["ctx"]["observed_at"].as_f64() {
        if let Some(node) = bridge
            .card
            .nodes
            .iter_mut()
            .find(|n| n.is_self && !n.state.is_empty())
        {
            node.state
                .push_str(&super::render::bridge_card::reading_age(at, now));
        }
    }
}

/// Rows the calm usage headline leads with for `viewer` (own vendor first when measured).
pub(super) fn calm_rows(
    claude: &[super::forecast::Row],
    vendors: &[super::forecast::Row],
    viewer: Provider,
) -> Vec<super::forecast::Row> {
    let own: Vec<_> = vendors
        .iter()
        .filter(|r| match viewer {
            Provider::Claude => false,
            Provider::Codex => r.code == "CX",
            Provider::Pi => false,
            Provider::Agy => r.code.starts_with("AGY-"),
        })
        .cloned()
        .collect();
    if !own.is_empty() {
        own
    } else if claude.is_empty() {
        vendors.to_vec()
    } else {
        claude.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sells_and_kinds_and_answers_match_session_vendor() {
        assert_eq!(
            sells(Provider::Claude)[1],
            "Code changed? CSR warns Claude."
        );
        assert_eq!(sells(Provider::Codex)[1], "Code changed? CSR warns Codex.");
        assert_eq!(sells(Provider::Agy)[1], "Code changed? CSR warns agy.");

        assert_eq!(
            should_be_kind_for("CLAUDE.md rule", Provider::Claude),
            "CLAUDE.md rule"
        );
        assert_eq!(
            should_be_kind_for("CLAUDE.md rule", Provider::Codex),
            "AGENTS.md rule"
        );
        assert_eq!(
            should_be_kind_for("CLAUDE.md rule", Provider::Agy),
            "GEMINI.md rule"
        );
        assert_eq!(should_be_kind_for("skill", Provider::Codex), "skill");

        assert_eq!(answer_word_for("sent", Provider::Claude), "sent to Claude");
        assert_eq!(answer_word_for("sent", Provider::Codex), "sent to Codex");
        assert_eq!(answer_word_for("sent", Provider::Agy), "sent to agy");
        assert_eq!(
            answer_word_for("ask_claude", Provider::Codex),
            "delivery not confirmed"
        );
    }

    #[test]
    fn session_and_observation_text_respect_vendor_prefix() {
        assert_eq!(session_provider("s1"), Provider::Claude);
        assert_eq!(session_provider("codex:s1"), Provider::Codex);
        assert_eq!(session_provider("agy:s1"), Provider::Agy);

        let item =
            json!({"kind": "rule", "line": "Keep tests green", "evidence": "Turn 4: run test"});
        assert!(
            observation_text_for(&item, true, Provider::Claude)
                == "CLAUDE.md rule: Keep tests green · turn 4",
            "vendor observation wording"
        );
        assert!(
            observation_text_for(&item, true, Provider::Codex)
                == "AGENTS.md rule: Keep tests green · turn 4",
            "vendor observation wording"
        );
        assert!(
            observation_text_for(&item, true, Provider::Agy)
                == "GEMINI.md rule: Keep tests green · turn 4",
            "vendor observation wording"
        );
    }

    #[test]
    fn only_the_viewers_own_turn_hides_new_session_help() {
        use super::super::{
            bridge_view::BridgeTurnView,
            render::instrument::{text_rows, Batch, Open},
        };

        for sid in ["codex:own-session", "agy:own-session"] {
            let mut c = Composition::build(&json!({}), &json!({"id": sid}), 1.0);
            let shows_help = |c: &Composition| {
                text_rows(c, 100, 60, Open::default())
                    .iter()
                    .any(|line| line.contains("Ask about past work. CSR finds it."))
            };
            assert!(shows_help(&c), "fresh {sid}");
            c.bridge.turns.push(BridgeTurnView {
                origin_session: "peer-session".into(),
                origin_label: "Claude".into(),
                prompt: "A peer's prompt".into(),
                ..BridgeTurnView::default()
            });
            apply_bridge_activity(&mut c, sid);
            assert!(shows_help(&c), "peer turn for {sid}");
            assert_eq!(c.dream.state, Batch::Empty);

            c.bridge.turns.push(BridgeTurnView {
                origin_session: "own-session".into(),
                origin_label: "You".into(),
                prompt: "The viewer's prompt".into(),
                ..BridgeTurnView::default()
            });
            apply_bridge_activity(&mut c, sid);
            assert!(!shows_help(&c), "own turn for {sid}");
            assert_eq!(c.dream.state, Batch::Nothing);
        }
    }

    #[test]
    fn ctx_percent_color_uses_amber_and_risk_thresholds() {
        let t = super::super::render::theme::Theme::Dark.tokens();
        assert_eq!(ctx_percent_color(40, t), t.quiet);
        assert_eq!(ctx_percent_color(70, t), t.amber);
        assert_eq!(ctx_percent_color(85, t), t.risk);
        assert_eq!(ctx_percent_color(95, t), t.risk);
    }
}
