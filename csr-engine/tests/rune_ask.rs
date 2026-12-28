//! "Ask the agent" in Rune's panel: one unsent line in the prompt of the Claude beside it, after a
//! person's press, and nothing else. Every limit has its own case. Run in its own process with no
//! real terminal or agent; `rune_block.rs` and the panel's own tests hold the separate window.
#![cfg(feature = "rune-native")]
#[path = "support/exec_script.rs"]
mod exec_script;
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::bridge::{
    item::{Origin, Provider},
    scope,
    store::{self, BridgeStore},
};
use csr_engine::companion::{pane::Pane, paths::Paths, send};
use pane_home::{args, state_home, NOW};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const OWN: &str = "w1:p1";
const CLAUDE: &str = "85ec442c-1afd-4f1b-a2ab-039d5c1552ad";

/// A herdr that writes down what it is asked and says who is in front, and in which session.
struct Herdr {
    _dir: tempfile::TempDir,
    log: PathBuf,
    who: PathBuf,
    session: PathBuf,
}
impl Herdr {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let (bin, log, who, session) = (at("herdr"), at("calls"), at("who"), at("session"));
        exec_script::write_executable(
            &bin,
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$CAPTURE_LOG"
case "$2" in
process-info)
  w=$(cat "$CAPTURE_WHO")
  printf '{"result":{"process_info":{"foreground_process_group_id":7,"foreground_processes":[{"pid":7,"argv0":"%s","argv":["%s"]}]}}}' "$w" "$w" ;;
get)
  w=$(cat "$CAPTURE_WHO"); status=idle; [ "$w" != codex ] || status=working
  printf '{"result":{"pane":{"pane_id":"w1:p1","agent":"%s","agent_status":"%s","agent_session":{"kind":"id","agent":"%s","value":"%s"}}}}' "$w" "$status" "$w" "$(cat "$CAPTURE_SESSION")" ;;
read) printf '────────────────────\n❯ \n────────────────────\n' ;;
esac
"#,
        );
        fs::write(&who, "claude").unwrap();
        fs::write(&session, CLAUDE).unwrap();
        for (name, path) in [
            ("HERDR_BIN_PATH", &bin),
            ("CAPTURE_LOG", &log),
            ("CAPTURE_WHO", &who),
            ("CAPTURE_SESSION", &session),
        ] {
            env::set_var(name, path);
        }
        Self {
            _dir: dir,
            log,
            who,
            session,
        }
    }
    /// What reached a terminal since the last look: every call that types or presses.
    fn typed(&self) -> Vec<String> {
        let said = fs::read_to_string(&self.log).unwrap_or_default();
        let _ = fs::remove_file(&self.log);
        said.lines()
            .filter(|c| c.contains("send-") || c.contains(" run ") || c.contains("prompt"))
            .map(str::to_owned)
            .collect()
    }
}

