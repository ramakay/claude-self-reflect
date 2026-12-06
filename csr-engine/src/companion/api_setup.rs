//! `csr-engine companion api setup`: take an Anthropic API key, check it with the free
//! `count_tokens` call, keep it in the Keychain (service `csr-anthropic-api`), record the credit,
//! and leave a disabled example API lane in the user's `bridge.toml`.
//!
//! The key goes to `curl` on stdin as a header file (`-H @-`) and to `security -i` on stdin. It is
//! never in argv, a file this step writes, or any line it prints.
use crate::bridge::api_source::{self, SERVICE};
use anyhow::{bail, ensure, Context, Result};
use chrono::NaiveDate;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const COUNT_TOKENS: &str = "https://api.anthropic.com/v1/messages/count_tokens";
const MARKER: &str = "# --- example API lane (disabled)";

#[derive(clap::Args, Debug, Clone, Default)]
pub struct SetupArgs {
    /// Read the key from this env file instead of asking for it.
    #[arg(long, value_name = "PATH")]
    pub key_from_env_file: Option<PathBuf>,
    /// The variable in that file (default ANTHROPIC_API_KEY).
    #[arg(long, value_name = "NAME", requires = "key_from_env_file")]
    pub var: Option<String>,
    /// The API credit you added, in dollars.
    #[arg(long, value_name = "USD")]
    pub credit: Option<f64>,
    /// The date that credit counts from (YYYY-MM-DD; today by default).
    #[arg(long, value_name = "YYYY-MM-DD", requires = "credit")]
    pub since: Option<String>,
    /// Keep the key where it is: record the env file and variable, not a Keychain item.
    #[arg(long, requires = "key_from_env_file")]
    pub no_keychain: bool,
    /// Set up the Console balance instead: paste a Console sessionKey (a member with the Billing
    /// role), pick the organization, and keep the key in the Keychain item `csr-anthropic-console`.
    #[arg(
        long,
        conflicts_with_all = ["key_from_env_file", "var", "credit", "since", "no_keychain"]
    )]
    pub console: bool,
    /// With --console: the organization to pin, by UUID or exact name (no prompt).
    #[arg(long, value_name = "UUID_OR_NAME", requires = "console")]
    pub org: Option<String>,
}

/// The programs the step runs: `curl` and `security`. Tests pass stubs.
pub struct Tools {
    pub curl: PathBuf,
    pub security: PathBuf,
}

impl Tools {
    pub fn real() -> Self {
        Self {
            curl: "curl".into(),
            security: api_source::security_bin(),
        }
    }
}

/// What the API said to the key check.
#[derive(Debug, PartialEq)]
pub enum Check {
    Ok,
    WorkspaceKey,
    BadKey,
    Other(u16),
    Unreachable,
}

impl Check {
    pub fn words(&self) -> String {
        match self {
            Check::Ok => "The key works (HTTP 200).".into(),
            Check::WorkspaceKey => "The API answered HTTP 400: this key is not scoped to a \
                workspace. Create a key inside a workspace in the Claude Console and use that one."
                .into(),
            Check::BadKey => "The API answered HTTP 401: the key is not valid. Check that you \
                pasted all of it."
                .into(),
            Check::Other(code) => {
                format!("The API answered HTTP {code}: the key could not be confirmed.")
            }
            Check::Unreachable => {
                "Could not reach api.anthropic.com: the key could not be confirmed.".into()
            }
        }
    }
}

