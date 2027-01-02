//! Shared secret scrubber. One function decides what a credential looks like,
//! so import (chunks) and the transcript mirror redact the same bytes.
//!
//! Patterns port `.plans/release-10.1/scripts/secret_scan.py`, run on decoded
//! text instead of raw JSON bytes. A hit becomes `[secret redacted: <kind>]`;
//! the marker matches no pattern, so a second pass changes nothing. Counts
//! only, never values. `CSR_NO_SECRET_SCRUB=1` turns the scrub off for
//! false-positive debugging.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

/// Every kind the scrubber reports, in status order.
pub const KINDS: [&str; 19] = [
    "anthropic_key",
    "openai_key",
    "openrouter_key",
    "github_token",
    "aws_access_key",
    "slack_token",
    "google_api_key",
    "stripe_key",
    "npm_token",
    "private_key_block",
    "jwt",
    "env_secret",
    "posthog_key",
    "huggingface_token",
    "xai_key",
    "gitlab_token",
    "bearer_token",
    "url_password",
    "named_secret",
];

const ANTHROPIC: usize = 0;
const OPENAI: usize = 1;
const OPENROUTER: usize = 2;
const GITHUB: usize = 3;
const AWS: usize = 4;
const SLACK: usize = 5;
const GOOGLE: usize = 6;
const STRIPE: usize = 7;
const NPM: usize = 8;
const PRIVATE_KEY: usize = 9;
const JWT: usize = 10;
const ENV_SECRET: usize = 11;
const POSTHOG: usize = 12;
const HUGGINGFACE: usize = 13;
const XAI: usize = 14;
const GITLAB: usize = 15;
const BEARER: usize = 16;
const URL_PASSWORD: usize = 17;
const NAMED_SECRET: usize = 18;

/// Per-kind hit counts, indexed like [`KINDS`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SecretCounts([usize; KINDS.len()]);

impl SecretCounts {
    pub fn total(&self) -> usize {
        self.0.iter().sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|count| *count == 0)
    }

    pub fn get(&self, kind: &str) -> usize {
        KINDS
            .iter()
            .position(|name| *name == kind)
            .map_or(0, |index| self.0[index])
    }

    /// `(kind, count)` for every kind with a non-zero count.
    pub fn nonzero(&self) -> impl Iterator<Item = (&'static str, usize)> + '_ {
        KINDS
            .iter()
            .zip(self.0.iter())
            .filter(|(_, count)| **count > 0)
            .map(|(kind, count)| (*kind, *count))
    }

    pub fn add(&mut self, other: &SecretCounts) {
        for (mine, theirs) in self.0.iter_mut().zip(other.0.iter()) {
            *mine += theirs;
        }
    }

    /// Per-kind maximum: the cumulative total a file's repeated full reparses
    /// have reached.
    pub fn max_with(&self, other: &SecretCounts) -> SecretCounts {
        let mut out = *self;
        for (mine, theirs) in out.0.iter_mut().zip(other.0.iter()) {
            *mine = (*mine).max(*theirs);
        }
        out
    }

    /// `{"kind": count}` for the non-zero kinds; `None` when nothing was hit.
    pub fn to_json(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let map: serde_json::Map<String, serde_json::Value> = self
            .nonzero()
            .map(|(kind, count)| (kind.to_string(), serde_json::Value::from(count as u64)))
            .collect();
        Some(serde_json::Value::Object(map).to_string())
    }

    /// Inverse of [`to_json`](Self::to_json); unknown kinds and bad JSON read as zero.
    pub fn from_json(raw: Option<&str>) -> SecretCounts {
        let mut counts = SecretCounts::default();
        let Some(serde_json::Value::Object(map)) =
            raw.and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        else {
            return counts;
        };
        for (index, kind) in KINDS.iter().enumerate() {
            counts.0[index] = map
                .get(*kind)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize;
        }
        counts
    }
}

/// The shortest text every pattern needs. One automaton pass over the text
/// keeps the common no-secret case cheap: import runs this over every chunk.
/// The mirror asks it about raw JSON lines, so a quote may carry its backslash.
static PREFILTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"sk-|_live_|gh[pousr]_|github_pat_|AKIA|ASIA|xox[abprs]-|AIza|npm_|-----BEGIN|eyJ|SECRET|TOKEN|API_KEY|APIKEY|PASSWORD|PASSWD|phx_|phc_|hf_|xai-|glpat-|(?i:bearer[ \t]+[a-z0-9])|://[A-Za-z0-9._%+~\-]+:[^\s/@"'<>]+@|(?i:(?:password|passwd|secret|token|api[_-]?key|access[_-]?key)(?:\\?["'])?[ \t]*[:=])"#,
    )
    .expect("secret prefilter compiles")
});

/// One single-token kind. `(?m)` is unused: these never anchor on a line.
struct TokenRule {
    kind: usize,
    regex: Regex,
}

static TOKEN_RULES: LazyLock<Vec<TokenRule>> = LazyLock::new(|| {
    // Order matters: the narrow `sk-` shapes run before the generic OpenAI one,
    // which would otherwise also match them.
    let rules: [(usize, &str); 13] = [
        (ANTHROPIC, r"\bsk-ant-[A-Za-z0-9_\-]{20,}"),
        (OPENROUTER, r"\bsk-or-v1-[a-f0-9]{40,}"),
        (OPENAI, r"\bsk-(?:proj-)?[A-Za-z0-9_\-]{32,}"),
        (
            GITHUB,
            r"(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,}",
        ),
        (AWS, r"\b(?:AKIA|ASIA)[A-Z0-9]{16}"),
        (SLACK, r"xox[abprs]-[A-Za-z0-9\-]{10,}"),
        (GOOGLE, r"AIza[0-9A-Za-z_\-]{35}"),
        (STRIPE, r"(?:sk|rk)_live_[A-Za-z0-9]{20,}"),
        (NPM, r"npm_[A-Za-z0-9]{36}"),
        (POSTHOG, r"\bph[xc]_[A-Za-z0-9]{30,}"),
        (HUGGINGFACE, r"\bhf_[A-Za-z0-9]{30,}"),
        (XAI, r"\bxai-[A-Za-z0-9]{32,}"),
        (GITLAB, r"\bglpat-[A-Za-z0-9_\-]{20,}"),
    ];
    rules
        .into_iter()
        .map(|(kind, pattern)| TokenRule {
            kind,
            regex: Regex::new(pattern).expect("secret pattern compiles"),
        })
        .collect()
});

