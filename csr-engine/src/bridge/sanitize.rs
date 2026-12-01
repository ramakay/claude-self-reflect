//! Fail-closed sanitizer for all bridge traffic (summaries, structured data,
//! paths, and optional bodies).
//!
//! Policy (owner call + Fable G6 / Risk #2):
//! - Content (diffs, file excerpts, transcripts, tool output) may cross once
//!   the user opted in at setup.
//! - Secrets NEVER cross: redact in place with `[secret redacted: <kind>]`.
//!   Reject the whole publish if `CSR_NO_SECRET_SCRUB=1` (`redact::scrub_disabled`)
//!   or if a post-scrub verification pass still finds an unredacted credential.
//! - Uses `redact::scrub_inline` (all 13 `KINDS` + uppercase inline `ENV=val`)
//!   plus narrowed `Authorization: Bearer/Basic/Token`, standalone high-entropy
//!   `Bearer`, and `xai-`/`hf_` token rules. Deliberately omits `redact_private`'s
//!   broad lowercase `token = "..."` rule so ordinary code diffs are not mangled.
//! - Structured `data` JSON keys matching credential names are redacted via
//!   `companion::private::redact_value` semantics.
//! - CSR's own payloads are stripped from bodies (`remove_hook_wrappers`,
//!   `strip_hits`, and machine-sentinel lines) and rejected outright in summaries.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::Value;

use super::{MAX_BODY_BYTES, MAX_SUMMARY_BYTES};
use crate::bridge::item::truncate_utf8;
use crate::extraction::provenance::{contains_machine_sentinel, is_csr_emission};
use crate::import::contamination::{has_csr_text, remove_hook_wrappers, strip_hits};
use crate::redact;

/// Reasons the bridge sanitizer rejects an item fail-closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SanitizeError {
    /// `CSR_NO_SECRET_SCRUB=1` is set; bridge refuses all publishes fail-closed.
    ScrubDisabled,
    /// Summary matched a CSR emission or machine sentinel (echo guard).
    ContaminatedSummary,
    /// Summary is empty after sanitization.
    EmptySummary,
    /// Data must be a JSON object and cannot carry machine sentinels or bad paths.
    InvalidData(String),
    /// Explicit body exceeds the 64 KiB cap.
    BodyTooLarge { bytes: usize, cap: usize },
    /// Post-scrub check still matched a credential (fail closed).
    UnredactableSecret,
}

impl std::fmt::Display for SanitizeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ScrubDisabled => write!(
                f,
                "bridge publish refused: secret scrubbing is disabled (CSR_NO_SECRET_SCRUB=1)"
            ),
            Self::ContaminatedSummary => {
                write!(
                    f,
                    "bridge publish refused: summary contains CSR emission text"
                )
            }
            Self::EmptySummary => write!(f, "bridge publish refused: summary is empty"),
            Self::InvalidData(msg) => write!(f, "bridge publish refused: invalid data ({msg})"),
            Self::BodyTooLarge { bytes, cap } => write!(
                f,
                "bridge publish refused: body is {bytes} bytes (max {cap})"
            ),
            Self::UnredactableSecret => {
                write!(f, "bridge publish refused: secret could not be redacted")
            }
        }
    }
}

impl std::error::Error for SanitizeError {}

static PRIVATE_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<private>.*?</private>").expect("private tag regex"));

static AUTH_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(authorization["']?\s*[:=]\s*["']?(?:bearer|basic|token)\s+)([A-Za-z0-9._~+/=\-]{8,})"#,
    )
    .expect("auth header regex")
});

static BEARER_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(bearer\s+)([A-Za-z0-9._~+/=\-]{12,})").expect("bearer token regex")
});

static XAI_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bxai-[A-Za-z0-9]{16,}").expect("xai key regex"));

static HF_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bhf_[A-Za-z0-9]{20,}").expect("hf token regex"));

static CREDENTIAL_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^[A-Za-z0-9_.-]*?(?:password|passwd|secret|token|api[_-]?key|",
        r"access[_-]?key|private[_-]?key|client[_-]?secret|auth|authorization)$"
    ))
    .expect("credential key regex")
});

