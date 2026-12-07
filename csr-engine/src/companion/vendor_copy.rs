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
            "asked the agent"
        );
    }

    #[test]
    fn session_and_observation_text_respect_vendor_prefix() {
        assert_eq!(session_provider("s1"), Provider::Claude);
        assert_eq!(session_provider("codex:s1"), Provider::Codex);
        assert_eq!(session_provider("agy:s1"), Provider::Agy);

        let item =
            json!({"kind": "rule", "line": "Keep tests green", "evidence": "Turn 4: run test"});
        assert_eq!(
            observation_text_for(&item, true, Provider::Claude),
            "CLAUDE.md rule: Keep tests green · turn 4"
        );
        assert_eq!(
            observation_text_for(&item, true, Provider::Codex),
            "AGENTS.md rule: Keep tests green · turn 4"
        );
        assert_eq!(
            observation_text_for(&item, true, Provider::Agy),
            "GEMINI.md rule: Keep tests green · turn 4"
        );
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
