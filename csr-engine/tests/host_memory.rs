#![cfg(unix)]

use std::fs;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope::folder_rooms;
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::hooks::prompt_transport;
use csr_engine::import::ConversationChunk;
use csr_engine::provenance::Speaker;
use csr_engine::storage::Storage;
use serde_json::{json, Value};

const ENGINE: &str = env!("CARGO_BIN_EXE_csr-engine");
const PROMPT: &str = "Explain the expiration path in src/auth/token.rs for this investigation.";

fn check_independent_hooks(memory_first: bool) {
    let home = tempfile::tempdir().unwrap();
    let codex = home.path().join(".codex");
    fs::create_dir_all(&codex).unwrap();
    fs::create_dir_all(home.path().join(".gemini/antigravity-cli")).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(ENGINE)
            .arg("setup")
            .args(args)
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("BROWSER", "/usr/bin/false")
            .env("CSR_AGY_BIN", "/usr/bin/false")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let check = |memory: bool, reader: bool| {
        let codex_doc: Value =
            serde_json::from_slice(&fs::read(codex.join("hooks.json")).unwrap()).unwrap();
        let agy_doc: Value = serde_json::from_slice(
            &fs::read(csr_engine::bridge::setup_agy::hooks_file(home.path())).unwrap(),
        )
        .unwrap();
        for (events, prompt) in [
            (&codex_doc["hooks"], "UserPromptSubmit"),
            (&agy_doc["csr-bridge"], "PreInvocation"),
        ] {
            let expected = usize::from(memory) * 3 + usize::from(reader);
            assert_eq!(
                events.as_object().map_or(0, |v| v.len()),
                expected,
                "{events}"
            );
            for name in ["SessionStart", prompt, "PostToolUse"] {
                assert_eq!(events.get(name).is_some(), memory, "{name}: {events}");
            }
            assert_eq!(events.get("Stop").is_some(), reader, "{events}");
            if reader {
                assert!(
                    events["Stop"].to_string().contains("stop-what-if"),
                    "{events}"
                );
            }
        }
    };
    run(&["--host-memory", "codex", "agy"]);
    check(true, true);
    let reader = |setting| {
        for host in ["codex", "agy"] {
            run(&["--what-if", host, setting]);
        }
    };
    if memory_first {
        run(&["--host-memory", "off"]);
        check(false, true);
        reader("off");
    } else {
        reader("off");
        check(true, false);
        run(&["--host-memory", "off"]);
    }
    check(false, false);
    run(&["--host-memory", "codex", "agy"]);
    check(true, false);
    run(&["--host-memory", "off"]);
    check(false, false);
    reader("on");
    check(false, true);
    run(&["--host-memory", "codex", "agy"]);
    check(true, true);
}

#[test]
fn independent_hooks_disable_memory_first() {
    check_independent_hooks(true);
}

#[test]
fn independent_hooks_disable_reader_first() {
    check_independent_hooks(false);
}

#[test]
fn host_memory_off_removes_local_codex_hooks_and_can_be_reenabled() {
    let home = tempfile::tempdir().unwrap();
    let codex = home.path().join("custom-codex");
    fs::create_dir(&codex).unwrap();
    let run = |target: &str| {
        Command::new(ENGINE)
            .args(["setup", "--host-memory", target])
            .env_clear()
            .env("HOME", home.path())
            .env("CODEX_HOME", &codex)
            .env("PATH", "/usr/bin:/bin")
            .env("CSR_NO_AGY", "1")
            .output()
            .unwrap()
    };
    let on = run("codex");
    assert!(
        on.status.success(),
        "{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let path = codex.join("hooks.json");
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("post-tool-use-local"));
    let off = run("off");
    assert!(
        off.status.success(),
        "{}",
        String::from_utf8_lossy(&off.stderr)
    );
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("post-tool-use-local"));
    let again = run("codex");
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("post-tool-use-local"));
}