static JWT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"eyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}")
        .expect("jwt pattern compiles")
});

pub(crate) static PRIVATE_KEY_BEGIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----")
        .expect("private key begin compiles")
});

pub(crate) static PRIVATE_KEY_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----END (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----")
        .expect("private key end compiles")
});

/// `NAME_WITH_SECRET=value` at the start of a line, optionally `export `-ed.
/// A quoted value runs to its closing quote (`PASSWORD="two words"` is one
/// value); an unquoted one to the next space. The name and `=` survive, the
/// value goes. A quote that never closes falls back to the first word.
static ENV_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?m)^(?P<pre>[ \t]*(?:export[ \t]+)?(?:[A-Z][A-Z0-9_]*)?(?:SECRET|TOKEN|API_KEY|APIKEY|PASSWORD|PASSWD)[A-Z0-9_]*=)(?:"(?P<dq>[^"\r\n]*)"|'(?P<sq>[^'\r\n]*)'|(?P<q>["']?)(?P<val>[^\s"'\\]{8,}))"#,
    )
    .expect("env secret pattern compiles")
});

/// `ENV_SECRET_RE` without the line anchor: the same `NAME_WITH_SECRET=value` shape after any
/// non-word character, so `you: API_TOKEN=...`, `- export DB_PASSWORD="two words"` and a name in
/// the middle of a sentence match. Only [`scrub_inline`] uses it; import and the mirror keep the
/// anchored one.
static ENV_SECRET_INLINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?P<pre>(?:^|[^A-Za-z0-9_])[ \t]*(?:export[ \t]+)?(?:[A-Z][A-Z0-9_]*)?(?:SECRET|TOKEN|API_KEY|APIKEY|PASSWORD|PASSWD)[A-Z0-9_]*=)(?:"(?P<dq>[^"\r\n]*)"|'(?P<sq>[^'\r\n]*)'|(?P<q>["']?)(?P<val>[^\s"'\\]{8,}))"#,
    )
    .expect("inline env secret pattern compiles")
});

/// Credentials known by what stands before them, not by their own shape. Only the `v` group goes.
/// A value here must hold a digit and a letter, so prose, type names and variables stay.
static CONTEXT_RULES: LazyLock<Vec<TokenRule>> = LazyLock::new(|| {
    [
        (
            BEARER,
            r"(?i)\bbearer[ \t]+(?P<v>[a-z0-9._~+/=\-]{20,})",
        ),
        (
            URL_PASSWORD,
            r#"\b[a-z][a-z0-9+.\-]{1,15}://[A-Za-z0-9._%+~\-]{1,64}:(?P<v>[^\s/@"'<>]{4,128})@"#,
        ),
        // `"api_key": "..."`, `db_password = '...'`, and the same inside a JSON string.
        (
            NAMED_SECRET,
            r#"(?i)(?:password|passwd|secret|token|api[_-]?key|access[_-]?key)(?:\\?["'])?[ \t]*[:=][ \t]*\\?["'](?P<v>[^\s"'\\]{12,})"#,
        ),
        // `?access_token=...` in a link.
        (
            NAMED_SECRET,
            r#"(?i)[?&][a-z0-9_.\-]{0,40}(?:password|secret|token|api[_-]?key|access[_-]?key)=(?P<v>[^\s"'\\&<>]{16,})"#,
        ),
    ]
    .into_iter()
    .map(|(kind, pattern)| TokenRule {
        kind,
        regex: Regex::new(pattern).expect("secret context pattern compiles"),
    })
    .collect()
});

/// A field whose name says that its value is a credential.
static SECRET_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:password|passwd|secret|token|api[_-]?key|access[_-]?key)$")
        .expect("secret name pattern compiles")
});

/// Bump this when the matching or replacement code changes without a pattern edit.
const RULES_VERSION: u32 = 2;

fn fingerprint_rules<'a>(
    version: u32,
    rules: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(&version.to_le_bytes());
    for (kind, pattern) in rules {
        for text in [kind, pattern] {
            hash.update(&(text.len() as u64).to_le_bytes());
            hash.update(text.as_bytes());
        }
    }
    hash.finalize().to_hex().to_string()
}

/// Identity of the actual rules in this build, independent of comments and tests.
pub(crate) fn rules_fingerprint() -> String {
    static FINGERPRINT: LazyLock<String> = LazyLock::new(|| {
        let fixed = [
            ("prefilter", PREFILTER.as_str()),
            (KINDS[PRIVATE_KEY], PRIVATE_KEY_BEGIN.as_str()),
            (KINDS[PRIVATE_KEY], PRIVATE_KEY_END.as_str()),
            (KINDS[JWT], JWT_RE.as_str()),
            (KINDS[ENV_SECRET], ENV_SECRET_RE.as_str()),
            ("env_secret_inline", ENV_SECRET_INLINE_RE.as_str()),
        ];
        let tokens = TOKEN_RULES
            .iter()
            .map(|rule| (KINDS[rule.kind], rule.regex.as_str()));
        let context = CONTEXT_RULES
            .iter()
            .map(|rule| (KINDS[rule.kind], rule.regex.as_str()));
        fingerprint_rules(
            RULES_VERSION,
            fixed.into_iter().chain(tokens).chain(context),
        )
    });
    FINGERPRINT.as_str().to_owned()
}

fn redact_in_context(text: &str, rule: &TokenRule, counts: &mut SecretCounts) -> Option<String> {
    let mut hits = 0usize;
    let out = rule.regex.replace_all(text, |caps: &Captures| {
        let whole = &caps[0];
        let Some(value) = value_in_context(rule, caps) else {
            return whole.to_string();
        };
        hits += 1;
        format!(
            "{}{}{}",
            &whole[..value.start],
            marker(rule.kind),
            &whole[value.end..]
        )
    });
    if hits == 0 {
        return None;
    }
    counts.0[rule.kind] += hits;
    Some(out.into_owned())
}

/// Where the credential stands in the match, unless what stands there is not one.
fn value_in_context(rule: &TokenRule, caps: &Captures) -> Option<Range<usize>> {
    let (whole, value) = (caps.get(0)?, caps.name("v")?);
    let at = value.start() - whole.start()..value.end() - whole.start();
    let (name, value) = (&whole.as_str()[..at.start], value.as_str());
    let mixed = value.bytes().any(|byte| byte.is_ascii_digit())
        && value.bytes().any(|byte| byte.is_ascii_alphabetic());
    let kept = is_placeholder_value(value)
        || value.contains(['(', '['])
        || (rule.kind != URL_PASSWORD && !mixed)
        || (rule.kind == NAMED_SECRET && !names_a_password(name) && reads_as_words(value));
    (!kept).then_some(at)
}

