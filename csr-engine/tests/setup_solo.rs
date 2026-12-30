//! Plain setup and transcript read-back through the registered executable.
#![cfg(unix)]

#[path = "support/temp_home.rs"]
mod temp_home;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SERVER: &str = "claude-self-reflect";
const SESSION: &str = "11111111-2222-4333-8444-555555555555";
const PROMPT: &str = "Record exactly two names:\n  crème brûlée\n  snow owl";
const ANSWER: &str = "Recorded both names.\n\nNo changes to spacing.";
const SUMMARY: &str = "The fixture mentioned two names.";
const FOREIGN: &str = "[mcp_servers.foreign]\ncommand = '/bin/echo'\n";

// Exercise the two native CLI commands used by setup without starting a Codex session.
const CODEX: &str = r#"#!/bin/sh
[ "$1" = mcp ] && [ "$3" = claude-self-reflect ] || exit 70
printf '%s\n' "$*" >> "$HOME/codex-argv"
config="$CODEX_HOME/config.toml"
case "$2" in
  get)
    [ "$4" = --json ] || exit 71
    if [ "$FIXTURE_CODEX_MODE" = disabled ]; then
      printf '{"name":"claude-self-reflect","enabled":false,"transport":{"type":"stdio","command":"/bin/echo"}}\n'
      exit
    fi
    if ! IFS= read -r command < "$CODEX_HOME/registered" 2>/dev/null; then
      echo "Error: No MCP server named 'claude-self-reflect' found." >&2
      exit 1
    fi
    if [ "$FIXTURE_CODEX_MODE" = broken ]; then
      echo 'Error: cannot read registration after add' >&2
      exit 1
    fi
    transport=stdio
    args='[]'
    case "$FIXTURE_CODEX_MODE" in
      bad-argv) args='["--version"]' ;;
      bad-type) transport=streamable_http ;;
      custom) args='["--serve","--db-path","/tmp/fixture-db"]' ;;
    esac
    printf '{"name":"claude-self-reflect","enabled":true,"transport":{"type":"%s","command":"%s","args":%s}}\n' "$transport" "$command" "$args"
    ;;
  add)
    [ "$4" = -- ] && [ "$#" = 5 ] || exit 72
    printf '%s\n' "$5" > "$CODEX_HOME/registered"
    printf '\n[mcp_servers.claude-self-reflect]\ncommand = "%s"\n' "$5" >> "$config"
    ;;
  *) exit 73 ;;
esac
"#;

const CLAUDE: &str = r#"#!/bin/sh
[ "$1" = mcp ] && [ "$2" = add ] && [ "$3" = claude-self-reflect ] || exit 74
case "$FIXTURE_CLAUDE_MODE" in
  ignores-add) exit 0 ;;
esac
if /usr/bin/grep -q claude-self-reflect "$HOME/.claude.json"; then
  echo 'MCP server already exists' >&2
  exit 1
fi
[ "$5" = -s ] && [ "$6" = user ] || exit 75
transport=stdio
args='[]'
case "$FIXTURE_CLAUDE_MODE" in
  bad-argv) args='["status"]' ;;
  bad-type) transport=http ;;
esac
printf '{"mcpServers":{"foreign":{"command":"/bin/echo"},"claude-self-reflect":{"type":"%s","command":"%s","args":%s,"env":{}}}}\n' "$transport" "$4" "$args" > "$HOME/.claude.json"
"#;

struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    bin: PathBuf,
    codex_home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = temp_home::tempdir().unwrap();
        let home = root.path().join("home");
        let bin = root.path().join("bin");
        let codex_home = root.path().join("effective-codex");
        for dir in [&home, &bin, &codex_home] {
            fs::create_dir(dir).unwrap();
        }
        if let Some(source) = std::env::var_os("CSR_TEST_SOLO_FASTEMBED_CACHE") {
            let target = temp_home::model_cache(&home).join("fastembed");
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            assert!(Command::new("/bin/cp")
                .arg("-RP")
                .arg(source)
                .arg(target)
                .status()
                .unwrap()
                .success());
        } else {
            temp_home::copy_embedding_cache(&home);
        }
        assert!(
            temp_home::model_cache(&home).join("fastembed").is_dir(),
            "prime the offline FastEmbed cache or set CSR_TEST_SOLO_FASTEMBED_CACHE"
        );
        let fixture = Self {
            _root: root,
            home,
            bin,
            codex_home,
        };
        fixture.stub(
            "launchctl",
            "#!/bin/sh\nprintf 'called' > \"$HOME/launchctl-called\"\nexit 76\n",
        );
        fixture.stub("security", "#!/bin/sh\nexit 1\n");
        fixture
    }

    fn stub(&self, name: &str, body: &str) {
        let path = self.bin.join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn command(&self, binary: &Path) -> Command {
        let mut command = Command::new(binary);
        command
            .current_dir(&self.home)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", &self.bin)
            .env("CODEX_HOME", &self.codex_home)
            .env("CSR_SECURITY_BIN", self.bin.join("security"))
            .env("CSR_NO_DAEMON", "1")
            .env("CSR_NO_TM_EXCLUDE", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_DREAMS_CONSENT", "no")
            .env("CSR_NO_BRIDGE", "1")
            .env("CSR_NO_AGY", "1")
            .env("HF_HUB_OFFLINE", "1")
            .env("HF_ENDPOINT", "http://127.0.0.1:1")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .stdin(Stdio::null());
        command
    }

    fn setup(&self, codex_mode: &str, claude_mode: &str, args: &[&str]) -> Output {
        self.command(Path::new(env!("CARGO_BIN_EXE_csr-engine")))
            .env("FIXTURE_CODEX_MODE", codex_mode)
            .env("FIXTURE_CLAUDE_MODE", claude_mode)
            .args(args)
            .output()
            .unwrap()
    }

    fn rollout(&self) -> PathBuf {
        let sessions = self.codex_home.join("sessions/2026/12/01");
        fs::create_dir_all(&sessions).unwrap();
        let path = sessions.join(format!("rollout-2026-12-01T00-00-00-{SESSION}.jsonl"));
        let rows = [
            json!({"type":"session_meta","payload":{"id":SESSION,"cwd":self.home,"timestamp":"2026-12-01T00:00:00Z"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":PROMPT}]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":ANSWER}]}}),
            json!({"type":"compacted","payload":{"message":SUMMARY,"replacement_history":[]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Continue after compaction."}]}}),
        ];
        let jsonl = rows
            .iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>();
        fs::write(&path, jsonl).unwrap();
        path
    }
}

fn read_result(output: Output, success: bool, expected: &[&str]) -> String {
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.success(), success, "{stderr}");
    for message in expected {
        assert!(stderr.contains(message), "missing {message:?} in {stderr}");
    }
    stderr
}

#[test]
#[ignore = "requires the offline FastEmbed model cache for real setup"]
fn confirmed_claude_keeps_exit_zero_but_headline_names_failed_agy() {
    let fixture = Fixture::new();
    fixture.stub("claude", CLAUDE);
    fs::create_dir_all(fixture.home.join(".gemini/antigravity-cli")).unwrap();
    let mcp = fixture.home.join(".gemini/config/mcp_config.json");
    fs::create_dir_all(mcp.parent().unwrap()).unwrap();
    fs::write(&mcp, "{invalid").unwrap();
    let result = fixture
        .command(Path::new(env!("CARGO_BIN_EXE_csr-engine")))
        .env_remove("CSR_NO_AGY")
        .env("CSR_AGY_BIN", "/usr/bin/false")
        .env("BROWSER", "/usr/bin/false")
        .args(["setup", "--no-companion"])
        .output()
        .unwrap();
    read_result(
        result,
        true,
        &["agy: MCP registration failed", "Setup Complete, except agy"],
    );
}

#[test]
#[ignore = "requires the offline FastEmbed model cache for real setup"]
fn confirmed_claude_keeps_exit_zero_but_headline_names_failed_codex() {
    let fixture = Fixture::new();
    fixture.stub("claude", CLAUDE);
    fixture.stub("codex", CODEX);
    let result = fixture.setup("broken", "", &["setup", "--no-companion"]);
    read_result(
        result,
        true,
        &["added, but not confirmed", "Setup Complete, except Codex"],
    );
}

async fn verify_original_turn(fixture: &Fixture, registered: &Path) {
    let mut command = fixture.command(registered);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"setup-solo-test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"csr_transcript","arguments":{"session":format!("codex:{SESSION}"),"view":"slice","turns":"1..2","json":true}}}),
    ];
    for request in requests {
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let Some(id) = request.get("id") else {
            continue;
        };
        let line = tokio::time::timeout(Duration::from_secs(15), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("registered server closed MCP stream");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(&reply["id"], id, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        if id == 2 {
            let tools = reply["result"]["tools"].as_array().unwrap();
            assert!(
                tools.iter().any(|tool| tool["name"] == "csr_transcript"),
                "{reply}"
            );
        }
        if id == 3 {
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            let view: Value = serde_json::from_str(text).unwrap();
            assert_eq!(view["source"], "mirror", "{view}");
            assert_eq!(view["truncated"], false, "{view}");
            let items = view["items"].as_array().unwrap();
            assert_eq!(items.len(), 2, "{view}");
            assert_eq!(items[0]["text"], PROMPT, "{view}");
            assert_eq!(items[1]["text"], ANSWER, "{view}");
            assert!(!text.contains(SUMMARY), "{view}");
        }
    }
    drop(input);
    let status = tokio::time::timeout(Duration::from_secs(15), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success(), "{status}");
}

#[tokio::test]
#[ignore = "requires the offline FastEmbed model cache for real setup"]
async fn plain_setup_verifies_hosts_and_reads_original_codex_turn_after_compaction() {
    let fixture = Fixture::new();
    let bin = Path::new(env!("CARGO_BIN_EXE_csr-engine"));
    let config = fixture.codex_home.join("config.toml");
    let hooks = fixture.codex_home.join("hooks.json");
    let claude_config = fixture.home.join(".claude.json");
    let foreign_claude = r#"{"mcpServers":{"foreign":{"command":"/bin/echo"}}}"#;
    fs::write(&config, FOREIGN).unwrap();
    let foreign_hooks =
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo foreign"}]}]}}"#;
    fs::write(&hooks, foreign_hooks).unwrap();
    fs::write(&claude_config, foreign_claude).unwrap();

    read_result(
        fixture.setup("", "", &["setup"]),
        false,
        &[
            "Claude Code: not installed",
            "Codex: not installed",
            "no MCP host verified",
            "MCP hosts confirmed: 0",
        ],
    );
    fixture.stub("codex", CODEX);
    let rollout = fixture.rollout();
    let solo = read_result(
        fixture.setup("", "", &["setup"]),
        true,
        &[
            "Setup Complete",
            "Claude Code: not installed",
            "Codex: registered",
            "1 changed files",
            "MCP hosts confirmed: 1",
            "review them in Codex using /hooks",
        ],
    );
    assert!(
        !solo.contains("Restart Claude Code") && !solo.contains("plugin install"),
        "{solo}"
    );
    let registered = fixture.codex_home.join("registered");
    let registered_binary = fs::read_to_string(&registered).unwrap();
    let mut installed_config = fs::read_to_string(&config).unwrap();
    assert!(installed_config.starts_with(FOREIGN));
    let path = registered_binary.trim_end();
    assert!(installed_config.contains(&format!("[mcp_servers.{SERVER}]\ncommand = \"{path}\"")));
    installed_config.push_str(
        "\n[mcp_servers.claude-self-reflect.tools.csr_transcript]\napproval_mode = 'prompt'\n",
    );
    fs::write(&config, &installed_config).unwrap();
    read_result(
        fixture.setup("", "", &["setup"]),
        true,
        &["Codex: already registered"],
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), installed_config);
    // This setup answered no to Dreams: only the person's own Stop hook is left.
    let foreign_stop =
        serde_json::from_str::<Value>(foreign_hooks).unwrap()["hooks"]["Stop"][0].clone();
    let decoded: Value = serde_json::from_str(&fs::read_to_string(&hooks).unwrap()).unwrap();
    assert_eq!(decoded["hooks"]["Stop"], json!([foreign_stop]));
    assert_eq!(
        decoded["hooks"]["PostToolUse"][0]["matcher"],
        "^apply_patch$"
    );
    assert!(
        decoded["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with("prompt-submit-memory")
    );
    assert!(!fixture.codex_home.join(".hook-trust").exists());
    assert!(!fixture.home.join(".codex").exists());
    assert!(!fixture.home.join(".claude/settings.json").exists());
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), foreign_claude);
    let log = fs::read_to_string(fixture.home.join("codex-argv")).unwrap();
    assert_eq!(
        log.lines()
            .filter(|line| line.starts_with("mcp add"))
            .count(),
        1
    );
    assert_eq!(
        log.lines()
            .filter(|line| *line == format!("mcp get {SERVER} --json"))
            .count(),
        3
    );

    read_result(
        fixture.setup("", "", &["setup", "--host-memory", "off"]),
        true,
        &["local memory off"],
    );
    read_result(
        fixture.setup("", "", &["setup"]),
        true,
        &["Codex: local memory off"],
    );
    assert!(!fs::read_to_string(&hooks)
        .unwrap()
        .contains("prompt-submit-memory"));
    read_result(
        fixture.setup("", "", &["setup", "--host-memory", "codex"]),
        true,
        &["waiting for your review in Codex (/hooks)"],
    );
    assert!(fs::read_to_string(&hooks)
        .unwrap()
        .contains("prompt-submit-memory"));

    let turned_on = fixture.setup("", "", &["setup", "--what-if", "codex", "on"]);
    assert!(turned_on.status.success(), "{turned_on:?}");
    let decoded: Value = serde_json::from_str(&fs::read_to_string(&hooks).unwrap()).unwrap();
    let stop = decoded["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(stop.len(), 2, "{decoded}");
    assert_eq!(stop[0], foreign_stop);
    assert!(stop[1]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with("stop-what-if"));

    let captured = fixture
        .command(bin)
        .args(["mirror", "agents"])
        .output()
        .unwrap();
    assert!(captured.status.success(), "{captured:?}");
    assert!(String::from_utf8_lossy(&captured.stdout).contains("Captured 1 agent transcripts"));
    fs::remove_file(&rollout).unwrap();
    let read_back = fixture
        .command(&fixture.bin.join("codex"))
        .args(["mcp", "get", SERVER, "--json"])
        .output()
        .unwrap();
    assert!(read_back.status.success(), "{read_back:?}");
    let entry: Value = serde_json::from_slice(&read_back.stdout).unwrap();
    let registered_command = entry["transport"]["command"].as_str().unwrap();
    assert_eq!(registered_command, path);
    verify_original_turn(&fixture, Path::new(registered_command)).await;

    read_result(
        fixture.setup("custom", "", &["setup"]),
        true,
        &["Codex: already registered"],
    );
    read_result(
        fixture.setup("bad-argv", "", &["setup"]),
        false,
        &[
            "configured arguments do not start the MCP server",
            "Setup Incomplete",
        ],
    );
    read_result(
        fixture.setup("bad-type", "", &["setup"]),
        false,
        &["existing entry left alone", "Setup Incomplete"],
    );
    read_result(
        fixture.setup("disabled", "", &["setup"]),
        false,
        &[
            "MCP server disabled in Codex config",
            "no MCP host verified",
        ],
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), installed_config);
    let opted_out = fixture
        .command(bin)
        .env("CSR_NO_CODEX_MCP", "1")
        .arg("setup")
        .output()
        .unwrap();
    read_result(
        opted_out,
        false,
        &["CSR_NO_CODEX_MCP is set", "no MCP host verified"],
    );
    fixture.stub("claude", CLAUDE);
    read_result(
        fixture.setup("", "ignores-add", &["setup", "--no-companion"]),
        false,
        &[
            "Claude Code MCP registration could not be confirmed",
            "Codex: already registered",
        ],
    );
    for mode in ["bad-argv", "bad-type"] {
        read_result(
            fixture.setup("", mode, &["setup", "--no-companion"]),
            false,
            &[
                "Claude Code MCP registration could not be confirmed",
                "Codex: already registered",
            ],
        );
        let invalid = fs::read_to_string(&claude_config).unwrap();
        read_result(
            fixture.setup("", "", &["setup", "--no-companion"]),
            false,
            &["Claude Code MCP registration is held by a foreign or customized entry"],
        );
        assert_eq!(fs::read_to_string(&claude_config).unwrap(), invalid);
        fs::write(&claude_config, foreign_claude).unwrap();
    }
    read_result(
        fixture.setup("", "", &["setup", "--no-companion"]),
        true,
        &[
            "Claude Code: registered via",
            "Codex: already registered",
            "Restart Claude Code",
            "MCP hosts confirmed: 2",
        ],
    );
    assert!(fixture.home.join(".claude/settings.json").is_file());
    let mixed_config = fs::read_to_string(&claude_config).unwrap();
    read_result(
        fixture.setup("disabled", "", &["setup", "--no-companion"]),
        true,
        &[
            "Claude Code: existing user registration confirmed",
            "MCP server disabled in Codex config",
        ],
    );
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), mixed_config);
    let disabled_claude = mixed_config.replace(r#""args":[],"#, r#""enabled":false,"args":[],"#);
    assert_ne!(disabled_claude, mixed_config);
    fs::write(&claude_config, &disabled_claude).unwrap();
    read_result(
        fixture.setup("", "", &["setup", "--no-companion"]),
        true,
        &[
            "Claude Code: MCP server disabled",
            "Codex: already registered",
        ],
    );
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), disabled_claude);
    fs::write(&claude_config, &mixed_config).unwrap();
    for mode in ["bad-argv", "bad-type"] {
        fs::remove_file(&registered).unwrap();
        fs::write(&config, FOREIGN).unwrap();
        read_result(
            fixture.setup(mode, "", &["setup", "--no-companion"]),
            true,
            &[
                "did not report an enabled stdio invocation",
                "Setup Complete, except Codex",
            ],
        );
    }
    fs::remove_file(registered).unwrap();
    fs::write(config, FOREIGN).unwrap();
    read_result(
        fixture.setup("broken", "", &["setup", "--no-companion"]),
        true,
        &[
            "Claude Code: existing user registration confirmed",
            "added, but not confirmed",
            "after the add failed",
            "Setup Complete, except Codex",
        ],
    );
    assert!(!fixture.home.join("launchctl-called").exists());
    assert!(!fixture.home.join("Library/LaunchAgents").exists());
}
