use super::*;

const KEY: &str = "sk-ant-test-0123456789abcdef";
const HEADERS: &str = "HTTP/2 200 \r\ncontent-type: application/json\r\n\
anthropic-ratelimit-input-tokens-limit: 10000000\r\n\
anthropic-ratelimit-input-tokens-remaining: 9999999\r\n\
anthropic-ratelimit-input-tokens-reset: 2026-12-05T17:41:00Z\r\n\
Anthropic-Ratelimit-Output-Tokens-Limit: 2000000\r\n\
anthropic-ratelimit-requests-limit: 13000\r\n\
anthropic-ratelimit-tokens-limit: 12000000\r\n\
anthropic-ratelimit-tokens-remaining: 11999990\r\n";

/// A `curl` that logs argv and stdin, then prints headers and the status the way `-D - -w` does.
fn curl(dir: &Path, headers: &str, status: &str) -> PathBuf {
    let path = dir.join("curl");
    std::fs::write(dir.join("headers.txt"), headers).unwrap();
    let body = format!(
        "#!/bin/sh\nD=\"$(dirname \"$0\")\"\necho \"$@\" > \"$D/argv.txt\"\ncat > \"$D/stdin.txt\"\n\
cat \"$D/headers.txt\"\nprintf '\\n{status}'\n"
    );
    crate::exec_script::write_executable(&path, body);
    path
}

fn tools(dir: &Path, headers: &str, status: &str) -> Tools {
    Tools {
        curl: curl(dir, headers, status),
        security: dir.join("no-security"),
    }
}

#[test]
fn the_headers_give_each_limit_and_the_missing_ones_stay_empty() {
    let l = from_headers(HEADERS, "claude-haiku-5-5", 100.).unwrap();
    assert_eq!(l.input_tokens.limit, Some(10_000_000));
    assert_eq!(l.input_tokens.remaining, Some(9_999_999));
    assert_eq!(
        l.input_tokens.reset.as_deref(),
        Some("2026-12-05T17:41:00Z")
    );
    assert_eq!(l.output_tokens.limit, Some(2_000_000));
    assert_eq!(l.output_tokens.remaining, None);
    assert_eq!(l.requests.limit, Some(13_000));
    assert_eq!(l.tokens.remaining, Some(11_999_990));
    assert_eq!(from_headers("HTTP/2 200\r\nserver: x\r\n", "m", 1.), None);
}

#[test]
fn the_rows_say_when_they_were_read_and_each_figure() {
    let l = from_headers(HEADERS, "claude-haiku-5-5", 1_000.).unwrap();
    let rows = l.rows(1_000. + 7_200.);
    assert_eq!(
        rows[0],
        "Account limits, read 2 h ago on claude-haiku-5-5 (a minute):"
    );
    assert_eq!(
        rows[1],
        "Input tokens 10,000,000 (9,999,999 left at that read)"
    );
    assert_eq!(rows[2], "Output tokens 2,000,000");
    assert_eq!(rows[3], "Requests 13,000");
    assert_eq!(rows.len(), 5);
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(1_000), "1,000");
}

#[test]
fn a_one_token_call_on_the_cheapest_model_keeps_figures_and_a_time_and_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    let t = tools(dir.path(), HEADERS, "200");
    let l = refresh(&t, KEY, &keep, 500.).unwrap();
    assert_eq!(l.model, "claude-haiku-5-5");
    assert_eq!(read(&keep), Some(l));
    let saved = std::fs::read_to_string(path(&keep)).unwrap();
    assert!(!saved.contains(KEY));
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    assert!(!argv.contains(KEY));
    assert!(argv.contains("\"max_tokens\":1"));
    assert!(argv.contains("claude-haiku-5-5"));
    let stdin = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
    assert!(stdin.contains(&format!("x-api-key: {KEY}")));
}

#[test]
fn a_refused_call_or_one_without_limit_headers_keeps_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    let refused = tools(dir.path(), HEADERS, "401");
    assert_eq!(refresh(&refused, KEY, &keep, 1.), Err("HTTP 401".into()));
    let bare = tools(dir.path(), "HTTP/2 200 \r\nserver: x\r\n", "200");
    assert!(refresh(&bare, KEY, &keep, 1.).is_err());
    let gone = Tools {
        curl: dir.path().join("no-such-curl"),
        security: dir.path().join("x"),
    };
    assert!(refresh(&gone, KEY, &keep, 1.).is_err());
    assert_eq!(read(&keep), None);
}
