//! Shared logic for AI-narrative `claude -p` invocations (session briefing +
//! session story): opt-out gate, model fallback chain, JSON result parsing,
//! and a persistence-safe content hash.
//!
//! The two call sites keep their own process plumbing (sync vs tokio); only
//! the pure decision/parsing logic lives here.

use crate::process::CommandDeadline;
use serde_json::Value;

/// Kill switch: user disabled all AI-narrative generation.
pub fn narratives_disabled() -> bool {
    std::env::var("CSR_NO_AI_NARRATIVES")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Kill switch: user disabled ratification enrichment.
pub fn ratification_disabled() -> bool {
    std::env::var("CSR_NO_RATIFICATION")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Model candidates in preference order. `None` means omit `--model` and let
/// the claude CLI pick its default — the last-resort path if every Haiku-family
/// alias is decommissioned.
pub fn model_candidates() -> Vec<Option<String>> {
    let mut chain = Vec::with_capacity(3);
    if let Ok(m) = std::env::var("CSR_NARRATIVE_MODEL") {
        let m = m.trim().to_string();
        if !m.is_empty() {
            chain.push(Some(m));
        }
    }
    chain.push(Some("haiku".to_string()));
    chain.push(None);
    chain
}

/// Keys inside a settings file's `env` object that select how, or as whom,
/// Claude Code authenticates. Their presence means the credentials live in the
/// settings files and a headless child needs those files loaded.
const AUTH_ENV_KEYS: [&str; 9] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "AWS_PROFILE",
    "AWS_REGION",
    "ANTHROPIC_VERTEX_PROJECT_ID",
    "CLOUD_ML_REGION",
];

/// Names (never values) of the auth-bearing keys found across the given
/// settings file texts. A text that does not parse as a JSON object counts as
/// carrying none.
fn auth_keys_in_settings(texts: &[&str]) -> Vec<&'static str> {
    let mut found = Vec::new();
    for text in texts {
        let Ok(Value::Object(root)) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        if root.contains_key("apiKeyHelper") && !found.contains(&"apiKeyHelper") {
            found.push("apiKeyHelper");
        }
        if let Some(Value::Object(env)) = root.get("env") {
            for key in AUTH_ENV_KEYS {
                if env.contains_key(key) && !found.contains(&key) {
                    found.push(key);
                }
            }
        }
    }
    found
}

/// Pure decision for [`isolation_args`]: keep the user's settings files in
/// headless children? `override_env` is the raw `CSR_HEADLESS_USER_SETTINGS`
/// value: `1`/`true` keeps, `0`/`false` isolates even when auth is detected,
/// anything else (including unset) defers to the settings texts.
fn keeps_user_settings(override_env: Option<&str>, settings_texts: &[&str]) -> bool {
    if let Some(v) = override_env {
        let v = v.trim();
        if v == "1" || v.eq_ignore_ascii_case("true") {
            return true;
        }
        if v == "0" || v.eq_ignore_ascii_case("false") {
            return false;
        }
    }
    !auth_keys_in_settings(settings_texts).is_empty()
}

/// Reads `settings.json` and `settings.local.json` from `CLAUDE_CONFIG_DIR`
/// (else `$HOME/.claude`) and decides via [`keeps_user_settings`]. Unreadable
/// files are skipped, which fails toward isolation. Only key names are logged.
fn headless_keeps_user_settings() -> bool {
    let override_env = std::env::var("CSR_HEADLESS_USER_SETTINGS").ok();
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")));
    let texts: Vec<String> = dir
        .iter()
        .flat_map(|d| ["settings.json", "settings.local.json"].map(|f| d.join(f)))
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect();
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let keep = keeps_user_settings(override_env.as_deref(), &refs);
    tracing::debug!(
        keep,
        override_set = override_env.is_some(),
        auth_keys = ?auth_keys_in_settings(&refs),
        "headless user-settings decision"
    );
    keep
}