fn names_a_password(name: &str) -> bool {
    name.to_ascii_lowercase().contains("passw")
}

/// `color-blue-500` under `designToken`, `src/auth/store2.ts` under `token`: plain words with at
/// most one number beside them. No service issues a key like that. A person may choose such a
/// password, so this is not asked about one.
fn reads_as_words(value: &str) -> bool {
    let (mut words, mut numbers) = (0, 0);
    for part in value.split(['-', '_', '.', '/', ':']) {
        let letters = part.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = part.len() - letters.len();
        let rest = letters.get(1..).unwrap_or("").as_bytes();
        let one_case = letters.bytes().all(|b| b.is_ascii_uppercase())
            || (letters.bytes().all(|b| b.is_ascii_alphabetic())
                && rest.iter().all(u8::is_ascii_lowercase));
        if !one_case || digits > 4 {
            return false;
        }
        if digits > 0 {
            numbers += 1;
        } else if letters.len() >= 3 {
            words += 1;
        }
    }
    words >= 2 && numbers <= 1
}

/// The value of a field named as a credential (`"client_secret": "..."`). In a decoded object the
/// name and the value are two strings, so the rule for text never sees them side by side.
pub(crate) fn redact_named_value(
    name: &str,
    value: &str,
    counts: &mut SecretCounts,
) -> Option<String> {
    if scrub_disabled() || !SECRET_NAME.is_match(name) {
        return None;
    }
    let before = if names_a_password(name) {
        "password=\""
    } else {
        "secret=\""
    };
    let rule = CONTEXT_RULES
        .iter()
        .find(|rule| rule.kind == NAMED_SECRET)?;
    let out = redact_in_context(&format!("{before}{value}"), rule, counts)?;
    Some(out[before.len()..].to_owned())
}

fn marker(kind: usize) -> String {
    format!("[secret redacted: {}]", KINDS[kind])
}

#[cfg(test)]
thread_local! {
    static TEST_DISABLED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Keep the unit tests off the process environment: the override is per
/// thread, so a test that flips the kill switch cannot race its neighbours.
#[cfg(test)]
pub(crate) struct DisabledForTest(Option<bool>);

#[cfg(test)]
impl DisabledForTest {
    pub(crate) fn set(disabled: bool) -> Self {
        Self(TEST_DISABLED.with(|cell| cell.replace(Some(disabled))))
    }
}

#[cfg(test)]
impl Drop for DisabledForTest {
    fn drop(&mut self) {
        TEST_DISABLED.with(|cell| cell.set(self.0));
    }
}

/// `CSR_NO_SECRET_SCRUB=1` (or `true`) switches the scrub off.
pub fn scrub_disabled() -> bool {
    #[cfg(test)]
    if let Some(forced) = TEST_DISABLED.with(|cell| cell.get()) {
        return forced;
    }
    std::env::var("CSR_NO_SECRET_SCRUB")
        .map(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true"))
        .unwrap_or(false)
}

/// Cheap test: could `text` hold a credential? False when the scrub is off.
/// A hit is not a finding, only a reason to run the full scrub: the mirror
/// uses it to leave clean transcript lines byte-identical without parsing them.
pub fn may_hold_secret(text: &str) -> bool {
    !scrub_disabled() && PREFILTER.is_match(text)
}

/// Redact secrets in `text`. Borrowed, with no allocation, when nothing matches.
pub fn redact_secrets(text: &str) -> Cow<'_, str> {
    redact_secrets_counted(text, &mut SecretCounts::default())
}

/// [`redact_secrets`], adding each hit to `counts`.
pub fn redact_secrets_counted<'a>(text: &'a str, counts: &mut SecretCounts) -> Cow<'a, str> {
    if text.len() < 8 || scrub_disabled() || !PREFILTER.is_match(text) {
        return Cow::Borrowed(text);
    }
    let mut current = Cow::Borrowed(text);
    if let Some(out) = redact_private_keys(&current, counts) {
        current = Cow::Owned(out);
    }
    for rule in TOKEN_RULES.iter() {
        if let Some(out) = redact_tokens(&current, rule, counts) {
            current = Cow::Owned(out);
        }
    }
    if let Some(out) = redact_jwt(&current, counts) {
        current = Cow::Owned(out);
    }
    if let Some(out) = redact_env_secrets(&current, counts) {
        current = Cow::Owned(out);
    }
    for rule in CONTEXT_RULES.iter() {
        if let Some(out) = redact_in_context(&current, rule, counts) {
            current = Cow::Owned(out);
        }
    }
    current
}

/// Redact credentials from every string in a message's content: prose, tool
/// inputs and tool results alike. Runs on the whole string, ahead of the
/// per-field truncation and the chunk budget, so a key is never cut in half
/// and left half-visible. Object keys are redacted too.
pub(crate) fn redact_content_secrets(value: &mut serde_json::Value, counts: &mut SecretCounts) {
    match value {
        serde_json::Value::String(text) => {
            if let Cow::Owned(redacted) = redact_secrets_counted(text, counts) {
                *text = redacted;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_content_secrets(item, counts);
            }
        }
        serde_json::Value::Object(map) => {
            // Keys too: a token-to-account map keeps its credential in the key.
            // Keys the scrub leaves alone go in first, so a renamed key never
            // lands on one of them (it may sort before or after); two keys that
            // redact to the same marker stay apart (`#2`).
            let mut renamed = Vec::new();
            for (key, mut item) in std::mem::take(map) {
                redact_content_secrets(&mut item, counts);
                if let serde_json::Value::String(text) = &mut item {
                    if let Some(clean) = redact_named_value(&key, text, counts) {
                        *text = clean;
                    }
                }
                let redacted = match redact_secrets_counted(&key, counts) {
                    Cow::Owned(redacted) => Some(redacted),
                    Cow::Borrowed(_) => None,
                };
                match redacted {
                    Some(base) => renamed.push((base, item)),
                    None => {
                        map.insert(key, item);
                    }
                }
            }
            for (base, item) in renamed {
                let mut name = base.clone();
                let mut n = 1;
                while map.contains_key(&name) {
                    n += 1;
                    name = format!("{base} #{n}");
                }
                map.insert(name, item);
            }
        }
        _ => {}
    }
}