/// A key is letters, digits, `-` and `_`: that is all `security -i` and a header line can take
/// safely, and all an Anthropic key has.
pub fn key_shape(key: &str) -> bool {
    key.starts_with("sk-ant-")
        && key.len() <= 400
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// POST `body` to `url` with the key as a header file on curl's stdin: the status and the body.
pub fn post(t: &Tools, key: &str, url: &str, body: &str) -> Result<(u16, String), String> {
    let mut child = Command::new(&t.curl)
        .args(["-s", "--connect-timeout", "8", "-m", "20"])
        .args(["-w", "\n%{http_code}", "-H", "@-"])
        .args(["-A", concat!("csr-engine/", env!("CARGO_PKG_VERSION"))])
        .args(["-d", body, url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "curl did not start".to_owned())?;
    if let Some(mut stdin) = child.stdin.take() {
        let headers = format!(
            "x-api-key: {key}\nanthropic-version: 2023-06-01\ncontent-type: application/json\n"
        );
        let _ = stdin.write_all(headers.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "curl failed".to_owned())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').ok_or("no answer")?;
    match code.trim().parse::<u16>() {
        Ok(c) if c != 0 => Ok((c, body.to_owned())),
        _ => Err("no answer".into()),
    }
}

/// The free `count_tokens` call: it costs nothing and answers 200 only for a usable key.
pub fn check_key(t: &Tools, key: &str) -> Check {
    let body = r#"{"model":"claude-sonnet-5-5","messages":[{"role":"user","content":"hi"}]}"#;
    match post(t, key, COUNT_TOKENS, body) {
        Ok((200, _)) => Check::Ok,
        Ok((400, _)) => Check::WorkspaceKey,
        Ok((401, _)) => Check::BadKey,
        Ok((code, _)) => Check::Other(code),
        Err(_) => Check::Unreachable,
    }
}

/// Put the key in the Keychain through `security -i`, which reads the command from stdin so the
/// key is not in any argv, then read it back.
pub fn store_key(t: &Tools, key: &str) -> Result<()> {
    ensure!(key_shape(key), "the key has an unexpected shape");
    let user = std::env::var("USER")
        .ok()
        .filter(|u| {
            u.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "csr".into());
    let mut child = Command::new(&t.security)
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start `security`")?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(
            stdin,
            "add-generic-password -U -s {SERVICE} -a {user} -w {key}"
        )?;
    }
    child.wait()?;
    ensure!(
        api_source::from_keychain(&t.security).as_deref() == Some(key),
        "the Keychain did not keep the key"
    );
    Ok(())
}

/// The api-lanes `credit.json`, as `lanes.py credit` writes it.
pub fn write_credit(dir: &Path, amount: f64, since: NaiveDate) -> Result<()> {
    ensure!(
        amount.is_finite() && amount > 0.,
        "the credit must be above 0"
    );
    std::fs::create_dir_all(dir)?;
    let text = serde_json::to_string_pretty(
        &serde_json::json!({"amount": amount, "since": since.to_string()}),
    )?;
    std::fs::write(dir.join("credit.json"), text)?;
    Ok(())
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_absolute() && p.is_file())
}

fn example_block(claude: &str) -> String {
    format!(
        "\n{MARKER}: written by `csr-engine companion api setup` ---\n\
# To enable it: delete the `lanes = {{}}` line at the top of this file, remove the leading\n\
# \"# \" from the lines below, set `kit` to a kit of yours with studio = \"none\", and run\n\
# `csr-engine companion bridge check`. max_live = 0 keeps the lane off until you raise it.\n\
#\n\
# [gates.api-credit]\n\
# kind = \"credit\"\n\
# min_left_usd = 5\n\
#\n\
# [lanes.api-sonnet]\n\
# provider = \"claude\"\n\
# billing = \"api\"\n\
# binary = \"{claude}\"\n\
# model = \"claude-sonnet-5-5\"\n\
# advisor = \"claude-opus-5-5\"\n\
# cap_usd = 5\n\
# gates = [\"api-credit\"]\n\
# kit = \"plain\"\n\
# max_live = 0\n"
    )
}

/// Add what the step owes `bridge.toml`: the `[api]` table for `--no-keychain`, and the disabled
/// example lane when the file has no API lane. Returns what it did, in words.
pub fn edit_bridge_toml(keep: &Path, env_file: Option<(&Path, &str)>) -> Result<Vec<String>> {
    crate::bridge::handoff_config::ensure_default(keep)?;
    let path = keep.join("bridge.toml");
    let mut text = std::fs::read_to_string(&path)?;
    let mut said = Vec::new();
    if let Some((file, var)) = env_file {
        if text.lines().any(|l| l.trim() == "[api]") {
            said.push("bridge.toml already has an [api] table; left as it is.".into());
        } else {
            text.push_str(&format!(
                "\n[api]\napi_key_env_file = {:?}\napi_key_var = {var:?}\n",
                file.display().to_string()
            ));
            said.push(
                "Recorded the env file and variable in the [api] table of bridge.toml.".into(),
            );
        }
    }
    let value: toml::Value = toml::from_str(&text).context("bridge.toml does not parse")?;
    let has_lane = value["lanes"].as_table().is_some_and(|lanes| {
        lanes
            .values()
            .any(|lane| lane.get("billing").and_then(|b| b.as_str()) == Some("api"))
    });
    if has_lane || text.contains(MARKER) {
        said.push("bridge.toml already has an API lane or its example; left alone.".into());
    } else {
        let claude = find_in_path("claude").unwrap_or_else(|| "/usr/local/bin/claude".into());
        text.push_str(&example_block(&claude.display().to_string()));
        said.push(format!(
            "Added a disabled example API lane at the end of {}. To enable it, follow the \
             comment above it.",
            path.display()
        ));
    }
    crate::companion::private::write_atomic(&path, &text, keep)?;
    Ok(said)
}

/// Everything after the key is in hand. `out` is what the user reads.
pub fn setup(
    args: &SetupArgs,
    key: &str,
    t: &Tools,
    keep: &Path,
    lanes_dir: &Path,
    today: NaiveDate,
    out: &mut dyn Write,
) -> Result<()> {
    ensure!(
        key_shape(key),
        "that does not look like an Anthropic API key (sk-ant-...)"
    );
    let check = check_key(t, key);
    writeln!(out, "{}", check.words())?;
    ensure!(check == Check::Ok, "the key was not stored");
    let env_file = match (&args.key_from_env_file, args.no_keychain) {
        (Some(file), true) => Some((
            file.as_path(),
            args.var.as_deref().unwrap_or("ANTHROPIC_API_KEY"),
        )),
        _ => None,
    };
    if env_file.is_none() {
        store_key(t, key)?;
        writeln!(out, "Stored the key in the Keychain (service {SERVICE}).")?;
    }
    // One 1-token call on the cheapest model records the account's limits (figures and a time).
    let now = crate::bridge::store::now_secs();
    match crate::bridge::api_limits::refresh(t, key, keep, now) {
        Ok(limits) => {
            for row in limits.rows(now) {
                writeln!(out, "{row}")?;
            }
        }
        Err(why) => writeln!(out, "Could not read the account limits ({why}); skipped.")?,
    }
    if let Some(amount) = args.credit {
        let since = match &args.since {
            Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").context("--since is YYYY-MM-DD")?,
            None => today,
        };
        write_credit(lanes_dir, amount, since)?;
        writeln!(out, "Recorded ${amount:.2} of credit since {since}.")?;
    }
    for line in edit_bridge_toml(keep, env_file)? {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// A line of input with the terminal's echo off when stdin is a terminal.
pub fn read_secret(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    // SAFETY: termios calls on stdin with a zeroed struct that tcgetattr fills.
    let (hidden, old) = unsafe {
        let mut old: libc::termios = std::mem::zeroed();
        let hidden = libc::isatty(0) == 1 && libc::tcgetattr(0, &mut old) == 0;
        if hidden {
            let mut quiet = old;
            quiet.c_lflag &= !libc::ECHO;
            libc::tcsetattr(0, libc::TCSANOW, &quiet);
        }
        (hidden, old)
    };
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    if hidden {
        // SAFETY: restores the attributes read above.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &old) };
        eprintln!();
    }
    read?;
    Ok(line.trim().to_owned())
}

pub fn run(args: &SetupArgs) -> Result<()> {
    if args.console {
        return super::console_setup::run(args);
    }
    let key = match &args.key_from_env_file {
        Some(file) => {
            let var = args.var.as_deref().unwrap_or("ANTHROPIC_API_KEY");
            let mut text = String::new();
            std::fs::File::open(file)
                .and_then(|mut f| f.read_to_string(&mut text))
                .with_context(|| format!("read {}", file.display()))?;
            match api_source::parse_env_file(&text, var) {
                Some(key) => key,
                None => bail!("{} has no {var}", file.display()),
            }
        }
        None => read_secret("Paste your Anthropic API key (hidden): ")?,
    };
    let mut args = args.clone();
    if args.credit.is_none() && unsafe { libc::isatty(0) } == 1 {
        eprint!("API credit you added, in dollars (Enter to skip): ");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        args.credit = line.trim().parse().ok().filter(|c: &f64| *c > 0.);
    }
    let lanes = crate::bridge::api_ledger::dir().context("no home folder")?;
    setup(
        &args,
        &key,
        &Tools::real(),
        &crate::companion::private::default_root(),
        &lanes,
        chrono::Local::now().date_naive(),
        &mut std::io::stdout(),
    )
}

/// The one line `csr-engine setup` adds when no API key source is configured; it never asks.
pub fn no_key_note() {
    eprintln!("[6/8] No --anthropic-key provided (optional)");
    let keep = crate::companion::private::default_root();
    if !has_source(&api_source::security_bin(), &keep) {
        eprintln!(
            "  API lanes (optional): run `{}` to let bridge workers spend API credit",
            api_source::SETUP
        );
    }
}

/// Whether an API key source is configured: a Keychain item, or an env file named in
/// `bridge.toml`.
pub fn has_source(security: &Path, keep: &Path) -> bool {
    api_source::keychain_has(security)
        || std::fs::read_to_string(keep.join("bridge.toml")).is_ok_and(|text| {
            text.lines()
                .any(|l| l.trim_start().starts_with("api_key_env_file"))
        })
}

#[cfg(test)]
#[path = "api_setup_tests.rs"]
mod tests;
