//! A dream reaches the agent outside herdr: the real hook program, as Claude Code and Codex start
//! it, in a scratch home without a herdr and without a panel.
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
};

use csr_engine::bridge::{item::Provider, scope, store};
use serde_json::{json, Value};

struct Home {
    tmp: tempfile::TempDir,
    agent: Provider,
}

impl Home {
    fn new(agent: Provider) -> Self {
        let home = Self {
            tmp: tempfile::tempdir().unwrap(),
            agent,
        };
        fs::create_dir_all(home.repo()).unwrap();
        fs::create_dir_all(home.keep()).unwrap();
        let mut git = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                git.env_remove(name);
            }
        }
        let made = git.args(["init", "-q"]).arg(home.repo()).status().unwrap();
        assert!(made.success());
        let both = [Provider::Claude, Provider::Codex];
        scope::set_enabled(&home.keep(), true, "test", &both).unwrap();
        home.setting(true, true);
        home.said("Done. All tests pass.");
        // The session's first prompt: nothing was dreamed yet.
        assert_eq!(home.prompt("p0"), "");
        home
    }
    fn repo(&self) -> PathBuf {
        self.tmp.path().canonicalize().unwrap().join("repo")
    }
    fn keep(&self) -> PathBuf {
        self.tmp.path().join(".claude-self-reflect/csr-companion")
    }
    fn session(&self) -> &'static str {
        "85ec442c-1afd-4f1b-a2ab-039d5c1552ad"
    }
    /// As the dream log and the panel name it.
    fn sid(&self) -> String {
        match self.agent {
            Provider::Codex => format!("codex:{}", self.session()),
            _ => self.session().to_owned(),
        }
    }
    fn setting(&self, on: bool, told: bool) {
        let kept = json!({"on": on, "told": told, "from": "test", "at": 1});
        fs::write(self.keep().join("duck-auto.json"), kept.to_string()).unwrap();
    }
    /// The agent's transcript, which ends in these words.
    fn said(&self, words: &str) {
        let rows = match self.agent {
            Provider::Codex => vec![
                json!({"type":"session_meta","payload":{"id":self.session(),
                    "originator":"codex-tui","cwd":self.repo(),"cli_version":"0.180.0"}}),
                json!({"type":"response_item","payload":{"type":"message","role":"assistant",
                    "content":[{"type":"output_text","text":words}]}}),
            ],
            _ => vec![
                json!({"type":"assistant","message":{"role":"assistant",
                    "content":[{"type":"text","text":words}]}}),
                json!({"type":"system","subtype":"turn_duration"}),
            ],
        };
        let text: String = rows.iter().map(|row| format!("{row}\n")).collect();
        fs::write(self.transcript(), text).unwrap();
    }
    fn transcript(&self) -> PathBuf {
        self.tmp.path().join("transcript.jsonl")
    }
    fn log(&self, row: Value) {
        use std::io::Write;
        let path = self.keep().join("dreams.jsonl");
        let mut file = fs::File::options()
            .append(true)
            .create(true)
            .open(path)
            .unwrap();
        writeln!(file, "{row}").unwrap();
    }
    /// A dream of this session, this many seconds old.
    fn dream(&self, id: &str, age: f64) {
        self.log(
            json!({"kind":"dream","id":id,"session":self.sid(),"repo":self.repo(),
            "at":store::now_secs()-age,"line":"What if the notes also read your side branches?",
            "title":"Side branches","text":"They read main only."}),
        );
    }
    fn program(&self) -> Command {
        let mut program = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        for (name, _) in std::env::vars_os() {
            let name = name.to_string_lossy();
            if ["HERDR_", "CSR_", "CLAUDE"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                program.env_remove(&*name);
            }
        }
        program
            .current_dir(self.repo())
            .env("HOME", self.tmp.path())
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("CSR_NO_AGY", "1")
            .env("CSR_NO_PANE", "1")
            .env("CSR_NO_RECAP", "1")
            .env("CSR_TEST_SLOW", "1");
        program
    }
    fn hook(&self) -> Command {
        let mut hook = self.program();
        match self.agent {
            Provider::Codex => hook.args(["companion", "bridge", "hook", "codex", "prompt-submit"]),
            _ => hook
                .args(["hook", "prompt-submit"])
                .env("CLAUDE_CODE_ENTRYPOINT", "cli"),
        };
        hook
    }
    fn start(&self, mut hook: Command, id: &str) -> Child {
        use std::io::Write;
        let input = json!({"session_id":self.session(),"cwd":self.repo(),
            "transcript_path":self.transcript(),"hook_event_name":"UserPromptSubmit",
            "prompt":"Now the next step, please.","prompt_id":id,"turn_id":id});
        let mut child = hook
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        child
    }
    fn out(child: Child) -> String {
        let Output { stdout, .. } = child.wait_with_output().unwrap();
        String::from_utf8(stdout).unwrap()
    }
    /// The person sends a message: what the hook answers.
    fn answer(&self, id: &str, hook: impl Fn() -> Command) -> String {
        Self::out(self.start(hook(), id))
    }
    fn prompt(&self, id: &str) -> String {
        self.answer(id, || self.hook())
    }

    /// How often the log says that this dream was sent. A hook that ran out of time after its
    /// answer leaves that word to the next message.
    fn sent(&self, id: &str) -> usize {
        match self.logged(id) {
            0 if self.keep().join("bridge.db").is_file() => {
                self.said("Which one do you want?");
                self.prompt(&format!("after {id}"));
                self.said("Done. All tests pass.");
                self.logged(id)
            }
            n => n,
        }
    }
    fn logged(&self, id: &str) -> usize {
        let log = fs::read_to_string(self.keep().join("dreams.jsonl")).unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|row| row["kind"] == "duck" && row["id"] == id && row["state"] == "sent")
            .count()
    }
}