fn redact_tokens(text: &str, rule: &TokenRule, counts: &mut SecretCounts) -> Option<String> {
    let mut hits = 0usize;
    let out = rule.regex.replace_all(text, |caps: &Captures| {
        let token = &caps[0];
        if !is_token(rule, token) {
            return token.to_string();
        }
        hits += 1;
        marker(rule.kind)
    });
    if hits == 0 {
        return None;
    }
    counts.0[rule.kind] += hits;
    Some(out.into_owned())
}

fn is_token(rule: &TokenRule, token: &str) -> bool {
    !is_documentation_token(token) && !(rule.kind == OPENAI && looks_like_kebab_slug(token))
}

fn redact_jwt(text: &str, counts: &mut SecretCounts) -> Option<String> {
    let mut hits = 0usize;
    let out = JWT_RE.replace_all(text, |_: &Captures| {
        hits += 1;
        marker(JWT)
    });
    if hits == 0 {
        return None;
    }
    counts.0[JWT] += hits;
    Some(out.into_owned())
}

/// BEGIN line through the matching END line, or to the end of the text when
/// the END never arrives (a truncated tool result).
fn redact_private_keys(text: &str, counts: &mut SecretCounts) -> Option<String> {
    let mut out = String::new();
    let mut cursor = 0usize;
    let blocks = private_keys(text);
    if blocks.is_empty() {
        return None;
    }
    for (block, _) in &blocks {
        out.push_str(&text[cursor..block.start]);
        out.push_str(&marker(PRIVATE_KEY));
        cursor = block.end;
    }
    out.push_str(&text[cursor..]);
    counts.0[PRIVATE_KEY] += blocks.len();
    Some(out)
}

/// Each block, and whether its END line is there.
fn private_keys(text: &str) -> Vec<(Range<usize>, bool)> {
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    while let Some(begin) = PRIVATE_KEY_BEGIN.find_at(text, cursor) {
        let end = PRIVATE_KEY_END.find_at(text, begin.end());
        cursor = end.map_or(text.len(), |end| end.end());
        blocks.push((begin.start()..cursor, end.is_some()));
    }
    blocks
}

/// A credential in a text.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    /// All that the rule read: the name before the value too.
    pub(crate) read: Range<usize>,
    /// What the marker replaces.
    pub(crate) value: Range<usize>,
    /// False for a private key without its END line.
    pub(crate) ended: bool,
    kind: usize,
}

impl Found {
    pub(crate) fn marker(&self) -> String {
        marker(self.kind)
    }

    pub(crate) fn count(&self) -> SecretCounts {
        let mut counts = SecretCounts::default();
        counts.0[self.kind] = 1;
        counts
    }
}

/// Where the credentials that [`redact_secrets`] replaces lie. Each rule reads the text as it
/// came, so two may name the same bytes.
pub(crate) fn find_secrets(text: &str) -> Vec<Found> {
    if scrub_disabled() {
        return Vec::new();
    }
    let whole = |read: Range<usize>, kind| Found {
        value: read.clone(),
        read,
        ended: true,
        kind,
    };
    let mut found: Vec<Found> = private_keys(text)
        .into_iter()
        .map(|(block, ended)| Found {
            ended,
            ..whole(block, PRIVATE_KEY)
        })
        .collect();
    for rule in TOKEN_RULES.iter() {
        let tokens = rule.regex.find_iter(text);
        found.extend(
            tokens
                .filter(|token| is_token(rule, token.as_str()))
                .map(|token| whole(token.range(), rule.kind)),
        );
    }
    found.extend(JWT_RE.find_iter(text).map(|jwt| whole(jwt.range(), JWT)));
    let mut named = |regex: &Regex, kind, value: &dyn Fn(&Captures) -> Option<Range<usize>>| {
        for caps in regex.captures_iter(text) {
            if let (Some(read), Some(at)) = (caps.get(0), value(&caps)) {
                found.push(Found {
                    value: read.start() + at.start..read.start() + at.end,
                    ..whole(read.range(), kind)
                });
            }
        }
    };
    named(&ENV_SECRET_RE, ENV_SECRET, &env_value);
    for rule in CONTEXT_RULES.iter() {
        named(&rule.regex, rule.kind, &|caps| value_in_context(rule, caps));
    }
    found
}

fn redact_env_secrets(text: &str, counts: &mut SecretCounts) -> Option<String> {
    redact_env_with(&ENV_SECRET_RE, text, counts)
}

/// [`redact_secrets`] and then the inline `NAME=value` pass, for text a person will read or paste
/// (the Lost and found handoff), where a credential sits after a timestamp, a bullet or a few
/// words and not at the start of a line. Import and the mirror use [`redact_secrets`] alone.
pub fn scrub_inline(text: &str) -> Cow<'_, str> {
    let current = redact_secrets(text);
    if scrub_disabled() || !current.contains('=') {
        return current;
    }
    match redact_env_with(
        &ENV_SECRET_INLINE_RE,
        &current,
        &mut SecretCounts::default(),
    ) {
        Some(out) => Cow::Owned(out),
        None => current,
    }
}

fn redact_env_with(re: &Regex, text: &str, counts: &mut SecretCounts) -> Option<String> {
    let mut hits = 0usize;
    let out = re.replace_all(text, |caps: &Captures| {
        let whole = &caps[0];
        let Some(value) = env_value(caps) else {
            return whole.to_string();
        };
        hits += 1;
        format!(
            "{}{}{}",
            &whole[..value.start],
            marker(ENV_SECRET),
            &whole[value.end..]
        )
    });
    if hits == 0 {
        return None;
    }
    counts.0[ENV_SECRET] += hits;
    Some(out.into_owned())
}

/// Where the value stands in the match, unless it is too short or a filler.
fn env_value(caps: &Captures) -> Option<Range<usize>> {
    let whole = caps.get(0)?;
    let quoted = caps.name("dq").or_else(|| caps.name("sq"));
    let value = quoted.or_else(|| caps.name("val"))?;
    let kept = (quoted.is_some() && value.len() < 8) || is_placeholder_value(value.as_str());
    (!kept).then(|| value.start() - whole.start()..value.end() - whole.start())
}