/// Argv that cuts a headless `claude -p` child off from the machine's Claude
/// Code setup. Every CSR spawn site passes it.
///
/// * `--setting-sources ""` loads no user, project or local settings, so the
///   child runs none of the user's plugins and none of their SessionStart
///   hooks. Measured 2026-09-19 on one machine, same Haiku call: 7.1s and
///   8,741 prompt tokens with settings loaded, 1.5s and 6,336 without. A
///   month of ratification children had fired one plugin's SessionStart hook
///   21,116 times.
/// * `--no-session-persistence` writes no transcript. Those transcripts were
///   14,186 files in one project directory, re-imported by the watcher as if
///   they were conversations, and 19,852 of 20,159 re-ranker harvest sources.
///
/// Isolating settings would break users whose credentials live in them, so the
/// settings files are kept (hooks still off, via `--settings
/// {"disableAllHooks":true}`) when `CSR_HEADLESS_USER_SETTINGS=1|true`, or when
/// `settings.json` / `settings.local.json` under `CLAUDE_CONFIG_DIR` (default
/// `$HOME/.claude`) carry auth: a top-level `apiKeyHelper`, or an `env` object
/// holding `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`,
/// `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `AWS_PROFILE`,
/// `AWS_REGION`, `ANTHROPIC_VERTEX_PROJECT_ID` or `CLOUD_ML_REGION`.
/// `CSR_HEADLESS_USER_SETTINGS=0|false` forces isolation regardless. A missing,
/// unreadable or invalid file counts as no auth. Settings values are never
/// logged.
///
/// Both options are checked against `claude --help` once per process (~55ms): a
/// CLI that predates an option rejects it outright, which would fail every call.
pub fn isolation_args() -> Vec<String> {
    static ARGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    ARGS.get_or_init(|| {
        let help = capability_help(&mut std::process::Command::new("claude"));
        isolation_args_for(&help, headless_keeps_user_settings())
    })
    .clone()
}

fn capability_help(command: &mut std::process::Command) -> String {
    command
        .arg("--help")
        .output_with_deadline(std::time::Duration::from_secs(3))
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

/// [`isolation_args`] for a given `claude --help` text. No option is
/// variadic, so the result can sit anywhere before `--mcp-config`.
fn isolation_args_for(help: &str, keep_user_settings: bool) -> Vec<String> {
    let mut args = Vec::new();
    if keep_user_settings {
        if help.contains("--settings ") {
            args.push("--settings".to_string());
            args.push(r#"{"disableAllHooks":true}"#.to_string());
        }
    } else if help.contains("--setting-sources") {
        args.push("--setting-sources".to_string());
        args.push(String::new());
    }
    if help.contains("--no-session-persistence") {
        args.push("--no-session-persistence".to_string());
    }
    args
}

/// Path to an EMPTY MCP config, for use with `--strict-mcp-config` so a
/// `claude -p` subprocess loads ZERO MCP servers.
///
/// Every headless `claude -p` invocation inherits the user's full MCP
/// configuration and serialises every tool schema into the request. That is not
/// a small overhead: on a machine with a typical plugin/connector set it is
/// ~180k tokens of tool definitions before the prompt is even considered, which
/// overruns the model's context window and fails the request with HTTP 400
/// `prompt_too_long` — deterministically, before any inference happens, and
/// therefore on every retry.
///
/// Every CSR subprocess call site embeds what the model needs directly in the
/// prompt, so all of them need ZERO tools. Passing this alongside
/// `--strict-mcp-config` also avoids spawning a recursive csr-engine MCP server
/// and gives the fastest possible `claude -p` startup.
pub fn minimal_mcp_config() -> anyhow::Result<std::path::PathBuf> {
    let dir = dirs::home_dir()
        .map(|h| h.join(".claude-self-reflect"))
        .ok_or_else(|| anyhow::anyhow!("no home dir"))?;
    minimal_mcp_config_in(&dir)
}

fn minimal_mcp_config_in(dir: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
    let config = serde_json::json!({ "mcpServers": {} });
    std::fs::create_dir_all(dir).ok();
    let path = dir.join("briefing-mcp.json");

    // Atomic write. All three call sites can run concurrently, so a plain
    // truncating write would let one caller observe a 0-byte config while
    // another rewrites it — failing that subprocess before inference, which is
    // the exact class of silent failure this config exists to prevent.
    //
    // The temp name carries a counter as well as the pid: the daemon drives
    // ratification and story generation from a single process, so a shared pid
    // is precisely the case that needs distinguishing. (Sibling call sites in
    // this repo use a fixed `.tmp` name; they have one writer each.)
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = dir.join(format!("briefing-mcp.json.{pid}.{seq}.tmp"));
    std::fs::write(&tmp_path, serde_json::to_string(&config)?)?;
    if let Err(e) = std::fs::rename(&tmp_path, &path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.into());
    }
    Ok(path)
}

/// Distinguishes temp files written concurrently by `minimal_mcp_config`.
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Debug)]
pub struct ParsedNarrative {
    pub text: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
}