/// The panel beside `agent`, with the fixture's first open question.
fn panel(paths: &Paths, agent: Option<&str>, sid: &str, repo: &Path) -> (Pane, Value) {
    let mut args = args("main", sid, 44, 38);
    args.repo = repo.to_owned();
    args.agent = agent.map(str::to_owned);
    let mut pane = Pane::new(paths.clone(), &args);
    pane.pixels = true;
    pane.enable_native();
    pane.frame(44, 38, NOW);
    let open = |d: &Value| d["answer"].is_null();
    let question = pane.native_dreams().into_iter().find(open);
    (pane, question.unwrap_or_default())
}
fn answers(paths: &Paths) -> usize {
    let log = fs::read_to_string(paths.keep.join("dreams.jsonl")).unwrap();
    log.matches(r#""answer":"ask_claude""#).count()
}
fn write(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
}

/// The Bridge is off until the person turns it on. A press beside Claude still puts the question
/// in its prompt, unsent; beside Codex the panel says what is missing, and types nothing.
/// Part of the one test: the fake herdr lives in this process's environment.
fn bridge_off(herdr: &Herdr, paths: &Paths, repo: &Path) {
    scope::set_enabled(&paths.keep, false, "test", &[]).unwrap();
    let log = paths.keep.join("dreams.jsonl");
    let codex = "codex:01a00000-0000-7000-8000-000000000001";
    let rows: String = [CLAUDE, codex]
        .iter()
        .map(|sid| {
            let row = serde_json::json!({"kind":"dream","session":sid,"repo":repo,"id":format!("dream:off:{sid}"),"line":"What if the Bridge were off?","text":"A scratch example","at":NOW});
            format!("{row}\n")
        })
        .collect();
    fs::write(&log, rows).unwrap();
    let press = |pane: &mut Pane, question: &Value| {
        send::with_drafts(Some(OWN), || {
            pane.native_dream_choice(question, "ask_claude", None, NOW)
        })
    };
    let (mut pane, question) = panel(paths, Some(OWN), codex, repo);
    assert_eq!(press(&mut pane, &question), "Enable Bridge for this agent");
    let (mut pane, question) = panel(paths, Some(OWN), CLAUDE, repo);
    // No press, no text.
    pane.native_dream_choice(&question, "ask_claude", None, NOW);
    assert_eq!(herdr.typed(), Vec::<String>::new(), "Codex, or no press");
    assert_eq!(answers(paths), 0);
    assert_eq!(
        press(&mut pane, &question),
        "Draft is in Claude's prompt. Press Enter there to send."
    );
    let typed = herdr.typed();
    assert_eq!(typed.len(), 1, "{typed:?}");
    assert!(typed[0].starts_with("pane send-text w1:p1 Self-Reflect's dreamer asked"));
    assert!(typed[0].contains("What if the Bridge were off?"));
    assert_eq!(answers(paths), 1);
    // Once: a second press types nothing more.
    press(&mut pane, &question);
    assert_eq!(herdr.typed(), Vec::<String>::new(), "asked already");
}

#[test]
fn ask_the_agent_drafts_one_line_for_its_own_claude_and_only_in_a_press() {
    env::set_var("CSR_COMPANION_RENDERER", "rune-v3-test");
    env::set_var("CSR_RUNE_IN_PANE", "1");
    env::remove_var("HERDR_PANE_ID");
    let herdr = Herdr::new();
    let (_home, paths) = state_home("02-running");
    let claude_repo = tempfile::tempdir().unwrap();
    let repo = claude_repo.path().canonicalize().unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    bridge_off(&herdr, &paths, &repo);
    scope::set_enabled(&paths.keep, true, "test", &[Provider::Claude]).unwrap();
    let (room, worktree) =
        scope::resolve_room_in(&paths.keep, &repo, Instant::now() + Duration::from_secs(2))
            .unwrap();
    let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
    store::explicit_join(
        &db,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: CLAUDE.into(),
            worktree,
        },
        None,
        store::now_secs(),
    )
    .unwrap();
    let row = serde_json::json!({"kind":"dream","session":CLAUDE,"repo":repo,"id":"dream:manual","line":"What if the fixture were quiet?","text":"A scratch example","at":NOW});
    fs::write(paths.keep.join("dreams.jsonl"), format!("{row}\n")).unwrap();
    let before = answers(&paths);
    let ask = |pane: &mut Pane, question: &Value, press: Option<&str>| match press {
        Some(own) => send::with_drafts(Some(own), || {
            pane.native_dream_choice(question, "ask_claude", None, NOW)
        }),
        None => pane.native_dream_choice(question, "ask_claude", None, NOW),
    };
    let nothing = "Use the paired pane";

    // Limit: only after a person's key or click.
    let (mut pane, question) = panel(&paths, Some(OWN), CLAUDE, &repo);
    assert_eq!(ask(&mut pane, &question, None), nothing);
    assert_eq!(herdr.typed(), Vec::<String>::new(), "no press");
    // Limit: only this panel's own agent.
    assert_eq!(ask(&mut pane, &question, Some("w9:p9")), nothing);
    assert_eq!(herdr.typed(), Vec::<String>::new(), "another pane's press");
    let (mut alone, same) = panel(&paths, None, CLAUDE, &repo);
    assert_eq!(ask(&mut alone, &same, Some(OWN)), nothing);
    assert_eq!(herdr.typed(), Vec::<String>::new(), "a panel with no agent");
    // Limit: Claude is in front there.
    write(&herdr.who, "-zsh");
    assert_eq!(
        ask(&mut pane, &question, Some(OWN)),
        "Send your agent a message first"
    );
    assert_eq!(herdr.typed(), Vec::<String>::new(), "its shell is in front");
    write(&herdr.who, "claude");
    // And it still runs the session the question is of.
    write(&herdr.session, "sess-after-clear");
    assert_eq!(
        ask(&mut pane, &question, Some(OWN)),
        "Send your agent a message first"
    );
    assert_eq!(herdr.typed(), Vec::<String>::new(), "another session");
    write(&herdr.session, CLAUDE);
    // Limit: `valid_draft`, and one line.
    send::with_drafts(Some(OWN), || {
        for text in [
            "two\nlines",
            "a\rb",
            "unseen\u{200b}mark",
            "bell\u{7}",
            "  ",
            "",
        ] {
            assert!(!send::draft_line(Some(OWN), text), "{text:?}");
        }
        assert!(!send::draft_line(Some(OWN), &"x".repeat(4_001)));
    });
    assert_eq!(herdr.typed(), Vec::<String>::new(), "text that is no line");
    // Not one of those was kept as asked: the question is still open.
    assert_eq!(answers(&paths), before);
    // A rating closes it for the agent, and one that was taken back opens it again.
    let id = question["id"].as_str().unwrap();
    let free = pane.native_rate(&question, "not_relevant", NOW).unwrap();
    pane.native_settle_rating();
    assert_eq!(ask(&mut pane, &question, Some(OWN)), "Question changed");
    assert_eq!(pane.native_undo_rating(id, "not_relevant", free, NOW), "");
    assert_eq!(herdr.typed(), Vec::<String>::new(), "rated");

    // The press: one line, unsent, and then it is kept as asked.
    let said = ask(&mut pane, &question, Some(OWN));
    assert_eq!(said, "Press Enter there to send");
    let typed = herdr.typed();
    // Limit: nothing submits. One `send-text`, no key at all.
    assert_eq!(typed.len(), 1, "{typed:?}");
    assert!(typed[0].starts_with("pane send-text w1:p1 Self-Reflect's dreamer asked"));
    assert!(typed[0].contains(question["line"].as_str().unwrap()));
    assert_eq!(answers(&paths), before);
    // A second press on the same question types nothing more.
    let again = ask(&mut pane, &question, Some(OWN));
    assert_eq!(again, said);
    assert_eq!(herdr.typed(), Vec::<String>::new(), "asked already");

    // Limit: the separate window keeps its guard, even inside a press.
    env::remove_var("CSR_RUNE_IN_PANE");
    let (mut window, next) = panel(&paths, Some(OWN), CLAUDE, &repo);
    assert_eq!(next["id"], question["id"]);
    assert!(!window.native_asks_in_prompt());
    assert_eq!(
        ask(&mut window, &next, Some(OWN)),
        "Press Enter there to send"
    );
    assert_eq!(herdr.typed(), Vec::<String>::new(), "the window");
    assert_eq!(answers(&paths), before);
    // And so does a Codex session's panel, which has a route of its own.
    env::set_var("CSR_RUNE_IN_PANE", "1");
    let (codex, _) = panel(&paths, Some(OWN), "codex:sess-now", &repo);
    assert!(!codex.native_asks_in_prompt());

    // Same process so the fake Herdr environment cannot race the Claude test.
    env::remove_var("CSR_ASK_SOCKET");
    let session = "01a00000-0000-7000-8000-000000000001";
    let sid = format!("codex:{session}");
    let id = "0123456789abcdef0123456789abcdef";
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().canonicalize().unwrap();
    let mut git = std::process::Command::new("git");
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    assert!(git
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    scope::set_enabled(&paths.keep, true, "test", &[Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room_in(&paths.keep, &repo, Instant::now() + Duration::from_secs(2))
            .unwrap();
    let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
    store::explicit_join(
        &db,
        &room,
        &Origin {
            provider: Provider::Codex,
            session: session.into(),
            worktree,
        },
        None,
        store::now_secs(),
    )
    .unwrap();
    let row = serde_json::json!({"kind":"dream","session":sid,"repo":repo,"id":id,"line":"Private example?","text":"secret example","at":NOW});
    let log = paths.keep.join("dreams.jsonl");
    fs::write(&log, format!("{row}\n")).unwrap();
    let mut options = args("main", &sid, 44, 38);
    options.repo = repo;
    options.agent = Some(OWN.into());
    let mut codex = Pane::new(paths.clone(), &options);
    codex.enable_native();
    codex.frame(44, 38, NOW);
    let q = codex.native_dreams().into_iter().next().unwrap();
    assert_eq!(q["id"], id);
    write(&herdr.who, "codex");
    // Nobody has typed in this window yet, so no hook is known to run there.
    let first = "Send your agent a message first";
    assert_eq!(ask(&mut codex, &q, Some(OWN)), first);
    write(&herdr.session, session);
    let typed = store::now_secs() - 5.;
    db.note_presence(session, store::Mode::Interactive, true, typed)
        .unwrap();
    // It goes by the Bridge, once, and nothing is typed.
    assert_eq!(ask(&mut codex, &q, Some(OWN)), "Agent is working");
    let _ = ask(&mut codex, &q, Some(OWN));
    assert!(db
        .has_pending_addressed(session, store::now_secs())
        .unwrap());
    assert!(db
        .prepare_mid_turn_push(session, "fixture", store::now_secs())
        .unwrap()
        .is_none());
    assert_eq!(fs::read_to_string(log).unwrap(), format!("{row}\n"));
    assert!(herdr.typed().is_empty());
}