#[test]
fn what_holds_a_dream_back_holds_it_back_here_too() {
    type Set = fn(&Home, &mut Command);
    let cases: [(&str, Set); 13] = [
        ("the agent asked something", |home, _| {
            home.said("Two ways are left.\n\nWhich one do you want?")
        }),
        ("its last words cannot be read", |home, _| {
            fs::remove_file(home.transcript()).unwrap();
            if home.agent == Provider::Codex {
                home.said("");
            }
        }),
        ("a compaction counts", |home, _| {
            let now = store::now_secs();
            if home.agent == Provider::Codex {
                let dir = home.keep().join("codex-compact");
                fs::create_dir_all(&dir).unwrap();
                let state = json!({"state":"countdown","at":now,"beat":now});
                fs::write(dir.join(format!("{}.json", home.sid())), state.to_string()).unwrap();
            } else {
                let store =
                    csr_engine::companion::store::Store::at(home.keep().join("companion.db"));
                let view = json!({"kind":"countdown","endsAt":(now + 10.) * 1000.});
                store.set(home.session(), "compact", &view).unwrap();
            }
        }),
        ("answered by the person", |home, _| {
            home.log(json!({"kind":"answer","id":"d1","answer":"not_relevant","at":1}))
        }),
        ("answered by the agent", |home, _| {
            home.log(json!({"kind":"verdict","id":"d1","verdict":"already_done","at":1}))
        }),
        ("off by the environment", |_, hook| {
            hook.env("CSR_DUCK_AUTO_REVIEW", "0");
        }),
        ("off by setup", |home, _| {
            let off = ["setup", "--dreams-to-agent", "off"];
            assert!(home.program().args(off).output().unwrap().status.success());
        }),
        ("dreams are off", |_, hook| {
            hook.env("CSR_NO_DREAMING", "1");
        }),
        ("the Bridge is off", |home, _| {
            scope::set_enabled(&home.keep(), false, "test", &[]).unwrap()
        }),
        ("a panel that counts is open", |home, _| {
            let panes = home.keep().join("panes");
            fs::create_dir_all(&panes).unwrap();
            let kept = json!({"pid": std::process::id(), "counts": true});
            fs::write(panes.join(format!("{}.json", home.sid())), kept.to_string()).unwrap();
        }),
        ("a host nobody saw show the line", |home, hook| {
            hook.env("CLAUDE_CODE_ENTRYPOINT", "claude-vscode");
            if home.agent == Provider::Codex {
                let text = fs::read_to_string(home.transcript()).unwrap();
                fs::write(home.transcript(), text.replace("codex-tui", "codex_vscode")).unwrap();
            }
        }),
        ("another session's", |home, _| {
            let path = home.keep().join("dreams.jsonl");
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, text.replace(home.session(), "another")).unwrap();
        }),
        ("another repository's", |home, _| {
            let path = home.keep().join("dreams.jsonl");
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, text.replace("/repo\"", "\"")).unwrap();
        }),
    ];
    for agent in [Provider::Claude, Provider::Codex] {
        for (name, set) in cases {
            let home = Home::new(agent);
            home.dream("d1", 5.);
            let mut changed = home.hook();
            set(&home, &mut changed);
            let hook = || {
                let mut hook = home.hook();
                for (name, value) in changed.get_envs() {
                    match value {
                        Some(value) => hook.env(name, value),
                        None => hook.env_remove(name),
                    };
                }
                hook
            };
            let answer = home.answer("p1", hook);
            assert_eq!(
                (answer.as_str(), home.sent("d1")),
                ("", 0),
                "{agent:?}: {name}"
            );
        }
        let home = Home::new(agent);
        home.dream("old", 3_700.);
        assert_eq!(home.prompt("p1"), "", "{agent:?}: over an hour old");
    }
}