/// Parse `claude -p --output-format json` stdout. Returns None on error
/// results, missing text, or unparseable output — callers treat None as
/// "no narrative this time", never as a hook failure.
pub fn parse_claude_json(stdout: &str) -> Option<ParsedNarrative> {
    let v: Value = serde_json::from_str(stdout.trim()).ok()?;
    if v.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let text = v.get("result")?.as_str()?.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let usage = v.get("usage");
    let get = |key: &str| -> i64 {
        usage
            .and_then(|u| u.get(key))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    let model = v
        .get("modelUsage")
        .and_then(Value::as_object)
        .and_then(|m| m.keys().next().cloned())
        .unwrap_or_else(|| "unknown".to_string());
    Some(ParsedNarrative {
        text,
        model,
        input_tokens: get("input_tokens"),
        output_tokens: get("output_tokens"),
        cache_read_tokens: get("cache_read_input_tokens"),
        cache_creation_tokens: get("cache_creation_input_tokens"),
    })
}

/// Heuristic over stderr (or an error-JSON body): did this invocation fail
/// because the requested model does not exist? Only then do we walk to the
/// next candidate — rate limits and network errors must NOT burn retries
/// across the whole chain.
///
/// Real claude CLI 404 wording (verified 2026-07-11 research probe): exit=1,
/// JSON is_error:true, api_error_status:404, result text "There's an issue
/// with the selected model (X). It may not exist or you may not have access
/// to it. Run --model to pick a different model." — contains NONE of
/// "not found"/"invalid"/"unknown", so a naive substring check on those
/// words alone misses the real-world case. Match the real wording plus
/// defensive legacy variants.
pub fn is_model_not_found(stderr_or_json: &str) -> bool {
    let s = stderr_or_json.to_lowercase();
    (s.contains("issue with the selected model") || s.contains("may not exist"))
        || (s.contains("\"api_error_status\":404") && s.contains("model"))
        || (s.contains("model") && (s.contains("not found") || s.contains("invalid model")))
}

/// Outcome of one `claude -p` attempt. Decides whether the model chain
/// walks to the next candidate (ModelNotFound) or stops (Failed).
#[derive(Debug)]
pub enum AttemptOutcome {
    /// Exit success and stdout parsed as a narrative result.
    Parsed(ParsedNarrative),
    /// The requested model does not exist / is inaccessible — walk the chain.
    ModelNotFound,
    /// Any other failure (rate limit, network, garbage output) — stop; never
    /// burn remaining candidates on non-model errors.
    Failed(String),
}

pub fn classify_attempt(status_success: bool, stdout: &str, stderr: &str) -> AttemptOutcome {
    if status_success {
        match parse_claude_json(stdout) {
            Some(p) => AttemptOutcome::Parsed(p),
            None if is_model_not_found(stdout) => AttemptOutcome::ModelNotFound,
            None => AttemptOutcome::Failed("claude -p returned unparseable/error JSON".to_string()),
        }
    } else if is_model_not_found(stderr) || is_model_not_found(stdout) {
        AttemptOutcome::ModelNotFound
    } else {
        AttemptOutcome::Failed(format!(
            "claude -p failed: {}",
            if stderr.is_empty() { stdout } else { stderr }
        ))
    }
}

/// FNV-1a 64-bit. Deterministic across processes and versions (unlike
/// std's DefaultHasher), so the digest can be persisted in the meta table.
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(all(test, unix))]
#[test]
fn r5_claude_help_timeout_is_unsupported_under_guard() {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::maintenance::shared(dir.path()).unwrap();
    let started = std::time::Instant::now();
    let help = capability_help(
        std::process::Command::new("sh")
            .args(["-c", "printf '%s' --setting-sources; exec sleep 30"]),
    );
    assert!(help.is_empty());
    assert!(isolation_args_for(&help, false).is_empty());
    assert!(started.elapsed() >= std::time::Duration::from_secs(3));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    drop(guard);
    assert!(crate::maintenance::MaintenanceLock::acquire(dir.path()).is_ok());
}
