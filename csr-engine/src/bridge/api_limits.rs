//! The account's rate limits, read once at setup from the headers of a 1-token `/v1/messages`
//! call on the cheapest current model, and kept as figures and a time in `api-limits.json` (in the
//! companion folder). The API detail page shows them; nothing else reads them.
//!
//! The key goes to `curl` on stdin as a header file, never argv. Nothing of the answer but the
//! `anthropic-ratelimit-*` figures is kept.
use crate::companion::api_setup::Tools;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MESSAGES: &str = "https://api.anthropic.com/v1/messages";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    pub limit: Option<u64>,
    pub remaining: Option<u64>,
    pub reset: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// When the call was made (epoch seconds).
    pub at: f64,
    /// The model the call used.
    pub model: String,
    pub input_tokens: Limit,
    pub output_tokens: Limit,
    pub requests: Limit,
    pub tokens: Limit,
}

pub fn path(keep: &Path) -> PathBuf {
    keep.join("api-limits.json")
}

pub fn read(keep: &Path) -> Option<Limits> {
    serde_json::from_str(&std::fs::read_to_string(path(keep)).ok()?).ok()
}

pub fn record(keep: &Path, limits: &Limits) -> std::io::Result<()> {
    std::fs::create_dir_all(keep)?;
    std::fs::write(path(keep), serde_json::to_string(limits)?)
}

fn field(headers: &str, name: &str) -> Option<String> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

fn limit_of(headers: &str, kind: &str) -> Limit {
    let get = |suffix: &str| field(headers, &format!("anthropic-ratelimit-{kind}-{suffix}"));
    Limit {
        limit: get("limit").and_then(|v| v.parse().ok()),
        remaining: get("remaining").and_then(|v| v.parse().ok()),
        reset: get("reset").filter(|v| v.len() <= 40),
    }
}

/// The limits in a response's headers; none when it carries no limit figure.
pub fn from_headers(headers: &str, model: &str, at: f64) -> Option<Limits> {
    let limits = Limits {
        at,
        model: model.to_owned(),
        input_tokens: limit_of(headers, "input-tokens"),
        output_tokens: limit_of(headers, "output-tokens"),
        requests: limit_of(headers, "requests"),
        tokens: limit_of(headers, "tokens"),
    };
    [
        &limits.input_tokens,
        &limits.output_tokens,
        &limits.requests,
        &limits.tokens,
    ]
    .iter()
    .any(|l| l.limit.is_some())
    .then_some(limits)
}

/// The 1-token call: the status and the response headers.
fn call(t: &Tools, key: &str, model: &str) -> Result<(u16, String), &'static str> {
    let body = format!(
        r#"{{"model":"{model}","max_tokens":1,"messages":[{{"role":"user","content":"hi"}}]}}"#
    );
    let mut child = Command::new(&t.curl)
        .args([
            "-s",
            "--connect-timeout",
            "8",
            "-m",
            "30",
            "-o",
            "/dev/null",
        ])
        .args(["-D", "-", "-w", "\n%{http_code}", "-H", "@-"])
        .args(["-A", concat!("csr-engine/", env!("CARGO_PKG_VERSION"))])
        .args(["-d", &body, MESSAGES])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "curl did not start")?;
    if let Some(mut stdin) = child.stdin.take() {
        let headers = format!(
            "x-api-key: {key}\nanthropic-version: 2023-06-01\ncontent-type: application/json\n"
        );
        let _ = stdin.write_all(headers.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "curl did not finish")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (headers, code) = text.rsplit_once('\n').ok_or("no answer")?;
    match code.trim().parse::<u16>() {
        Ok(c) if c != 0 => Ok((c, headers.to_owned())),
        _ => Err("no answer"),
    }
}

/// Make the call, and keep the figures. The error is a fixed phrase or a status code.
pub fn refresh(t: &Tools, key: &str, keep: &Path, now: f64) -> Result<Limits, String> {
    let model = super::api_price::CHEAPEST;
    let (status, headers) = call(t, key, model).map_err(str::to_owned)?;
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }
    let limits = from_headers(&headers, model, now).ok_or("the answer had no limit headers")?;
    record(keep, &limits).map_err(|_| "could not save the limits".to_owned())?;
    Ok(limits)
}

/// `10,000,000`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn age(secs: f64) -> String {
    let secs = secs.max(0.);
    match secs {
        s if s < 3_600. => format!("{:.0} min", (s / 60.).max(1.)),
        s if s < 172_800. => format!("{:.0} h", s / 3_600.),
        s => format!("{:.0} d", s / 86_400.),
    }
}

impl Limits {
    /// The rows of the API detail page: a heading, then one row per limit that was read.
    pub fn rows(&self, now: f64) -> Vec<String> {
        let mut rows = vec![format!(
            "Account limits, read {} ago on {} (a minute):",
            age(now - self.at),
            self.model
        )];
        for (name, l) in [
            ("Input tokens", &self.input_tokens),
            ("Output tokens", &self.output_tokens),
            ("Requests", &self.requests),
            ("Tokens", &self.tokens),
        ] {
            let Some(limit) = l.limit else { continue };
            rows.push(match l.remaining {
                Some(left) => format!(
                    "{name} {} ({} left at that read)",
                    thousands(limit),
                    thousands(left)
                ),
                None => format!("{name} {}", thousands(limit)),
            });
        }
        rows
    }
}

#[cfg(test)]
#[path = "api_limits_tests.rs"]
mod tests;