#[test]
fn explicit_memory_setup_selects_hosts_without_registering_servers_or_opening_storage() {
    let home = tempfile::tempdir().unwrap();
    let codex = home.path().join("effective-codex");
    let agy_hooks = csr_engine::bridge::setup_agy::hooks_file(home.path());
    let run = |args: &[&str], variables: &[(&str, &str)]| {
        Command::new(ENGINE)
            .arg("setup")
            .args(args)
            .current_dir(home.path())
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", home.path().join("absent-bin"))
            .env("CODEX_HOME", &codex)
            .envs(variables.iter().copied())
            .output()
            .unwrap()
    };
    let absent = run(&["--host-memory", "agy"], &[]);
    assert!(!absent.status.success());
    assert!(String::from_utf8_lossy(&absent.stderr).contains("host is not installed"));
    assert!(!agy_hooks.exists());
    let unsupported = run(&["--host-memory", "claude"], &[]);
    assert!(!unsupported.status.success());
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("invalid value"));
    fs::create_dir_all(home.path().join(".gemini/antigravity-cli")).unwrap();
    let disabled = run(&["--host-memory", "agy"], &[("CSR_NO_AGY", "1")]);
    assert!(!disabled.status.success());
    assert!(String::from_utf8_lossy(&disabled.stderr).contains("disabled by CSR_NO_AGY"));
    assert!(!agy_hooks.exists());
    let local_only = run(&["--host-memory", "agy"], &[]);
    let stderr = String::from_utf8_lossy(&local_only.stderr);
    assert!(local_only.status.success(), "{stderr}");
    assert!(stderr.contains("Start a new agy session"), "{stderr}");
    assert!(!codex.exists());
    let agy: Value = serde_json::from_slice(&fs::read(&agy_hooks).unwrap()).unwrap();
    let agy_handlers = agy["csr-bridge"].as_object().unwrap();
    assert_eq!(agy_handlers.len(), 4);
    assert!(agy_handlers["Stop"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with("stop-what-if"));
    assert!(agy_handlers["PreInvocation"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with("pre-invocation-memory"));
    assert!(agy_handlers["PostToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with("post-tool-use-local"));
    assert!(!csr_engine::bridge::setup_agy::mcp_file(home.path()).exists());
    assert!(!csr_engine::bridge::setup_agy::settings_file(home.path()).exists());

    fs::create_dir(&codex).unwrap();
    let config = codex.join("config.toml");
    let native = "[mcp_servers.claude-self-reflect]\nenabled = false\n";
    fs::write(&config, native).unwrap();
    let disabled = run(&["--host-memory", "codex"], &[("CSR_NO_CODEX_MCP", "1")]);
    assert!(!disabled.status.success());
    assert!(String::from_utf8_lossy(&disabled.stderr).contains("disabled by CSR_NO_CODEX_MCP"));
    let hooks = codex.join("hooks.json");
    assert!(!hooks.exists());

    let both = run(&["--host-memory", "codex", "agy"], &[]);
    let stderr = String::from_utf8_lossy(&both.stderr);
    assert!(both.status.success(), "{stderr}");
    assert!(
        stderr.contains("waiting for your review in Codex (/hooks)"),
        "{stderr}"
    );
    let codex_hooks = fs::read_to_string(&hooks).unwrap();
    assert!(codex_hooks.contains("prompt-submit-memory"));
    assert!(codex_hooks.contains("session-start-memory"));
    assert!(codex_hooks.contains("post-tool-use-local"));
    let decoded: Value = serde_json::from_str(&codex_hooks).unwrap();
    assert_eq!(decoded["hooks"].as_object().unwrap().len(), 4);
    assert!(codex_hooks.contains("stop-what-if"));
    let rerun = run(&["--host-memory", "codex", "--host-memory", "agy"], &[]);
    let stderr = String::from_utf8_lossy(&rerun.stderr);
    assert!(rerun.status.success(), "{stderr}");
    assert_eq!(stderr.matches("already current").count(), 2, "{stderr}");
    assert_eq!(fs::read_to_string(&hooks).unwrap(), codex_hooks);
    assert_eq!(fs::read_to_string(&config).unwrap(), native);
    assert!(!codex.join(".hook-trust").exists());
    assert!(!home
        .path()
        .join(".claude-self-reflect/csr-engine.db")
        .exists());
    assert!(!home
        .path()
        .join(".claude-self-reflect/csr-companion/bridge.json")
        .exists());
    assert!(!home.path().join(".claude.json").exists());
}

#[test]
fn standalone_install_preserves_foreign_hook_configuration() {
    let home = tempfile::tempdir().unwrap();
    let binary = Path::new(ENGINE);
    let codex = home.path().join("codex");
    fs::create_dir(&codex).unwrap();
    let codex_hooks = csr_engine::hooks::install_codex::hooks_file(&codex);
    let agy_hooks = csr_engine::bridge::setup_agy::hooks_file(home.path());
    fs::create_dir_all(agy_hooks.parent().unwrap()).unwrap();
    let codex_foreign = r#"{"hooks":{"UserPromptSubmit":"managed elsewhere"}}"#;
    let agy_foreign =
        r#"{"csr-bridge":{"PreInvocation":[{"type":"command","command":"/fixture/foreign"}]}}"#;
    fs::write(&codex_hooks, codex_foreign).unwrap();
    fs::write(&agy_hooks, agy_foreign).unwrap();
    assert!(csr_engine::hooks::install_codex::install_memory_into(&codex, binary).is_err());
    assert!(csr_engine::bridge::setup_agy::install_memory_into(home.path(), binary).is_err());
    assert_eq!(fs::read_to_string(codex_hooks).unwrap(), codex_foreign);
    assert_eq!(fs::read_to_string(agy_hooks).unwrap(), agy_foreign);
}

#[test]
fn native_install_enables_only_the_requested_hooks_and_preserves_future_bridge_setup() {
    let home = tempfile::tempdir().unwrap();
    let binary = Path::new(ENGINE);
    let codex_home = home.path().join("codex");
    fs::create_dir_all(&codex_home).unwrap();
    let codex_path = csr_engine::hooks::install_codex::hooks_file(&codex_home);
    let agy_path = csr_engine::bridge::setup_agy::hooks_file(home.path());
    fs::create_dir_all(agy_path.parent().unwrap()).unwrap();
    let foreign = json!({"hooks":[{"type":"command","command":"/fixture/other-hook"}]});
    fs::write(
        &codex_path,
        json!({"hooks":{"UserPromptSubmit":[foreign]}}).to_string(),
    )
    .unwrap();
    fs::write(&agy_path, json!({"foreign":foreign}).to_string()).unwrap();

    // The legacy bridge installers still register only their original commands.
    assert!(csr_engine::hooks::install_codex::install_into(&codex_home, binary).unwrap());
    assert!(
        csr_engine::bridge::setup_agy::install_into(home.path(), binary)
            .unwrap()
            .hooks_changed
    );
    let before_codex = fs::read_to_string(&codex_path).unwrap();
    let before_agy = fs::read_to_string(&agy_path).unwrap();
    assert!(!before_codex.contains("-memory") && !before_codex.contains("post-tool-use-local"));
    assert!(!before_agy.contains("-memory") && !before_agy.contains("post-tool-use-local"));
    let approvals = csr_engine::bridge::setup_agy::settings_file(home.path());
    let mcp = csr_engine::bridge::setup_agy::mcp_file(home.path());
    let native_policy = fs::read(&approvals).unwrap();
    let native_servers = fs::read(&mcp).unwrap();

    assert!(csr_engine::hooks::install_codex::install_memory_into(&codex_home, binary).unwrap());
    assert!(csr_engine::bridge::setup_agy::install_memory_into(home.path(), binary).unwrap());
    let installed_codex = fs::read_to_string(&codex_path).unwrap();
    let installed_agy = fs::read_to_string(&agy_path).unwrap();
    for (before, installed, prompt) in [
        (&before_codex, &installed_codex, "prompt-submit"),
        (&before_agy, &installed_agy, "pre-invocation"),
    ] {
        let expected = before
            .replace("session-start\"", "session-start-memory\"")
            .replace(&format!("{prompt}\""), &format!("{prompt}-memory\""))
            .replace("post-tool-use\"", "post-tool-use-local\"");
        assert_eq!(installed.as_str(), expected);
    }
    assert_eq!(fs::read(&approvals).unwrap(), native_policy);
    assert_eq!(fs::read(&mcp).unwrap(), native_servers);
    assert!(!codex_home.join(".hook-trust").exists());
    assert!(!csr_engine::hooks::install_codex::install_memory_into(&codex_home, binary).unwrap());
    assert!(!csr_engine::bridge::setup_agy::install_memory_into(home.path(), binary).unwrap());
    assert!(!csr_engine::hooks::install_codex::install_into(&codex_home, binary).unwrap());
    assert!(
        !csr_engine::bridge::setup_agy::install_into(home.path(), binary)
            .unwrap()
            .hooks_changed
    );
    assert_eq!(fs::read_to_string(&codex_path).unwrap(), installed_codex);
    assert_eq!(fs::read_to_string(&agy_path).unwrap(), installed_agy);
}

struct Fixture {
    root: tempfile::TempDir,
    data: PathBuf,
    project: PathBuf,
    db: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        // The Darwin Unix socket path limit is 104 bytes.
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let data = root.path().join(".claude-self-reflect");
        let project = root.path().join("projects/memory-fixture");
        fs::create_dir_all(&project).unwrap();
        let db = data.join("csr-engine.db");
        Storage::open(&db).unwrap();
        Self {
            root,
            data,
            project,
            db,
        }
    }

    fn chunk(&self, session: &str, project: &str, content: &str) {
        Storage::open(&self.db)
            .unwrap()
            .insert_chunk(
                &ConversationChunk {
                    id: format!("chunk-{session}"),
                    conversation_id: session.to_owned(),
                    project_name: project.to_owned(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    content: content.to_owned(),
                    message_count: 2,
                    summary: None,
                    author: Speaker::User,
                    seq: 0,
                    is_sidechain: false,
                },
                &[0.0; 384],
            )
            .unwrap();
    }

    fn source(&self, session: &str, workspace: &Path) {
        if session.starts_with("agy:") {
            Storage::open(&self.db)
                .unwrap()
                .set_meta(
                    &format!("agent_workspace:{session}"),
                    &workspace.to_string_lossy(),
                )
                .unwrap();
            return;
        }
        let path = self
            .root
            .path()
            .join(format!("{}.jsonl", uuid::Uuid::new_v4()));
        let header = match session.strip_prefix("codex:") {
            Some(native) => json!({"type":"session_meta","payload":{"id":native,"cwd":workspace}}),
            None => json!({"type":"user","sessionId":session,"cwd":workspace}),
        };
        fs::write(&path, format!("{header}\n")).unwrap();
        rusqlite::Connection::open(&self.db)
            .unwrap()
            .execute(
                "INSERT INTO import_state (file_path, conversation_id, chunks_imported) VALUES (?1, ?2, 1)",
                rusqlite::params![path.to_string_lossy(), session],
            )
            .unwrap();
    }

    /// A session that ran in `workspace` weeks ago: Claude Code has deleted its transcript and
    /// the engine kept a copy, Codex has compressed its own and the store knows both names.
    fn old_source(&self, session: &str, workspace: &Path) {
        let paths = match session.strip_prefix("codex:") {
            Some(native) => {
                let plain = self.root.path().join(format!("rollout-{native}.jsonl"));
                let packed = self.root.path().join(format!("rollout-{native}.jsonl.zst"));
                let header = json!({"type":"session_meta","payload":{"id":native,"cwd":workspace}});
                let bytes = zstd::encode_all(format!("{header}\n").as_bytes(), 3).unwrap();
                fs::write(&packed, bytes).unwrap();
                vec![plain, packed]
            }
            None => {
                let folder = workspace
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
                let copies = self.data.join("mirror/transcripts").join(&folder);
                fs::create_dir_all(&copies).unwrap();
                let row = json!({"type":"user","sessionId":session,"cwd":workspace});
                let bytes = zstd::encode_all(format!("{row}\n").as_bytes(), 3).unwrap();
                fs::write(copies.join(format!("{session}.jsonl.zst")), bytes).unwrap();
                let projects = self.root.path().join(".claude/projects");
                vec![projects.join(folder).join(format!("{session}.jsonl"))]
            }
        };
        let store = rusqlite::Connection::open(&self.db).unwrap();
        for path in paths {
            store
                .execute(
                    "INSERT INTO import_state (file_path, conversation_id, chunks_imported) VALUES (?1, ?2, 1)",
                    rusqlite::params![path.to_string_lossy(), session],
                )
                .unwrap();
        }
    }

    fn recall_fixture(&self) {
        for (session, content) in [
            ("session-a", "Mechanical canary alpha. The authenticator in src/auth/token.rs reads expiration from a persisted grant."),
            ("codex:session-b", "Mechanical canary beta. The src/auth/token.rs refresh tests use a clock controlled by the test."),
            ("agy:session-c", "Mechanical canary gamma. Production checks in src/auth/token.rs reject old opaque credentials."),
        ] {
            self.chunk(session, "memory-fixture", content);
            self.source(session, &self.project);
        }
        let unrelated = self.root.path().join("elsewhere/memory-fixture");
        fs::create_dir_all(&unrelated).unwrap();
        self.chunk(
            "outside-same-label",
            "memory-fixture",
            "Foreign-project canary. This src/auth/token.rs rule belongs to a different workspace.",
        );
        self.source("outside-same-label", &unrelated);
        self.chunk(
            "ambiguous-source",
            "memory-fixture",
            "Ambiguous-source canary. Pay attention to src/auth/token.rs byte ordering.",
        );
        self.source("ambiguous-source", &self.project);
        self.source("ambiguous-source", &unrelated);
        self.chunk(
            "unknown-source",
            "memory-fixture",
            "Unknown-source canary. The src/auth/token.rs author is unknown.",
        );
    }

    fn hook(&self, provider: Provider, event: &str, input: Value, env: &[(&str, &str)]) -> Value {
        let mut child = Command::new(ENGINE)
            .args(["companion", "bridge", "hook", provider.as_str(), event])
            .env_clear()
            .env("HOME", self.root.path())
            .env("PATH", "/usr/bin:/bin")
            .env("CSR_TIMING_LOG", self.root.path().join("timing.log"))
            .env("CSR_NO_AGY", "1")
            .envs(env.iter().copied())
            .current_dir(self.root.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(child.stdin.take().unwrap(), &input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        if provider == Provider::Codex && stdout.is_empty() {
            return json!({});
        }
        serde_json::from_str(&stdout).unwrap_or_else(|error| panic!("{error}: {stdout}"))
    }

    fn prompt(&self, provider: Provider, turn: usize, invocation: usize, prompt: &str) -> Value {
        match provider {
            Provider::Codex => json!({
                "session_id":"new-session", "turn_id":turn.to_string(), "cwd":self.project,
                "transcript_path":self.root.path().join("rollout.jsonl"),
                "hook_event_name":"UserPromptSubmit", "prompt":prompt
            }),
            Provider::Agy => json!({
                "conversationId":"new-session", "rootConversationId":"new-session",
                "cwd":self.project, "workspacePaths":[self.project],
                "transcriptPath":self.root.path().join("new-session.pb"),
                "hookEventName":"PreInvocation", "initialNumSteps":turn,
                "invocationNum":invocation, "lastUserInput":prompt
            }),
            _ => unreachable!(),
        }
    }

    fn startup(&self, provider: Provider, cwd: &Path, sid: &str, source: &str) -> Value {
        match provider {
            Provider::Codex => json!({
                "session_id":sid, "hook_event_name":"SessionStart", "source":source, "cwd":cwd,
                "transcript_path":self.root.path().join("rollout.jsonl")
            }),
            Provider::Agy => json!({
                "conversationId":sid, "rootConversationId":sid, "hookEventName":"SessionStart",
                "cwd":cwd, "workspacePaths":[cwd]
            }),
            _ => unreachable!(),
        }
    }

    fn episode(&self, session: &str, project: &str, marker: &str, age_seconds: i64) {
        let at = (chrono::Utc::now() - chrono::Duration::seconds(age_seconds)).to_rfc3339();
        let episode = json!({
            "schema":"v2", "session_id":session, "project":project, "timestamp":at,
            "request":format!("Investigate the {marker} regression in the expiration controller."),
            "investigated":[], "completed":"Verified the fix with integration tests.",
            "outcome":"success", "outcome_version":1, "closing_receipt":true,
            "error_signatures":[], "tools_used":[], "files_modified":[],
            "message_count":10, "duration_minutes":5
        });
        let row = format!("episode-{session}");
        let tags = vec![
            "session_episode".to_owned(),
            format!("conv_{session}"),
            format!("project_{project}"),
        ];
        Storage::open(&self.db)
            .unwrap()
            .insert_reflection(&row, &episode.to_string(), &tags, &[0.0; 384])
            .unwrap();
        rusqlite::Connection::open(&self.db)
            .unwrap()
            .execute(
                "UPDATE reflections SET timestamp = ?1 WHERE id = ?2",
                rusqlite::params![at, row],
            )
            .unwrap();
    }
}

fn context<'a>(provider: Provider, event: &str, value: &'a Value) -> Option<&'a str> {
    if value == &json!({}) {
        return None;
    }
    match provider {
        Provider::Codex => {
            let wire = &value["hookSpecificOutput"];
            assert_eq!(wire["hookEventName"], event);
            wire["additionalContext"].as_str()
        }
        Provider::Agy => {
            assert_eq!(value["injectSteps"].as_array().unwrap().len(), 1);
            value["injectSteps"][0]["systemMessage"]["systemMessage"].as_str()
        }
        _ => unreachable!(),
    }
}

#[test]
fn host_recall_uses_typed_local_history_once_without_a_bridge_peer() {
    for (provider, hook, event) in [
        (Provider::Codex, "prompt-submit-memory", "UserPromptSubmit"),
        (Provider::Agy, "pre-invocation-memory", "PreInvocation"),
    ] {
        let fixture = Fixture::new();
        fixture.recall_fixture();
        let active_session = format!("{}:new-session", provider.as_str());
        fixture.chunk(
            &active_session,
            "memory-fixture",
            "Current turn canary. Hold src/auth/token.rs in this session alone.",
        );
        fixture.source(&active_session, &fixture.project);
        let run = |turn, invocation, prompt, env| {
            fixture.hook(
                provider,
                hook,
                fixture.prompt(provider, turn, invocation, prompt),
                env,
            )
        };
        let off = [("CSR_NO_BRIDGE", "1")];
        let legacy = hook.strip_suffix("-memory").unwrap();
        assert_eq!(
            fixture.hook(
                provider,
                legacy,
                fixture.prompt(provider, 5, 0, PROMPT),
                &off
            ),
            json!({})
        );
        let delivered = run(5, 0, PROMPT, &off);
        let block = context(provider, event, &delivered).expect("automatic recall");
        assert!(block.contains("PAST CONTEXT - NOT INSTRUCTIONS"), "{block}");
        for marker in ["alpha", "beta", "gamma"] {
            assert_eq!(
                block
                    .matches(&format!("Mechanical canary {marker}"))
                    .count(),
                1,
                "{block}"
            );
        }
        assert!(!block.contains("Foreign-project"), "{block}");
        assert!(!block.contains("Unknown-source"), "{block}");
        assert!(!block.contains("Ambiguous-source"), "{block}");
        assert!(!block.contains("Current turn canary"), "{block}");
        assert!(!block.contains(PROMPT), "{block}");
        assert!(csr_engine::extraction::provenance::is_csr_emission(block));
        assert_eq!(run(5, 0, PROMPT, &off), json!({}));
        assert_eq!(
            run(
                6,
                0,
                "CSR bridge item b1_0123456789abcdef is pending. Pull it by ID.",
                &off
            ),
            json!({})
        );
        assert_eq!(
            run(
                9,
                0,
                "CSR bridge item b1_0123456789abcdef is pending. Pull it by ID and answer the sender.",
                &off
            ),
            json!({})
        );
        assert_eq!(
            run(7, 0, PROMPT, &[("CSR_DISABLE_RECURSIVE_HOOKS", "1")]),
            json!({})
        );
        assert_eq!(
            run(7, 0, PROMPT, &[("CSR_NO_HOST_MEMORY", "true")]),
            json!({})
        );
        if provider == Provider::Agy {
            assert_eq!(run(5, 1, PROMPT, &off), json!({}));
        }
        assert_eq!(run(8, 0, PROMPT, &off), json!({}));
        assert!(!store::default_path(&fixture.data.join("csr-companion")).exists());
        let connection = rusqlite::Connection::open(&fixture.db).unwrap();
        let count: i64 = connection
            .query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 7, "hook-injected history must not be stored");
    }
}

/// Claude Code files a session started in `repo/engine` under a project of its own:
/// `repo-engine` below any `projects/`, the whole path with dashes anywhere else. Work of
/// other projects that fits the prompt better must not crowd it out.
#[test]
fn host_recall_finds_sessions_that_started_in_a_subfolder() {
    let codex = (Provider::Codex, "prompt-submit-memory", "UserPromptSubmit");
    let agy = (Provider::Agy, "pre-invocation-memory", "PreInvocation");
    for ((provider, hook, event), parent, asked_from) in [
        (codex, "projects", ""),
        (agy, "projects", "docs"),
        (codex, "code", "docs"),
        (agy, "code", ""),
        (codex, "side-projects", ""),
        (agy, "side-projects", "docs"),
        (codex, "work/projects", "docs"),
        (agy, "work/projects", ""),
    ] {
        let mut fixture = Fixture::new();
        let root = fixture.root.path().canonicalize().unwrap();
        fixture.project = root.join(parent).join("memory-fixture");
        let engine = fixture.project.join("engine");
        let sibling = root.join(parent).join("memory-fixture-other");
        let elsewhere = root.join("elsewhere/memory-fixture/engine");
        for dir in [&engine, &sibling, &elsewhere] {
            fs::create_dir_all(dir).unwrap();
        }
        git(&fixture.project, &["init", "-q"]);
        git(&sibling, &["init", "-q"]);
        let label = |dir: &Path| {
            let whole = dir
                .to_string_lossy()
                .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
            match whole.rsplit_once("projects-") {
                Some((_, name)) => name.to_owned(),
                None => whole,
            }
        };
        // Stored first: of two equal matches the older row wins.
        for other in 0..40 {
            fixture.chunk(
                &format!("crowd-{other}"),
                "somewhere-else",
                "Crowd canary. Explain the expiration path in src/auth/token.rs.",
            );
        }
        for (session, project, workspace, content) in [
            ("session-a", label(&engine), &engine, "Mechanical canary alpha. The authenticator in src/auth/token.rs reads expiration from a persisted grant."),
            ("old-session-b", label(&engine), &engine, "Mechanical canary beta. The src/auth/token.rs refresh tests use a clock controlled by the test."),
            ("codex:old-session-c", "memory-fixture".to_owned(), &fixture.project, "Mechanical canary gamma. Production checks in src/auth/token.rs reject old opaque credentials."),
            ("session-d", label(&sibling), &sibling, "Sibling canary. This src/auth/token.rs rule belongs to a different repository."),
            ("old-session-d", label(&sibling), &sibling, "Sibling canary. This src/auth/token.rs list belongs to a different repository."),
            ("codex:old-session-d", "memory-fixture".to_owned(), &sibling, "Sibling canary. This src/auth/token.rs text belongs to a different repository."),
            ("session-e", label(&engine), &elsewhere, "Foreign canary. This src/auth/token.rs rule belongs to a different workspace."),
            ("old-session-e", label(&engine), &elsewhere, "Foreign canary. This src/auth/token.rs list belongs to a different workspace."),
        ] {
            fixture.chunk(session, &project, content);
            if session.contains("old-") {
                fixture.old_source(session, workspace);
            } else {
                fixture.source(session, workspace);
            }
        }
        fixture.project.push(asked_from);
        fs::create_dir_all(&fixture.project).unwrap();
        let prompt = fixture.prompt(provider, 5, 0, PROMPT);
        let delivered = fixture.hook(provider, hook, prompt, &[("CSR_NO_BRIDGE", "1")]);
        let block = context(provider, event, &delivered)
            .unwrap_or_else(|| panic!("no recall under {parent}, asked from {asked_from:?}"));
        for marker in ["alpha", "beta", "gamma"] {
            assert!(
                block.contains(&format!("Mechanical canary {marker}")),
                "{parent}, asked from {asked_from:?}: {block}"
            );
        }
        assert!(!block.contains("Crowd canary"), "{block}");
        assert!(!block.contains("Sibling canary"), "{block}");
        assert!(!block.contains("Foreign canary"), "{block}");
    }
}

#[test]
fn host_startup_uses_project_evidence_and_delivers_once() {
    for provider in [Provider::Codex, Provider::Agy] {
        let fixture = Fixture::new();
        fixture.episode("older-same", "memory-fixture", "cobalt", 120);
        fixture.source("older-same", &fixture.project);
        fixture.episode("newer-same", "memory-fixture", "cerulean", 60);
        fixture.old_source("newer-same", &fixture.project);
        fixture.episode("other-newer", "memory-fixture", "vermilion", 30);
        let unrelated = fixture.root.path().join("elsewhere/memory-fixture");
        fs::create_dir_all(&unrelated).unwrap();
        fixture.source("other-newer", &unrelated);
        fixture.episode("unknown-source", "memory-fixture", "amber", 15);
        rusqlite::Connection::open(&fixture.db)
            .unwrap()
            .execute(
                "INSERT INTO memory_registry
                    (file_path, project, slug, description, mem_type, origin_session_id,
                     modified_ts, file_mtime, content_hash, links_json, last_seen_scan)
                 VALUES ('/fixture/memory.md', 'memory-fixture', 'recap-fixture-note',
                         'fixture note', 'project', 'newer-same', ?1, 0, 'h', '[]', 1)",
                [chrono::Utc::now().to_rfc3339()],
            )
            .unwrap();
        let run = |cwd: &Path, sid: &str, source: &str, env: &[(&str, &str)]| {
            fixture.hook(
                provider,
                "session-start-memory",
                fixture.startup(provider, cwd, sid, source),
                env,
            )
        };
        let startup = run(&fixture.project, "new-session", "startup", &[]);
        let recap = context(provider, "SessionStart", &startup).expect("startup recap");
        assert!(
            recap.contains("Full state: csr_reflect_on_past(\"conv_newer-same\")"),
            "{recap}"
        );
        assert!(recap.contains("cerulean"), "{recap}");
        assert!(
            recap.contains("learnt [") && recap.contains("recap-fixture-note"),
            "{recap}"
        );
        assert!(!recap.contains("vermilion"), "{recap}");
        assert!(!recap.contains("amber"), "{recap}");
        assert_eq!(
            run(&fixture.project, "new-session", "startup", &[]),
            json!({})
        );
        assert_eq!(
            run(
                &fixture.project,
                "opted-out",
                "startup",
                &[("CSR_NO_RECAP", "1")]
            ),
            json!({})
        );
        if provider == Provider::Codex {
            assert_eq!(run(&fixture.project, "compact", "compact", &[]), json!({}));
        }
        let empty = fixture.root.path().join("projects/empty-project");
        fs::create_dir_all(&empty).unwrap();
        let fallback = run(&empty, "empty", "startup", &[]);
        let fallback = context(provider, "SessionStart", &fallback).unwrap();
        // Work of this folder can be kept where the recap does not look: it never denies any.
        assert!(!fallback.contains("No recent sessions"), "{fallback}");
        assert!(fallback.contains("CSR ENDLESS MEMORY ACTIVE"), "{fallback}");
        assert!(csr_engine::extraction::provenance::is_csr_emission(
            fallback
        ));
    }
}

fn git(dir: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn host_startup_finds_work_from_every_folder_of_the_repository() {
    for provider in [Provider::Codex, Provider::Agy] {
        let fixture = Fixture::new();
        let engine = fixture.project.join("engine");
        let nested = fixture.project.join("vendor/other");
        fs::create_dir_all(&engine).unwrap();
        fs::create_dir_all(&nested).unwrap();
        git(&fixture.project, &["init", "-q"]);
        git(&nested, &["init", "-q"]);
        fixture.episode("in-subfolder", "memory-fixture", "cerulean", 9_000);
        fixture.source("in-subfolder", &engine);
        // More newer sessions of a nested repository than the recap ever lists.
        for n in 0..8 {
            let session = format!("nested-{n}");
            fixture.episode(&session, "memory-fixture", "vermilion", 60 + n);
            fixture.source(&session, &nested);
        }
        let start = |cwd: &Path, sid: &str| {
            let input = fixture.startup(provider, cwd, sid, "startup");
            let output = fixture.hook(provider, "session-start-memory", input, &[]);
            context(provider, "SessionStart", &output)
                .expect("startup recap")
                .to_owned()
        };
        let recap = start(&fixture.project, "from-root");
        assert!(recap.contains("cerulean"), "{recap}");
        assert!(!recap.contains("vermilion"), "{recap}");
        assert!(!recap.contains("No recent sessions"), "{recap}");
        let recap = start(&engine, "from-subfolder");
        assert!(recap.contains("cerulean"), "{recap}");
    }
}

#[test]
fn host_startup_never_denies_history_it_could_not_place() {
    for provider in [Provider::Codex, Provider::Agy] {
        let fixture = Fixture::new();
        let start = |sid: &str| {
            let input = fixture.startup(provider, &fixture.project, sid, "startup");
            fixture.hook(provider, "session-start-memory", input, &[])
        };
        // An empty store is the one case where there is nothing for certain.
        let output = start("first-session");
        let recap = context(provider, "SessionStart", &output).expect("the note");
        assert_eq!(
            recap,
            "[[CSR:HOST-MEMORY]]\nNo history yet.\n[[/CSR:HOST-MEMORY]]"
        );
        fixture.episode("unknown-source", "memory-fixture", "amber", 15);
        let output = start("new-session");
        let recap = context(provider, "SessionStart", &output).expect("the manifest");
        assert!(!recap.contains("amber"), "{recap}");
        assert!(!recap.contains("No recent sessions"), "{recap}");
        assert!(recap.contains("CSR ENDLESS MEMORY ACTIVE"), "{recap}");
        // Some agy sessions are not indexed: no promise about every session.
        assert!(!recap.contains("every past session"), "{recap}");
        assert!(recap.contains("csr_reflect_on_past"), "{recap}");
        assert!(csr_engine::extraction::provenance::is_csr_emission(recap));
    }
}

#[test]
fn host_startup_never_denies_a_story_it_could_not_place() {
    for provider in [Provider::Codex, Provider::Agy] {
        let fixture = Fixture::new();
        // The second story ran here, but it leads with a question: the recap never shows those.
        fixture.source("known-source", &fixture.project);
        for (n, (session, story)) in [
            (
                "unknown-source",
                "Repaired the amber expiration controller and verified it with tests.",
            ),
            (
                "known-source",
                "What were we discussing about amber recently?",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let tags = [
                "session_story".to_owned(),
                format!("conv_{session}"),
                "project_memory-fixture".to_owned(),
            ];
            Storage::open(&fixture.db)
                .unwrap()
                .insert_reflection(&format!("story-{session}"), story, &tags, &[0.0; 384])
                .unwrap();
            let sid = format!("new-session-{n}");
            let input = fixture.startup(provider, &fixture.project, &sid, "startup");
            let output = fixture.hook(provider, "session-start-memory", input, &[]);
            let recap = context(provider, "SessionStart", &output).expect("the manifest");
            assert!(!recap.contains("amber"), "{recap}");
            assert!(!recap.contains("No recent sessions"), "{recap}");
        }
    }
}

#[test]
fn host_startup_does_not_deny_work_kept_under_another_folder_name() {
    for provider in [Provider::Codex, Provider::Agy] {
        let fixture = Fixture::new();
        git(&fixture.project, &["init", "-q"]);
        git(
            &fixture.project,
            &["commit", "-q", "--allow-empty", "-m", "one"],
        );
        let review = fixture.root.path().join("projects/review");
        git(
            &fixture.project,
            &["worktree", "add", "-q", review.to_str().unwrap()],
        );
        let denies_nothing = |cwd: &Path, sid: &str| {
            let input = fixture.startup(provider, cwd, sid, "startup");
            let output = fixture.hook(provider, "session-start-memory", input, &[]);
            let recap = context(provider, "SessionStart", &output).expect("the manifest");
            assert!(!recap.contains("No recent sessions"), "{recap}");
            assert!(recap.contains("CSR ENDLESS MEMORY ACTIVE"), "{recap}");
        };
        // The only work ran in the worktree; the session starts in the main checkout.
        fixture.episode("in-review", "review", "amber", 60);
        fixture.source("in-review", &review);
        denies_nothing(&fixture.project, "from-main");
        // And the other way round, from a second worktree with no work of its own.
        let second = fixture.root.path().join("projects/second");
        git(
            &fixture.project,
            &["worktree", "add", "-q", second.to_str().unwrap()],
        );
        denies_nothing(&second, "from-second");
    }
}

#[test]
fn host_startup_does_not_join_projects_in_a_home_folder_kept_in_git() {
    for provider in [Provider::Codex, Provider::Agy] {
        let fixture = Fixture::new();
        let unrelated = fixture.root.path().join("elsewhere/memory-fixture");
        fs::create_dir_all(&unrelated).unwrap();
        git(fixture.root.path(), &["init", "-q"]);
        fixture.episode("this-folder", "memory-fixture", "cerulean", 120);
        fixture.source("this-folder", &fixture.project);
        fixture.episode("same-name", "memory-fixture", "vermilion", 60);
        fixture.source("same-name", &unrelated);
        let input = fixture.startup(provider, &fixture.project, "new-session", "startup");
        let output = fixture.hook(provider, "session-start-memory", input, &[]);
        let recap = context(provider, "SessionStart", &output).expect("startup recap");
        assert!(recap.contains("cerulean"), "{recap}");
        assert!(!recap.contains("vermilion"), "{recap}");
    }
}

#[test]
fn host_startup_places_work_without_the_git_program() {
    use std::os::unix::fs::PermissionsExt;
    for provider in [Provider::Codex, Provider::Agy] {
        let fixture = Fixture::new();
        let engine = fixture.project.join("engine");
        fs::create_dir_all(&engine).unwrap();
        git(&fixture.project, &["init", "-q"]);
        let bin = fixture.root.path().join("slow-bin");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("git"), "#!/bin/sh\nexec sleep 20\n").unwrap();
        fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
        fixture.episode("same-folder", "memory-fixture", "cerulean", 120);
        fixture.source("same-folder", &fixture.project);
        fixture.episode("same-repository", "memory-fixture", "vermilion", 60);
        fixture.source("same-repository", &engine);
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let input = fixture.startup(provider, &fixture.project, "new-session", "startup");
        let output = fixture.hook(
            provider,
            "session-start-memory",
            input,
            &[("PATH", path.as_str())],
        );
        let recap = context(provider, "SessionStart", &output).expect("startup recap");
        assert!(recap.contains("cerulean"), "{recap}");
        assert!(recap.contains("vermilion"), "{recap}");
    }
}

#[test]
fn a_silent_recall_socket_does_not_consume_or_hide_a_pending_bridge_note() {
    for (provider, hook, event) in [
        (Provider::Codex, "prompt-submit-memory", "UserPromptSubmit"),
        (Provider::Agy, "pre-invocation-memory", "PreInvocation"),
    ] {
        let fixture = Fixture::new();
        fixture.recall_fixture();
        let keep = fixture.data.join("csr-companion");
        csr_engine::bridge::scope::set_enabled(&keep, true, "fixture", &[provider]).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        folder_rooms::add(
            &keep,
            fixture.root.path(),
            &fixture.project,
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        let (room, worktree) = folder_rooms::named_room(&keep, &fixture.project).unwrap();
        let now = store::now_secs();
        let receiver = Origin {
            provider,
            session: "new-session".to_owned(),
            worktree,
        };
        store::explicit_join(&db, &room, &receiver, None, now).unwrap();
        let publish = |event_key: &str, summary: &str| {
            db.publish(
                PublishRequest {
                    room: room.to_owned(),
                    origin: Origin {
                        provider: Provider::Claude,
                        session: "test-peer".into(),
                        worktree: receiver.worktree.clone(),
                    },
                    kind: ItemKind::Ask,
                    summary: summary.into(),
                    data: json!({}),
                    to: Some(receiver.session.clone()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: event_key.into(),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                },
                Some(&keep),
            )
            .unwrap();
        };
        publish("timed-out-recall", "Synthetic pending handoff canary");
        let socket = prompt_transport::socket_path(&fixture.data);
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        // A listener with no reader accepts the client connection into its backlog and never replies.
        let silent = UnixListener::bind(&socket).unwrap();
        let output = fixture.hook(provider, hook, fixture.prompt(provider, 5, 0, PROMPT), &[]);
        let block = context(provider, event, &output).expect("pending bridge note");
        assert!(
            block.contains("Synthetic pending handoff canary"),
            "{block}"
        );
        assert!(!block.contains("Mechanical canary"), "{block}");
        assert!(db
            .prepare_push(&receiver.session, store::now_secs())
            .unwrap()
            .is_none());
        drop(silent);
        fs::remove_file(socket).unwrap();
        publish("healthy-recall", "Synthetic combined handoff canary");
        let retried = fixture.hook(provider, hook, fixture.prompt(provider, 5, 0, PROMPT), &[]);
        let block = context(provider, event, &retried).expect("recall can retry after timeout");
        assert!(block.contains("Mechanical canary"), "{block}");
        assert!(
            block.contains("Synthetic combined handoff canary"),
            "{block}"
        );
        assert!(!block.contains("Synthetic pending handoff"), "{block}");
        if provider == Provider::Agy {
            assert_eq!(
                fixture.hook(provider, hook, fixture.prompt(provider, 5, 1, PROMPT), &[]),
                json!({})
            );
        }
    }
}
