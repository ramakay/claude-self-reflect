#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use csr_engine::bridge::item::Provider;
use csr_engine::bridge::store::{self};
use csr_engine::import::ConversationChunk;
use csr_engine::provenance::Speaker;
use csr_engine::storage::Storage;
use serde_json::{json, Value};

const ENGINE: &str = env!("CARGO_BIN_EXE_csr-engine");
const PROMPT: &str = "Explain the expiration path in src/auth/token.rs for this investigation.";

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