fn is_credential_key(key: &str) -> bool {
    CREDENTIAL_KEY_RE.is_match(key)
}

/// Private spans can continue in the next line or event. Keep that state per
/// stream and apply the same credential scrubber used by the bridge database.
#[derive(Default)]
pub(super) struct StreamScrub {
    private: bool,
    private_key: bool,
    partial_tags: std::collections::BTreeMap<String, String>,
}

impl StreamScrub {
    pub(super) fn text(&mut self, text: &str) -> Result<String, SanitizeError> {
        let mut visible = String::new();
        let lower = text.to_ascii_lowercase();
        let mut start = 0;
        loop {
            if self.private_key {
                let Some(end) = redact::PRIVATE_KEY_END.find_at(text, start) else {
                    break;
                };
                self.private_key = false;
                start = end.end();
                continue;
            }
            let tag = if self.private {
                "</private>"
            } else {
                "<private>"
            };
            let next_tag = lower[start..].find(tag).map(|offset| start + offset);
            if let Some(begin) = (!self.private)
                .then(|| redact::PRIVATE_KEY_BEGIN.find_at(text, start))
                .flatten()
                .filter(|begin| next_tag.is_none_or(|tag| begin.start() < tag))
            {
                visible.push_str(&text[start..begin.start()]);
                visible.push_str("[secret redacted: private_key_block]");
                self.private_key = true;
                start = begin.end();
                continue;
            }
            let Some(end) = next_tag else {
                if !self.private {
                    visible.push_str(&text[start..]);
                }
                break;
            };
            if !self.private {
                visible.push_str(&text[start..end]);
                visible.push_str("[private redacted]");
            }
            self.private = !self.private;
            start = end + tag.len();
        }
        scrub_bridge_text(&visible).map(|(clean, _)| clean)
    }

    pub(super) fn event(&mut self, event: &Value) -> Result<Value, SanitizeError> {
        if redact::scrub_disabled() {
            return Err(SanitizeError::ScrubDisabled);
        }
        self.event_at(event, "")
    }

    fn event_at(&mut self, event: &Value, path: &str) -> Result<Value, SanitizeError> {
        match event {
            Value::String(text) => {
                // Provider deltas can split a tag across records in the same field.
                let previous = self.partial_tags.remove(path).unwrap_or_default();
                let text = previous + text;
                let mut clean = self.text(&text)?;
                let tag = if self.private {
                    "</private>"
                } else {
                    "<private>"
                };
                if let Some(start) = text.rfind('<').filter(|_| !self.private_key) {
                    let tail = &text[start..];
                    if tag.starts_with(&tail.to_ascii_lowercase()) && tail.len() < tag.len() {
                        if self.partial_tags.len() >= 256 {
                            return Err(SanitizeError::InvalidData(
                                "too many partial stream tags".into(),
                            ));
                        }
                        self.partial_tags.insert(path.into(), tail.into());
                        if clean.ends_with(tail) {
                            clean.truncate(clean.len() - tail.len());
                        }
                    }
                }
                Ok(Value::String(clean))
            }
            Value::Array(values) => values
                .iter()
                .enumerate()
                .map(|(i, value)| self.event_at(value, &format!("{path}[{i}]")))
                .collect(),
            Value::Object(values) => values
                .iter()
                .map(|(key, value)| {
                    let clean_key = scrub_bridge_text(key)?.0;
                    let clean_value = if is_credential_key(key) && !value.is_null() {
                        Value::String("[secret redacted: credential_field]".into())
                    } else {
                        self.event_at(value, &format!("{path}/{key:?}"))?
                    };
                    Ok((clean_key, clean_value))
                })
                .collect::<Result<serde_json::Map<_, _>, _>>()
                .map(Value::Object),
            _ => Ok(event.clone()),
        }
    }
}