/// Values that are not secrets: shell/template references, angle-bracket and
/// starred fillers, one repeated character, and the usual docs vocabulary.
fn is_placeholder_value(value: &str) -> bool {
    if value.contains(['$', '{', '<', '*']) || value.starts_with("[secret") {
        return true;
    }
    let mut chars = value.chars();
    if let Some(first) = chars.next() {
        if chars.all(|c| c == first) {
            return true;
        }
    }
    let lower = value.to_ascii_lowercase();
    ["your", "example", "changeme", "xxxx", "placeholder"]
        .iter()
        .any(|word| lower.contains(word))
}

/// Vendor documentation keys (`AKIAIOSFODNN7EXAMPLE`) are not credentials.
fn is_documentation_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    ["example", "placeholder", "changeme"]
        .iter()
        .any(|word| lower.contains(word))
}

/// `sk-` plus 32 characters also matches a kebab-case slug such as
/// `task-queue-implementation-with-retries-and-backoff`. Real keys carry
/// digits or capitals; a lowercase, hyphenated run does not.
fn looks_like_kebab_slug(token: &str) -> bool {
    let body = token.strip_prefix("sk-").unwrap_or(token);
    body.contains('-')
        && !body
            .bytes()
            .any(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_fingerprint_is_stable_and_changes_with_a_pattern() {
        assert_eq!(rules_fingerprint(), rules_fingerprint());
        let first = fingerprint_rules(1, [("kind", "first pattern")]);
        assert_ne!(first, fingerprint_rules(1, [("kind", "other pattern")]));
        assert_ne!(first, fingerprint_rules(2, [("kind", "first pattern")]));
        assert_ne!(
            first,
            fingerprint_rules(1, [("another kind", "first pattern")])
        );
    }

    // Fixtures are assembled at runtime so no literal credential-shaped string
    // sits in the source tree.
    fn rep(prefix: &str, ch: char, n: usize) -> String {
        format!("{prefix}{}", ch.to_string().repeat(n))
    }

    fn varied(n: usize) -> String {
        "aB3dE5gH7jK9mN1pQ3rS5tU7vW9xY1zC"
            .chars()
            .cycle()
            .take(n)
            .collect()
    }

    fn positives() -> Vec<(&'static str, String)> {
        let jwt = format!(
            "{}.{}.{}",
            rep("eyJ", 'h', 20),
            rep("eyJ", 'p', 20),
            "s".repeat(20)
        );
        vec![
            ("anthropic_key", format!("sk-ant-{}", varied(40))),
            ("openai_key", format!("sk-{}", varied(48))),
            ("openai_key", format!("sk-proj-{}", varied(48))),
            ("openrouter_key", format!("sk-or-v1-{}", "a1".repeat(24))),
            ("github_token", rep("ghp_", 'A', 36)),
            ("github_token", format!("github_pat_{}", varied(60))),
            ("aws_access_key", rep("AKIA", 'Q', 16)),
            ("aws_access_key", rep("ASIA", '7', 16)),
            ("slack_token", format!("xoxb-{}", "1234567890")),
            ("google_api_key", rep("AIza", 'k', 35)),
            ("stripe_key", rep("sk_live_", 'Z', 24)),
            ("stripe_key", rep("rk_live_", 'Z', 24)),
            ("npm_token", rep("npm_", 'n', 36)),
            ("posthog_key", rep("phx_", 'P', 43)),
            ("posthog_key", format!("phc_{}", varied(43))),
            ("huggingface_token", format!("hf_{}", varied(34))),
            ("xai_key", format!("xai-{}", varied(80))),
            ("gitlab_token", format!("glpat-{}", varied(20))),
            ("jwt", jwt),
        ]
    }

    #[test]
    fn a_value_named_as_a_secret_goes_and_the_text_around_it_stays() {
        let value = varied(24);
        for (kind, before, after) in [
            ("bearer_token", "curl -H 'Authorization: Bearer ", "' x"),
            ("url_password", "postgres://app:", "@db.internal:5432/app"),
            ("named_secret", "{\"client_secret\": \"", "\", \"a\": 1}"),
            ("named_secret", "{\\\"apiKey\\\":\\\"", "\\\"}"),
            ("named_secret", "db_password = '", "'"),
            ("named_secret", "GET /v1?page=2&access_token=", "&limit=5"),
        ] {
            let text = format!("{before}{value}{after}");
            let mut counts = SecretCounts::default();
            let out = redact_secrets_counted(&text, &mut counts);
            let want = format!("{before}[secret redacted: {kind}]{after}");
            assert_eq!(out, want, "{kind}");
            assert_eq!((counts.get(kind), counts.total()), (1, 1), "{kind}");
            assert_eq!(redact_secrets(&want), want, "a second pass changes nothing");
            assert!(may_hold_secret(&text), "the mirror would skip {kind}");
        }
    }

    #[test]
    fn ordinary_code_and_prose_about_secrets_is_left_alone() {
        for text in [
            "The bearer of this letter is internationally-recognised",
            "Authorization: Bearer ${ACCESS_TOKEN_FROM_ENV1}",
            "password: string; token = \"refreshTokenExpired\"",
            "const token = 'getToken(user1).value';",
            "api_key = os.environ[\"SERVICE_API_KEY_V2\"]",
            "\"password\": \"your-password-1234\"",
            "\"max_tokens\": 128000, \"token_count\": \"1234567890123\"",
            "http://localhost:3000/@user and git@github.com:me/repo2.git",
            "https://user:<password>@host1 or https://app:****@host1",
            "?token=$TOKEN_FROM_ENV_12345 &page_token=1234567890123456",
            "const designToken = \"color-blue-500\";",
            "token: 'src/auth/store2.ts', secret = \"Orders.Refund.Retry2\"",
        ] {
            assert_eq!(redact_secrets(text), text);
        }
    }

    #[test]
    fn words_with_a_number_are_kept_as_a_token_and_not_as_a_password() {
        let password = "db_password = \"correct-horse-battery-9\"";
        assert!(!redact_secrets(password).contains("horse"));
        for value in [
            varied(24),
            "ab12-cd34-ef56-ab78".into(),
            "aBcDeF-gHiJkL-9".into(),
        ] {
            let text = format!("designToken = \"{value}\"");
            assert!(!redact_secrets(&text).contains(&value), "{value}");
        }
    }

    #[test]
    fn a_field_named_as_a_secret_loses_its_value_in_a_decoded_object() {
        let value = varied(24);
        let mut input = serde_json::json!({
            "client_secret": value, "env": [{"OPENAI_API_KEY": value}],
            "designToken": "color-blue-500", "note": value, "token_count": value,
        });
        let mut counts = SecretCounts::default();
        redact_content_secrets(&mut input, &mut counts);
        let gone = "[secret redacted: named_secret]";
        assert_eq!(input["client_secret"], gone);
        assert_eq!(input["env"][0]["OPENAI_API_KEY"], gone);
        assert_eq!(input["designToken"], "color-blue-500");
        assert_eq!(input["note"], value, "its name says nothing");
        assert_eq!(input["token_count"], value);
        assert_eq!((counts.get("named_secret"), counts.total()), (2, 2));
        let _off = DisabledForTest::set(true);
        assert_eq!(redact_named_value("token", &value, &mut counts), None);
    }

    /// Picture data is the widest false-positive source there was: it must not start to match.
    #[test]
    fn picture_data_never_matches_the_new_shapes() {
        let mut state = 7u64;
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let picture: String = (0..400_000)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                alphabet[(state >> 58) as usize] as char
            })
            .collect();
        let mut counts = SecretCounts::default();
        redact_secrets_counted(&picture, &mut counts);
        for kind in &KINDS[HUGGINGFACE..] {
            assert_eq!(counts.get(kind), 0, "{kind}");
        }
    }

    #[test]
    fn every_token_kind_is_redacted_and_counted() {
        for (kind, secret) in positives() {
            let text = format!("before {secret} after");
            let mut counts = SecretCounts::default();
            let out = redact_secrets_counted(&text, &mut counts);
            assert_eq!(
                out,
                format!("before [secret redacted: {kind}] after"),
                "{kind}"
            );
            assert_eq!(counts.get(kind), 1, "{kind}");
            assert_eq!(counts.total(), 1, "{kind}");
        }
    }

    #[test]
    fn env_secret_keeps_the_name_and_redacts_the_value() {
        let value = varied(24);
        let text = format!("MY_SERVICE_API_KEY={value}\nexport DB_PASSWORD={value}\nPLAIN=ok");
        let mut counts = SecretCounts::default();
        let out = redact_secrets_counted(&text, &mut counts);
        assert_eq!(
            out,
            "MY_SERVICE_API_KEY=[secret redacted: env_secret]\n\
             export DB_PASSWORD=[secret redacted: env_secret]\nPLAIN=ok"
        );
        assert_eq!(counts.get("env_secret"), 2);
    }

    #[test]
    fn env_secret_handles_quoted_values_and_indentation() {
        let value = varied(20);
        let text = format!("  AUTH_TOKEN=\"{value}\"");
        assert_eq!(
            redact_secrets(&text),
            "  AUTH_TOKEN=\"[secret redacted: env_secret]\""
        );
    }

    #[test]
    fn quoted_env_values_are_redacted_through_the_closing_quote() {
        // A passphrase with spaces: the whole value goes, not one word of it.
        assert_eq!(
            redact_secrets("PASSWORD=\"correct horse battery staple\""),
            "PASSWORD=\"[secret redacted: env_secret]\""
        );
        assert_eq!(
            redact_secrets("export DB_PASSWORD='elephants horse battery'\nnext line"),
            "export DB_PASSWORD='[secret redacted: env_secret]'\nnext line"
        );
        // Length and placeholder checks apply to the whole quoted value.
        for text in [
            "PASSWORD=\"hunter2\"",
            "PASSWORD=\"enter your password here\"",
            "PASSWORD=\"${DB_PASSWORD} and more\"",
        ] {
            assert!(matches!(redact_secrets(text), Cow::Borrowed(_)), "{text}");
        }
        // An unclosed quote still falls back to the first word.
        assert_eq!(
            redact_secrets("PASSWORD=\"elephants and more"),
            "PASSWORD=\"[secret redacted: env_secret] and more"
        );
        let once = redact_secrets("PASSWORD=\"correct horse battery staple\"").into_owned();
        assert!(matches!(redact_secrets(&once), Cow::Borrowed(_)));
    }

    #[test]
    fn env_secret_only_matches_at_line_start() {
        let value = varied(24);
        let text = format!("run it as MY_API_KEY={value} please");
        assert!(matches!(redact_secrets(&text), Cow::Borrowed(_)));
    }

    #[test]
    fn private_key_block_with_end_stops_at_the_end_line() {
        let body = varied(64);
        let text = format!(
            "key:\n-----BEGIN RSA PRIVATE KEY-----\n{body}\n-----END RSA PRIVATE KEY-----\ntail"
        );
        let mut counts = SecretCounts::default();
        let out = redact_secrets_counted(&text, &mut counts);
        assert_eq!(out, "key:\n[secret redacted: private_key_block]\ntail");
        assert_eq!(counts.get("private_key_block"), 1);
    }

    #[test]
    fn private_key_block_without_end_runs_to_the_end_of_text() {
        let body = varied(64);
        let text = format!("head\n-----BEGIN OPENSSH PRIVATE KEY-----\n{body}\ntruncated");
        assert_eq!(
            redact_secrets(&text),
            "head\n[secret redacted: private_key_block]"
        );
    }

    #[test]
    fn plain_private_key_header_and_two_blocks() {
        let text = "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\nmid\n\
                    -----BEGIN PGP PRIVATE KEY BLOCK-----\nxyz\n-----END PGP PRIVATE KEY BLOCK-----";
        let mut counts = SecretCounts::default();
        let out = redact_secrets_counted(text, &mut counts);
        assert_eq!(
            out,
            "[secret redacted: private_key_block]\nmid\n[secret redacted: private_key_block]"
        );
        assert_eq!(counts.get("private_key_block"), 2);
    }

    #[test]
    fn placeholders_and_short_values_are_left_alone() {
        let cases = [
            "API_KEY=your-api-key-here".to_string(),
            "SECRET_TOKEN=changeme-please".to_string(),
            "AUTH_TOKEN=$AUTH_TOKEN_VALUE".to_string(),
            "AUTH_TOKEN=${AUTH_TOKEN}".to_string(),
            "AUTH_TOKEN=<paste-token-here>".to_string(),
            "AUTH_TOKEN=********".to_string(),
            "AUTH_TOKEN=aaaaaaaaaaaa".to_string(),
            "DB_PASSWORD=example1234".to_string(),
            "DB_PASSWORD=xxxx1234abcd".to_string(),
            "DB_PASSWORD=placeholder99".to_string(),
            "DB_PASSWORD=short".to_string(),
            "AKIAIOSFODNN7EXAMPLE".to_string(),
            "set the API_KEY and the TOKEN before you run it".to_string(),
            "the SECRET is stored elsewhere".to_string(),
            "sk-ant-short".to_string(),
            "task-queue-implementation-with-retries-and-backoff".to_string(),
            "risk-adjusted-return-over-the-whole-portfolio-lifetime".to_string(),
            "sk-queue-implementation-with-retries-and-backoff".to_string(),
            rep("eyJ", 'a', 5),
            format!("ghp_{}", "A".repeat(10)),
        ];
        for text in cases {
            let mut counts = SecretCounts::default();
            let out = redact_secrets_counted(&text, &mut counts);
            assert!(matches!(out, Cow::Borrowed(_)), "{text}");
            assert!(counts.is_empty(), "{text}");
        }
    }

    #[test]
    fn no_match_returns_borrowed() {
        for text in [
            "",
            "short",
            "plain prose about nothing in particular, at all",
        ] {
            assert!(matches!(redact_secrets(text), Cow::Borrowed(_)), "{text}");
        }
        // A prefilter hit that no pattern confirms is also free.
        assert!(matches!(
            redact_secrets("the TOKEN budget and PASSWORD policy"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn redaction_is_idempotent() {
        let mut all = String::new();
        for (_, secret) in positives() {
            all.push_str(&format!("{secret}\n"));
        }
        all.push_str(&format!("DB_PASSWORD={}\n", varied(24)));
        all.push_str("-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\n");
        all.push_str("-----BEGIN PRIVATE KEY-----\nunterminated");
        let once = redact_secrets(&all).into_owned();
        let mut counts = SecretCounts::default();
        let twice = redact_secrets_counted(&once, &mut counts);
        assert_eq!(twice, once);
        assert!(matches!(twice, Cow::Borrowed(_)));
        assert!(counts.is_empty());
    }

    #[test]
    fn unicode_text_survives_around_a_secret() {
        let secret = rep("ghp_", 'B', 36);
        let text = format!("héllo 世界 🔐 {secret} ünïcode ✓");
        assert_eq!(
            redact_secrets(&text),
            "héllo 世界 🔐 [secret redacted: github_token] ünïcode ✓"
        );
        let plain = "héllo 世界 🔐 nothing to see ✓ ünïcode";
        assert!(matches!(redact_secrets(plain), Cow::Borrowed(_)));
    }

    #[test]
    fn counts_accumulate_per_kind_across_calls() {
        let mut counts = SecretCounts::default();
        let github = rep("ghp_", 'C', 36);
        let aws = rep("AKIA", 'D', 16);
        redact_secrets_counted(&format!("{github} {github}"), &mut counts);
        redact_secrets_counted(&aws, &mut counts);
        assert_eq!(counts.get("github_token"), 2);
        assert_eq!(counts.get("aws_access_key"), 1);
        assert_eq!(counts.total(), 3);
    }

    #[test]
    fn counts_round_trip_through_json_and_keep_the_per_kind_maximum() {
        let mut counts = SecretCounts::default();
        redact_secrets_counted(&rep("ghp_", 'E', 36), &mut counts);
        let json = counts.to_json().unwrap();
        assert_eq!(SecretCounts::from_json(Some(&json)), counts);
        assert_eq!(SecretCounts::from_json(None), SecretCounts::default());
        assert_eq!(SecretCounts::from_json(Some("not json")).total(), 0);
        assert!(SecretCounts::default().to_json().is_none());

        let mut other = SecretCounts::default();
        redact_secrets_counted(&rep("AKIA", 'F', 16), &mut other);
        let merged = counts.max_with(&other);
        assert_eq!(merged.get("github_token"), 1);
        assert_eq!(merged.get("aws_access_key"), 1);
    }

    #[test]
    fn kill_switch_leaves_text_untouched() {
        let secret = rep("ghp_", 'G', 36);
        let _off = DisabledForTest::set(true);
        let mut counts = SecretCounts::default();
        let out = redact_secrets_counted(&secret, &mut counts);
        assert_eq!(out, secret);
        assert!(counts.is_empty());
    }

    fn f1b_secret_kind_case(kind: &str, secret: String) {
        let text = format!("before {secret} after");
        let mut counts = SecretCounts::default();
        let out = redact_secrets_counted(&text, &mut counts);
        assert_eq!(
            out,
            format!("before [secret redacted: {kind}] after"),
            "{kind}"
        );
        assert_eq!(counts.get(kind), 1, "{kind}");
        assert_eq!(counts.total(), 1, "{kind}");
        // Idempotent: a second pass finds nothing.
        let mut again = SecretCounts::default();
        let twice = redact_secrets_counted(&out, &mut again);
        assert!(matches!(twice, Cow::Borrowed(_)), "{kind}");
        assert!(again.is_empty(), "{kind}");
    }

    #[test]
    fn f1b_secret_each_kind_redacted_phx() {
        f1b_secret_kind_case("posthog_key", format!("phx_{}", "A".repeat(43)));
    }

    #[test]
    fn f1b_secret_each_kind_redacted_sk() {
        f1b_secret_kind_case("openai_key", format!("sk-{}", varied(48)));
    }

    #[test]
    fn f1b_secret_each_kind_redacted_ghp() {
        f1b_secret_kind_case("github_token", format!("ghp_{}", "A".repeat(36)));
    }

    #[test]
    fn f1b_secret_each_kind_redacted_xoxb() {
        f1b_secret_kind_case("slack_token", format!("xoxb-{}", "1234567890"));
    }

    #[test]
    fn f1b_secret_posthog_counts_round_trip_and_old_rows_read_zero() {
        let mut counts = SecretCounts::default();
        redact_secrets_counted(&format!("k phx_{}", "B".repeat(43)), &mut counts);
        let json = counts.to_json().expect("one hit");
        assert_eq!(json, r#"{"posthog_key":1}"#);
        assert_eq!(SecretCounts::from_json(Some(&json)), counts);
        // A row written before the kind existed reads as zero for it.
        let old = SecretCounts::from_json(Some(r#"{"github_token":2}"#));
        assert_eq!(old.get("github_token"), 2);
        assert_eq!(old.get("posthog_key"), 0);
        // A short phx_ token is not a key.
        assert!(matches!(
            redact_secrets("see phx_short and phc_tiny here"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn f1b_secret_phx_redacted_at_import() {
        let key = format!("phx_{}", "A".repeat(43));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("posthog-session.jsonl");
        let lines = [
            serde_json::json!({
                "type": "user",
                "uuid": "u-1",
                "timestamp": "2026-10-14T10:00:00Z",
                "message": {"content": format!("the PostHog personal key is {key} for the reel dashboard")}
            }),
            serde_json::json!({
                "type": "assistant",
                "uuid": "a-1",
                "timestamp": "2026-10-14T10:00:05Z",
                "message": {"content": [{"type": "text", "text": "Noted the key and will query events."}]}
            }),
        ];
        std::fs::write(
            &path,
            lines
                .iter()
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let parsed = crate::import::parse_jsonl_file_with_stats(&path, "proj").unwrap();
        let stored = parsed
            .chunks
            .iter()
            .map(|chunk| chunk.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!stored.contains(&key), "the key reached a chunk");
        assert!(
            stored.contains("[secret redacted: posthog_key]"),
            "missing marker: {stored}"
        );
        assert_eq!(parsed.suppression.secrets.get("posthog_key"), 1);
    }

    #[test]
    fn marker_matches_no_pattern() {
        for index in 0..KINDS.len() {
            let text = format!("x {} y", marker(index));
            assert!(matches!(redact_secrets(&text), Cow::Borrowed(_)), "{index}");
        }
    }

    #[test]
    fn the_inline_pass_redacts_a_credential_after_a_prefix_and_the_line_anchored_one_does_not() {
        // built at run time, like the other fixtures
        let secret = format!("super{}123", "secret");
        for (text, kept) in [
            (
                "10-31 14:02 you: API_TOKEN=@@",
                "10-31 14:02 you: API_TOKEN=",
            ),
            ("- API_TOKEN=@@ and more", "- API_TOKEN="),
            ("then I ran API_TOKEN=@@ curl x", "then I ran API_TOKEN="),
            ("see (DB_PASSWORD=@@)", "see (DB_PASSWORD="),
        ] {
            let text = &text.replace("@@", &secret);
            let out = scrub_inline(text);
            assert!(!out.contains(&secret), "{text} -> {out}");
            assert!(out.starts_with(kept), "{text} -> {out}");
            // import and the mirror are unchanged: a mid-line one is still left alone
            assert!(redact_secrets(text).contains(&secret), "{text}");
        }
        let out = scrub_inline("done: export DB_PASSWORD=\"two words here\" ok");
        assert!(!out.contains("two words here"), "{out}");
        assert!(out.contains("export DB_PASSWORD=\""), "{out}");
        // a short value, a count, a placeholder, a lowercase name and a longer word stay
        for keep in [
            "so TOKEN_COUNT=3 here",
            "set API_KEY=<your key> now",
            "x PASSWORD=${PASSWORD_FROM_ENV} y",
            "the my_token=@@ var",
            "XAPI_TOKENX=3",
            "nothing secret here, a=b",
        ] {
            let keep = &keep.replace("@@", &secret);
            assert_eq!(scrub_inline(keep), *keep, "{keep}");
        }
        // what the anchored pass already caught is still caught
        assert!(!scrub_inline(&format!("API_TOKEN={secret}")).contains(&secret));
        assert!(!scrub_inline(&format!("tok ghp_{}", "A1b2".repeat(9))).contains("ghp_A1b2"));
    }
}

/// The companion's private-file grammar, kept separate from corpus redaction.
pub fn redact_private(text: &str) -> Cow<'_, str> {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"(?s)-----BEGIN [A-Z0-9 ]+-----.*?(?:-----END [A-Z0-9 ]+-----|\z)",
            r"\bsk-[A-Za-z0-9_\-]{16,}",
            r"\bxai-[A-Za-z0-9]{16,}",
            r"\bgh[pousr]_[A-Za-z0-9]{20,}",
            r"\bgithub_pat_[A-Za-z0-9_]{20,}",
            r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
            r"\bxox[abposr]-[A-Za-z0-9\-]{10,}",
            r"\bAIza[0-9A-Za-z_\-]{35}",
            r"\b(?:hf|npm)_[A-Za-z0-9]{30,}",
            r"\beyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}",
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    });
    static AUTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)\b(authorization["']?\s*[:=]\s*["']?(?:bearer|basic|token)\s+)[A-Za-z0-9._~+/=\-]{8,}"#).unwrap()
    });
    static BEARER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(bearer\s+)([A-Za-z0-9._~+/=\-]{8,})").unwrap());
    static KEYED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)(\b[A-Za-z0-9_.\-]*?(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|client[_-]?secret)["']?\s*[=:]\s*)("[^"\n]*"|'[^'\n]*'|[^\s,;&"'`)\]}]+)"#).unwrap()
    });
    let mut out = Cow::Borrowed(text);
    for pattern in PATTERNS.iter() {
        if pattern.is_match(&out) {
            out = Cow::Owned(pattern.replace_all(&out, "[redacted]").into_owned());
        }
    }
    if AUTH.is_match(&out) {
        out = Cow::Owned(AUTH.replace_all(&out, "${1}[redacted]").into_owned());
    }
    if BEARER.is_match(&out) {
        out = Cow::Owned(
            BEARER
                .replace_all(&out, |c: &Captures<'_>| {
                    if c[2]
                        .chars()
                        .any(|c| c.is_ascii_digit() || "_~+/=".contains(c))
                    {
                        format!("{}[redacted]", &c[1])
                    } else {
                        c[0].to_owned()
                    }
                })
                .into_owned(),
        );
    }
    if KEYED.is_match(&out) {
        out = Cow::Owned(
            KEYED
                .replace_all(&out, |c: &Captures<'_>| {
                    let value = &c[2];
                    if value.starts_with('"') || value.starts_with('\'') {
                        format!("{}{}[redacted]{}", &c[1], &value[..1], &value[..1])
                    } else if !value.starts_with("[redacted]")
                        && value.chars().count() >= 6
                        && value
                            .chars()
                            .any(|c| c.is_ascii_digit() || "@#$%^*!~+=".contains(c))
                    {
                        format!("{}[redacted]", &c[1])
                    } else {
                        c[0].to_owned()
                    }
                })
                .into_owned(),
        );
    }
    out
}

#[cfg(test)]
mod private_tests {
    #[test]
    fn test_table() {
        let pairs: Vec<[String; 2]> = serde_json::from_str(include_str!(
            "../tests/fixtures/companion/redaction_table.json"
        ))
        .unwrap();
        for [said, kept] in pairs {
            assert_eq!(super::redact_private(&said), kept, "{said}");
            assert_eq!(super::redact_private(&kept), kept, "idempotence: {said}");
        }
    }
}
