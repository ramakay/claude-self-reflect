//! NEWSESSION1 safety tests that only the public surface and the built binary can prove (design
//! section 6 and Appendix B: T11's old-binary half and T13). Owner: worker T.
//!
//! - `CSR_NO_BRIDGE=1`: the Codex and agy prompt hooks print exactly what they printed before
//!   this change (nothing for Codex, `{}` for agy), with an addressed item pending that would
//!   otherwise be delivered; the item stays pending. The Claude prompt hook goes through the hook
//!   daemon transport and is covered in-process by `bridge::brief_tests` (kill switch).
//! - T11, old-binary half: the 47b89699 binary's `bridge ps` and `status` exit 0 on a database that
//!   has `bridge_presence`. Needs that binary: run with `CSR_OLD_ENGINE=<path> cargo nextest run
//!   --run-ignored only -E 'test(old_binary)'` on the Studio.
use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, Mode, PublishRequest},
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    room: String,
    db: BridgeStore,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let repo = home.join("repo");
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let keep = home.join(".claude-self-reflect/csr-companion");
        scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let (room, _) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        Self {
            _tmp: tmp,
            home,
            repo,
            keep,
            room,
            db,
        }
    }

    fn origin(&self, provider: Provider, session: &str) -> Origin {
        Origin {
            provider,
            session: session.into(),
            worktree: self.repo.to_string_lossy().into_owned(),
        }
    }

    /// `to` is enrolled and has one addressed ask waiting from a Claude peer.
    fn addressed_ask(&self, to: &Origin) {
        let peer = self.origin(Provider::Claude, "peer-claude");
        let now = store::now_secs();
        store::explicit_join(&self.db, &self.room, &peer, None, now).unwrap();
        store::explicit_join(&self.db, &self.room, to, None, now).unwrap();
        self.db
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: peer,
                    kind: ItemKind::Ask,
                    summary: "PENDINGASK please look at the export".into(),
                    data: serde_json::json!({}),
                    to: Some(to.session.clone()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: format!("ask:{}", to.session),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                },
                Some(&self.keep),
            )
            .unwrap();
        assert!(self.db.has_pending_addressed(&to.session, now).unwrap());
    }

    fn hook(
        &self,
        binary: &Path,
        args: &[&str],
        stdin: &serde_json::Value,
        no_bridge: bool,
    ) -> std::process::Output {
        let mut cmd = Command::new(binary);
        cmd.args(["companion", "bridge", "hook"])
            .args(args)
            .current_dir(&self.repo)
            .env("HOME", &self.home)
            .env("CSR_NO_PANE", "1")
            .env_remove("CSR_BRIDGE_RUN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if no_bridge {
            cmd.env("CSR_NO_BRIDGE", "1");
        } else {
            cmd.env_remove("CSR_NO_BRIDGE");
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.to_string().as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}

const ENGINE: &str = env!("CARGO_BIN_EXE_csr-engine");

#[test]
fn csr_no_bridge_leaves_the_codex_prompt_hook_silent_and_the_ask_pending() {
    let f = Fixture::new();
    let me = f.origin(Provider::Codex, "codex-me");
    f.addressed_ask(&me);
    let input = serde_json::json!({
        "session_id": "codex-me", "cwd": f.repo, "prompt": "continue",
        "hook_event_name": "UserPromptSubmit"
    });
    let off = f.hook(Path::new(ENGINE), &["codex", "prompt-submit"], &input, true);
    assert!(off.status.success(), "{off:?}");
    assert_eq!(off.stdout, b"", "what the hook printed before: nothing");
    assert!(f
        .db
        .has_pending_addressed("codex-me", store::now_secs())
        .unwrap());
    // Control: the same hook with the bridge on does deliver (so the silence above is the switch).
    let on = f.hook(
        Path::new(ENGINE),
        &["codex", "prompt-submit"],
        &input,
        false,
    );
    let text = String::from_utf8_lossy(&on.stdout);
    assert!(
        text.contains("additionalContext") && text.contains("[[CSR:BRIDGE]]"),
        "{text}"
    );
}

#[test]
fn csr_no_bridge_leaves_the_agy_prompt_hook_empty_and_the_ask_pending() {
    let f = Fixture::new();
    let me = f.origin(Provider::Agy, "agy-me");
    f.addressed_ask(&me);
    let input = serde_json::json!({
        "conversationId": "agy-me", "cwd": f.repo, "workspacePaths": [f.repo],
        "invocationNum": 0, "lastUserInput": "continue"
    });
    let off = f.hook(Path::new(ENGINE), &["agy", "pre-invocation"], &input, true);
    assert!(off.status.success(), "{off:?}");
    assert_eq!(
        off.stdout, b"{}\n",
        "what the hook printed before: an empty object"
    );
    assert!(f
        .db
        .has_pending_addressed("agy-me", store::now_secs())
        .unwrap());
    let on = f.hook(Path::new(ENGINE), &["agy", "pre-invocation"], &input, false);
    let text = String::from_utf8_lossy(&on.stdout);
    assert!(
        text.contains("injectSteps") && text.contains("[[CSR:BRIDGE]]"),
        "{text}"
    );
}

#[test]
#[ignore = "needs CSR_OLD_ENGINE=<the 47b89699 binary> (Studio); run with --run-ignored only"]
fn old_binary_reads_a_database_that_has_bridge_presence() {
    let old = std::env::var_os("CSR_OLD_ENGINE")
        .expect("set CSR_OLD_ENGINE to the 47b89699 csr-engine binary");
    let f = Fixture::new();
    let lead = f.origin(Provider::Claude, "lead-claude");
    let me = f.origin(Provider::Codex, "codex-me");
    f.addressed_ask(&me);
    let now = store::now_secs();
    f.db.note_presence(&lead.session, Mode::Interactive, true, now)
        .unwrap();
    f.db.note_presence(&me.session, Mode::Headless, false, now)
        .unwrap();
    f.db.mark_briefed(&me.session, now).unwrap();
    let tables: i64 = rusqlite::Connection::open(store::default_path(&f.keep))
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'bridge_presence'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 1, "control: the table is in the database");
    for args in [
        ["companion", "bridge", "ps"],
        ["companion", "bridge", "status"],
    ] {
        let out = Command::new(&old)
            .args(args)
            .current_dir(&f.repo)
            .env("HOME", &f.home)
            .env_remove("CSR_NO_BRIDGE")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
}