fn looks_like_high_entropy_token(value: &str) -> bool {
    if value.starts_with("[secret") || value.starts_with("[redacted") {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if ["example", "placeholder", "changeme", "your_token", "xxxx"]
        .iter()
        .any(|w| lower.contains(w))
    {
        return false;
    }
    value
        .chars()
        .any(|c| c.is_ascii_digit() || "_~+/=-".contains(c))
}

/// Scrub secrets and `<private>` blocks from arbitrary bridge text.
/// Returns `(cleaned, redaction_count)`.
///
/// Caller must check `redact::scrub_disabled()` first (fail-closed).
fn scrub_once(text: &str) -> (String, usize) {
    let mut hits = 0usize;
    let mut step1 = if PRIVATE_TAG_RE.is_match(text) {
        PRIVATE_TAG_RE
            .replace_all(text, |_: &Captures| {
                hits += 1;
                "[private redacted]"
            })
            .into_owned()
    } else {
        text.to_string()
    };
    // Match `crate::import::strip_private_tags` (S-3 fix): redact any unclosed
    // `<private>` tag (case-insensitive) from the opening tag to end of input.
    if let Some(pos) = step1.to_ascii_lowercase().find("<private>") {
        step1.truncate(pos);
        step1.push_str("[private redacted]");
        hits += 1;
    }

    let inline = redact::scrub_inline(&step1);
    let mut current = match inline {
        std::borrow::Cow::Owned(s) => {
            hits += 1;
            s
        }
        std::borrow::Cow::Borrowed(_) => step1,
    };

    if XAI_KEY_RE.is_match(&current) {
        current = XAI_KEY_RE
            .replace_all(&current, |_: &Captures| {
                hits += 1;
                "[secret redacted: xai_key]"
            })
            .into_owned();
    }
    if HF_TOKEN_RE.is_match(&current) {
        current = HF_TOKEN_RE
            .replace_all(&current, |_: &Captures| {
                hits += 1;
                "[secret redacted: hf_token]"
            })
            .into_owned();
    }
    if AUTH_HEADER_RE.is_match(&current) {
        current = AUTH_HEADER_RE
            .replace_all(&current, |caps: &Captures| {
                if caps[2].starts_with("[secret") {
                    caps[0].to_string()
                } else {
                    hits += 1;
                    format!("{}[secret redacted: authorization]", &caps[1])
                }
            })
            .into_owned();
    }
    if BEARER_TOKEN_RE.is_match(&current) {
        current = BEARER_TOKEN_RE
            .replace_all(&current, |caps: &Captures| {
                if looks_like_high_entropy_token(&caps[2]) {
                    hits += 1;
                    format!("{}[secret redacted: bearer_token]", &caps[1])
                } else {
                    caps[0].to_string()
                }
            })
            .into_owned();
    }
    (current, hits)
}

/// Scrub bridge text fail-closed and verify no secret remains after scrubbing.
pub fn scrub_bridge_text(text: &str) -> Result<(String, usize), SanitizeError> {
    if redact::scrub_disabled() {
        return Err(SanitizeError::ScrubDisabled);
    }
    let (cleaned, hits) = scrub_once(text);
    // Defense-in-depth verification: a second pass must find zero unredacted secrets.
    let (_, leftover) = scrub_once(&cleaned);
    if leftover > 0 {
        return Err(SanitizeError::UnredactableSecret);
    }
    Ok((cleaned, hits))
}

pub(super) fn scrub_diagnostic(err: anyhow::Error) -> anyhow::Error {
    let detail = scrub_bridge_text(&format!("{err:#}"))
        .map_or_else(|_| "bridge diagnostic withheld".into(), |(text, _)| text);
    anyhow::anyhow!(detail)
}

/// Remove inline backtick spans so prose quoting a sentinel (e.g. `` `[[CSR:BRIDGE]]` ``)
/// is not misclassified as an unquoted CSR emission.
fn strip_backtick_spans(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_code = false;
    for ch in raw.chars() {
        if ch == '`' {
            in_code = !in_code;
            out.push(' ');
        } else if !in_code {
            out.push(ch);
        }
    }
    out
}

/// Sanitize a bridge item summary. Rejects CSR emissions and unquoted machine
/// sentinels, redacts secrets in place, collapses to one line, and truncates
/// to 240 UTF-8 bytes.
pub fn sanitize_summary(raw: &str) -> Result<(String, usize), SanitizeError> {
    sanitize_summary_bounded(raw, MAX_SUMMARY_BYTES)
}

pub(super) fn sanitize_summary_bounded(
    raw: &str,
    max_bytes: usize,
) -> Result<(String, usize), SanitizeError> {
    if redact::scrub_disabled() {
        return Err(SanitizeError::ScrubDisabled);
    }
    if has_csr_text(raw) {
        return Err(SanitizeError::ContaminatedSummary);
    }
    let unquoted = strip_backtick_spans(raw);
    if contains_machine_sentinel(&unquoted) || is_csr_emission(&unquoted) {
        return Err(SanitizeError::ContaminatedSummary);
    }
    let (scrubbed, hits) = scrub_bridge_text(raw)?;
    let collapsed: String = scrubbed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let bounded = truncate_utf8(collapsed.trim(), max_bytes)
        .trim()
        .to_string();
    if bounded.is_empty() {
        return Err(SanitizeError::EmptySummary);
    }
    Ok((bounded, hits))
}

/// Sanitize structured JSON `data` (must be an object). Credential-named keys
/// are redacted; every string leaf is secret-scrubbed and checked for CSR
/// machine sentinels.
pub fn sanitize_data(raw: &Value) -> Result<(Value, usize), SanitizeError> {
    if redact::scrub_disabled() {
        return Err(SanitizeError::ScrubDisabled);
    }
    if !raw.is_object() {
        return Err(SanitizeError::InvalidData("expected JSON object".into()));
    }
    let mut cloned = raw.clone();
    let mut hits = 0usize;
    sanitize_value(&mut cloned, None, &mut hits)?;
    Ok((cloned, hits))
}

fn sanitize_value(
    value: &mut Value,
    key_hint: Option<&str>,
    hits: &mut usize,
) -> Result<(), SanitizeError> {
    match value {
        Value::String(text) => {
            if contains_machine_sentinel(text) {
                return Err(SanitizeError::InvalidData(
                    "string field carries a CSR machine sentinel".into(),
                ));
            }
            if matches!(key_hint, Some("path" | "file" | "files"))
                && text.chars().any(char::is_control)
            {
                return Err(SanitizeError::InvalidData(
                    "path contains control characters".into(),
                ));
            }
            let (cleaned, count) = scrub_bridge_text(text)?;
            *hits += count;
            *text = cleaned;
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                sanitize_value(item, key_hint, hits)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if is_credential_key(k) && !v.is_null() {
                    *v = Value::String("[secret redacted: credential_field]".into());
                    *hits += 1;
                } else {
                    sanitize_value(v, Some(k.as_str()), hits)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Sanitize an optional bridge item body (diff, file excerpt, transcript, or
/// tool output). Strips CSR hook wrappers, registered CSR emissions, and lines
/// carrying machine sentinels; redacts secrets fail-closed.
///
/// When `enforce_cap` is true (explicit MCP publish), bodies over 64 KiB are
/// rejected; when false (automatic hook diff), bodies are cleanly truncated on
/// a UTF-8 char boundary.
pub fn sanitize_body(raw: &str, enforce_cap: bool) -> Result<(String, usize), SanitizeError> {
    if redact::scrub_disabled() {
        return Err(SanitizeError::ScrubDisabled);
    }
    if enforce_cap && raw.len() > MAX_BODY_BYTES {
        return Err(SanitizeError::BodyTooLarge {
            bytes: raw.len(),
            cap: MAX_BODY_BYTES,
        });
    }
    // Redact `<private>...</private>` blocks and secrets BEFORE removing hook
    // wrappers or dropping sentinel lines, so a sentinel inside a multi-line
    // `<private>` block can never cleave the opening tag and leak later lines.
    let (pre_scrubbed, pre_hits) = scrub_bridge_text(raw)?;
    let mut wrapper_count = 0usize;
    let unwrapped = remove_hook_wrappers(&pre_scrubbed, &mut wrapper_count);
    let stripped = strip_hits(&unwrapped);
    let without_sentinels: String = stripped
        .lines()
        .filter(|line| !contains_machine_sentinel(line))
        .collect::<Vec<_>>()
        .join("\n");
    let (scrubbed, post_hits) = scrub_bridge_text(&without_sentinels)?;
    let hits = pre_hits + post_hits;
    let bounded = if scrubbed.len() > MAX_BODY_BYTES {
        truncate_utf8(&scrubbed, MAX_BODY_BYTES).to_string()
    } else {
        scrubbed
    };
    Ok((bounded, hits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::DisabledForTest;

    /// Build secret canaries at runtime so static secret scanners never flag test source.
    fn secret_canaries() -> Vec<(&'static str, String)> {
        vec![
            ("anthropic_key", format!("sk-ant-{}", "A1b2C3d4E5".repeat(3))),
            ("openai_key", format!("sk-proj-{}", "Z9y8X7w6".repeat(5))),
            ("openrouter_key", format!("sk-or-v1-{}", "a1b2c3d4".repeat(6))),
            ("github_token", format!("ghp_{}", "A1b2C3d4".repeat(5))),
            ("aws_access_key", format!("AKIA{}", "9K8J7H6G5F4D3S2A")),
            ("slack_token", format!("xoxb-{}", "123456-abcdef-7890")),
            ("google_api_key", format!("AIza{}", "SyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q")),
            ("stripe_key", format!("sk_live_{}", "A1b2C3d4E5f6G7h8I9j0K1")),
            ("npm_token", format!("npm_{}", "A1b2C3d4".repeat(4) + "abcd")),
            (
                "private_key_block",
                format!(
                    "-----BEGIN {} PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEF\n-----END {} PRIVATE KEY-----",
                    "RSA", "RSA"
                ),
            ),
            (
                "jwt",
                format!(
                    "eyJ{}.eyJ{}.{}",
                    "hbGciOiJIUzI1NiJ9", "zdWIiOiIxMjM0NTY3ODkwIn0", "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c"
                ),
            ),
            ("env_secret", format!("API_TOKEN={}", "superSecretValue9876")),
            ("posthog_key", format!("phc_{}", "A1b2C3d4".repeat(4) + "ef")),
            (
                "authorization",
                format!("Authorization: Bearer {}", "tok_live_998877665544332211"),
            ),
            ("xai_key", format!("xai-{}", "AbCdEf1234567890abcd")),
            ("hf_token", format!("hf_{}", "AbCdEf1234567890abcdef1234")),
        ]
    }

    #[test]
    fn all_secret_canaries_are_redacted_in_summary_data_and_body() {
        // Messages name the case by position only: a canary or its output must not reach a log.
        let mut case = 0usize;
        for (name, canary) in secret_canaries() {
            case += 1;
            let needle = if name == "env_secret" {
                "superSecretValue9876"
            } else if name == "private_key_block" {
                "MIIEvQIBADANBgkqhkiG9w0BAQEF"
            } else if name == "authorization" {
                "tok_live_998877665544332211"
            } else {
                canary.as_str()
            };

            let (sum, hits) = sanitize_summary(&format!("note {canary} done")).unwrap();
            assert!(
                !sum.contains(needle),
                "canary case {case}: the summary leaked"
            );
            assert!(hits >= 1, "canary case {case}: the summary did not count");

            let (body, bhits) = sanitize_body(&format!("line1\n{canary}\nline3"), true).unwrap();
            assert!(
                !body.contains(needle),
                "canary case {case}: the body leaked"
            );
            assert!(bhits >= 1, "canary case {case}: the body did not count");

            let single_line_canary = canary.replace('\n', "_");
            let (data, dhits) = sanitize_data(&serde_json::json!({
                "path": format!("src/{single_line_canary}.rs"),
                "nested": [canary]
            }))
            .unwrap();
            let serialized = data.to_string();
            assert!(
                !serialized.contains(needle),
                "canary case {case}: the data leaked"
            );
            assert!(dhits >= 1, "canary case {case}: the data did not count");
        }
    }

    #[test]
    fn credential_named_json_keys_and_private_tags_are_redacted() {
        let (data, hits) = sanitize_data(&serde_json::json!({
            "password": "my-plain-password",
            "api_key": "short",
            "tokens_used": 42,
            "author": "neon",
            "note": "keep <private>hidden text</private> end"
        }))
        .unwrap();
        assert_eq!(data["password"], "[secret redacted: credential_field]");
        assert_eq!(data["api_key"], "[secret redacted: credential_field]");
        assert_eq!(data["tokens_used"], 42);
        assert_eq!(data["author"], "neon");
        assert!(!data["note"].as_str().unwrap().contains("hidden text"));
        assert!(hits >= 3);
    }

    #[test]
    fn scrub_disabled_fails_closed_for_all_inputs() {
        let _off = DisabledForTest::set(true);
        assert_eq!(
            sanitize_summary("ordinary clean summary"),
            Err(SanitizeError::ScrubDisabled)
        );
        assert_eq!(
            sanitize_data(&serde_json::json!({"ok": true})),
            Err(SanitizeError::ScrubDisabled)
        );
        assert_eq!(
            sanitize_body("ordinary diff", true),
            Err(SanitizeError::ScrubDisabled)
        );
    }

    #[test]
    fn csr_emissions_are_rejected_in_summary_and_stripped_in_body() {
        let bridge_block = format!(
            "{}\n- codex:01a21ac7 decision b1_0123456789abcdef: Use WAL\n{}",
            crate::import::contamination::BRIDGE_HEADER,
            crate::extraction::provenance::BRIDGE_SENTINEL
        );
        assert_eq!(
            sanitize_summary(&bridge_block),
            Err(SanitizeError::ContaminatedSummary)
        );
        assert_eq!(
            sanitize_summary("echo [[CSR:BRIDGE]] back"),
            Err(SanitizeError::ContaminatedSummary)
        );

        let wrapped = format!(
            "real code line 1\n<system-reminder>{bridge_block}</system-reminder>\n{bridge_block}\nreal code line 2"
        );
        let (clean_body, _) = sanitize_body(&wrapped, true).unwrap();
        assert!(clean_body.contains("real code line 1"));
        assert!(clean_body.contains("real code line 2"));
        assert!(!clean_body.contains("[[CSR:BRIDGE]]"));
    }

    #[test]
    fn private_block_spanning_sentinel_line_is_redacted_before_line_drop() {
        let input = "<private>[[CSR:BRIDGE]]\npayroll-pin-4821</private>";
        let (clean, hits) = sanitize_body(input, false).unwrap();
        assert!(
            !clean.contains("payroll-pin-4821"),
            "sentinel line drop cleaved opening <private> tag and leaked secret: {clean}"
        );
        assert!(
            !clean.contains("[[CSR:BRIDGE]]"),
            "sentinel leaked into body: {clean}"
        );
        assert!(hits >= 1, "expected private redaction hit, got {hits}");
    }

    #[test]
    fn unclosed_private_tag_redacts_to_end_matching_importer_and_keeps_closed_pairs() {
        let unclosed = "Check the invoice. <private>Client Northstar";
        let (body, body_hits) = sanitize_body(unclosed, false).unwrap();
        assert!(
            !body.contains("Northstar"),
            "sanitize_body leaked unclosed <private> content: {body}"
        );
        assert!(
            body.contains("Check the invoice."),
            "sanitize_body dropped prefix before unclosed <private>: {body}"
        );
        assert_eq!(body, "Check the invoice. [private redacted]");
        assert!(body_hits >= 1);

        let (scrubbed, scrub_hits) = scrub_bridge_text(unclosed).unwrap();
        assert!(
            !scrubbed.contains("Northstar"),
            "scrub_bridge_text leaked unclosed <private> content: {scrubbed}"
        );
        assert_eq!(scrubbed, "Check the invoice. [private redacted]");
        assert!(scrub_hits >= 1);

        let mixed = "a <private>x</private> b <private>y";
        let (mixed_body, mixed_hits) = sanitize_body(mixed, false).unwrap();
        assert_eq!(mixed_body, "a [private redacted] b [private redacted]");
        assert_eq!(mixed_hits, 2);

        let (upper_body, _) = sanitize_body("ok <PRIVATE>Secret Tail", false).unwrap();
        assert_eq!(upper_body, "ok [private redacted]");
    }

    #[test]
    fn ordinary_code_diffs_with_token_identifiers_are_not_mangled() {
        let diff = concat!(
            "--- a/src/auth.rs\n",
            "+++ b/src/auth.rs\n",
            "@@ -1,4 +1,5 @@\n",
            "-let token = next();\n",
            "+let token = \"session-label\";\n",
            "+let password = \"placeholder\";\n",
            "+let bearer = \"wordonly\";\n",
        );
        let (out, hits) = sanitize_body(diff, true).unwrap();
        assert_eq!(
            hits, 0,
            "ordinary code diff should have 0 false rewrites: {out}"
        );
        assert_eq!(out, diff.trim_end_matches('\n'));
    }

    #[test]
    fn body_size_cap_is_enforced_or_truncated_per_caller() {
        let big = "a".repeat(MAX_BODY_BYTES + 128);
        assert_eq!(
            sanitize_body(&big, true),
            Err(SanitizeError::BodyTooLarge {
                bytes: MAX_BODY_BYTES + 128,
                cap: MAX_BODY_BYTES,
            })
        );
        let (truncated, _) = sanitize_body(&big, false).unwrap();
        assert_eq!(truncated.len(), MAX_BODY_BYTES);
    }

    #[test]
    #[ignore = "measures false rewrites across 100 real git commits (Fable Risk #2)"]
    fn measure_rewrites_on_100_real_repo_diffs() {
        let repo = std::env::var("CSR_DIFF_REPO")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .to_path_buf()
            });
        let mut cmd = std::process::Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(&k);
            }
        }
        let log = cmd
            .arg("-C")
            .arg(&repo)
            .args(["log", "-n", "100", "--format=%H"])
            .output()
            .expect("git log");
        assert!(log.status.success(), "git log failed in {}", repo.display());
        let shas: Vec<String> = String::from_utf8_lossy(&log.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let mut bridge_rewrites = 0usize;
        let mut bridge_hits = 0usize;
        let mut private_rewrites = 0usize;
        let mut scanned = 0usize;
        for sha in &shas {
            let mut show = std::process::Command::new("git");
            for (k, _) in std::env::vars_os() {
                if k.to_string_lossy().starts_with("GIT_") {
                    show.env_remove(&k);
                }
            }
            let out = show
                .arg("-C")
                .arg(&repo)
                .args(["show", "--format=", "--unified=3", sha])
                .output()
                .expect("git show");
            if !out.status.success() {
                continue;
            }
            let diff = String::from_utf8_lossy(&out.stdout);
            let sample = truncate_utf8(&diff, MAX_BODY_BYTES);
            scanned += 1;
            let (cleaned, hits) = scrub_bridge_text(sample).expect("scrub succeeds");
            if cleaned != sample {
                bridge_rewrites += 1;
                bridge_hits += hits;
            }
            if redact::redact_private(sample) != sample {
                private_rewrites += 1;
            }
        }
        println!(
            "100-diff receipt: scanned={scanned} bridge_rewritten_diffs={bridge_rewrites} bridge_hits={bridge_hits} redact_private_rewritten_diffs={private_rewrites}"
        );
        assert!(scanned >= 50, "expected real repo commits, got {scanned}");
        assert!(
            bridge_rewrites <= private_rewrites,
            "bridge scrubber rewrote more diffs ({bridge_rewrites}) than redact_private ({private_rewrites})"
        );
    }
}
