//! The guard's tests: the 23 of the removed TypeScript `companion.test.ts`, on a pretend machine.
//! The two coaching tests that press a band button draw the real band and press it by label; the
//! third drives `add_to_claude_md`, the function its button calls.

use super::{
    verdict::{protected_text, GitVerdict},
    *,
};
use crate::companion::{
    app::band::{
        self,
        tests::kit::{self as bandkit},
        Seams,
    },
    relay::{
        dispatch::testing::{fixture, run, Fixture},
        host::fake::World,
    },
};
use std::{collections::HashMap, sync::Mutex};

const HOME: &str = "/home/u";
const REPO_GUARD: &str = "/repo/.claude/csr-guard.json";
const USER_GUARD: &str = "/home/u/.claude-self-reflect/csr-companion/guard.json";
const ERRORS: &str = "/home/u/.claude-self-reflect/csr-companion/pane-errors.log";

/// The guard this repository's tests run under.
fn guard_json() -> Value {
    json!({ "denyNoVerify": true, "protectedPush": ["release/v*"],
        "reason": { "release/v*": RELEASE } })
}

fn the_guard() -> Guard {
    parse_guard(&guard_json().to_string()).unwrap()
}

fn verdict_in(command: &str, cwd: Option<&str>) -> GitVerdict {
    git_verdict(command, Some(&the_guard()), cwd)
}

fn verdict_of(command: &str) -> GitVerdict {
    verdict_in(command, None)
}

fn parse_of(command: &str) -> GitVerdict {
    git_parse(command, &the_guard(), None)
}

// ---------------------------------------------------------------- a pretend machine

/// What is on the disk and what git answers (the removed `companion.test.ts`'s `host`: `files`,
/// `unreadable`,
/// `git`, `gitIn`, `gitExit`, `noRepo`, `hostEnv`, `coach`).
#[derive(Default)]
struct Disk {
    files: HashMap<String, String>,
    unreadable: HashSet<String>,
    writes: Vec<String>,
    git: HashMap<String, String>,
    git_in: HashMap<String, HashMap<String, String>>,
    git_exit: HashMap<String, i32>,
    no_repo: bool,
    host_env: HashMap<String, String>,
    coach: Vec<Value>,
    coach_calls: usize,
    /// The key of every git run, as the TypeScript's fake keys it.
    asked: Vec<String>,
}

struct Pretend(Mutex<Disk>);

impl Pretend {
    /// A repository at /repo with the guard the tests run under.
    fn repo() -> Arc<Self> {
        let mut disk = Disk::default();
        disk.files.insert("/repo/.git".into(), "gitdir: x".into());
        disk.files
            .insert(REPO_GUARD.into(), guard_json().to_string());
        Arc::new(Self(Mutex::new(disk)))
    }

    fn with<R>(&self, change: impl FnOnce(&mut Disk) -> R) -> R {
        change(&mut self.0.lock().unwrap())
    }

    fn put(&self, path: &str, text: &str) {
        self.with(|d| d.files.insert(path.into(), text.into()));
    }

    fn git_says(&self, key: &str, out: &str) {
        self.with(|d| d.git.insert(key.into(), out.into()));
    }
}

impl Machine for Pretend {
    fn home(&self) -> Option<String> {
        Some(HOME.into())
    }

    fn exists(&self, path: &str) -> bool {
        self.with(|d| d.files.contains_key(path))
    }

    fn read(&self, path: &str) -> Option<String> {
        self.with(|d| {
            if d.unreadable.contains(path) {
                return None;
            }
            d.files.get(path).cloned()
        })
    }

    fn write(&self, path: &str, text: &str) -> bool {
        self.with(|d| {
            d.files.insert(path.into(), text.into());
            d.writes.push(path.into());
        });
        true
    }

    fn keep(&self, path: &str, text: &str) -> bool {
        self.write(path, text)
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.with(|d| d.host_env.get(name).cloned())
    }

    fn git(
        &self,
        dir: &str,
        settings: &[String],
        env: &[(String, String)],
        args: &[&str],
    ) -> Option<Ran> {
        let prefix: String = env.iter().map(|(n, v)| format!("{n}={v} ")).collect();
        let key = format!(
            "{prefix}{}",
            [settings, &to_strings(args)].concat().join(" ")
        );
        self.with(|d| {
            d.asked.push(key.clone());
            let ran = |exit, out: &str| {
                Some(Ran {
                    exit: Some(exit),
                    out: out.into(),
                })
            };
            if let Some(&exit) = d.git_exit.get(&key) {
                return ran(exit, "");
            }
            if args.ends_with(&["rev-parse", "--git-dir"]) {
                return if d.no_repo {
                    ran(128, "")
                } else {
                    ran(0, ".git\n")
                };
            }
            let said = d.git_in.get(dir).unwrap_or(&d.git).get(&key);
            match said {
                Some(out) => ran(0, out),
                None => ran(1, ""),
            }
        })
    }

    fn coach(&self, _now: f64) -> Vec<Value> {
        self.with(|d| {
            d.coach_calls += 1;
            d.coach.clone()
        })
    }
}

fn to_strings(args: &[&str]) -> Vec<String> {
    args.iter().map(ToString::to_string).collect()
}

struct Rig {
    fx: Fixture,
    table: Table,
}

fn rig(disk: Arc<Pretend>) -> Rig {
    let mut table = Table::new();
    register_with(&mut table, disk.clone());
    // The band draws the coaching note, and its 1 writes through the same pretend machine.
    let seams = Seams {
        machine: disk.clone(),
        ..bandkit::gear().seams
    };
    band::register_with(&mut table, seams);
    Rig {
        fx: fixture(World::default()),
        table,
    }
}

impl Rig {
    /// What the guard answers a Bash call: the reason it denies with, or none.
    async fn bash(&self, command: &str) -> Option<String> {
        let e = json!({ "tool": "Bash", "command": command });
        let reply = run(&self.table, "guard", &self.fx.cx, e).await;
        reply
            .answer
            .map(|answer| answer["deny"].as_str().unwrap().to_string())
    }

    async fn denies(&self, commands: &[&str], want: &str) {
        for command in commands {
            assert_eq!(self.bash(command).await.as_deref(), Some(want), "{command}");
        }
    }

    async fn lets_through(&self, commands: &[&str]) {
        for command in commands {
            assert_eq!(self.bash(command).await, None, "{command}");
        }
    }
}

#[tokio::test]
async fn the_guard_is_opt_in_no_file_nothing_a_repository_file_a_user_file_both_a_bad() {
    let disk = Pretend::repo();
    disk.with(|d| d.files.remove(REPO_GUARD));
    disk.git_says("symbolic-ref -q --short HEAD", "release/abc\n");
    let r = rig(disk.clone());
    let (push, skip) = ("git push origin release/v9", "git commit --no-verify -m x");
    let both = async |r: &Rig| (r.bash(push).await, r.bash(skip).await);
    // no file: no guard, and no git asked anything
    assert_eq!(both(&r).await, (None, None));
    assert_eq!(disk.with(|d| d.asked.len()), 0);
    disk.put(REPO_GUARD, &guard_json().to_string()); // the repository's
    assert_eq!(
        both(&r).await,
        (Some(RELEASE.into()), Some(NO_VERIFY.into()))
    );
    disk.with(|d| d.files.remove(REPO_GUARD));
    disk.put(USER_GUARD, r#"{"denyNoVerify": true}"#); // the person's alone
    assert_eq!(both(&r).await, (None, Some(NO_VERIFY.into())));
    r.lets_through(&["git push"]).await; // nothing protected: no question for git
    disk.put(REPO_GUARD, r#"{"protectedPush": ["release/*"]}"#); // both, and a glob of its own
    r.denies(&["git push origin release/x"], &protected_text("release/*"))
        .await;
    r.lets_through(&["git push origin main"]).await;
    // on release/abc: git says where it lands
    r.denies(&["git push"], &protected_text("release/*")).await;
    r.denies(&[skip], NO_VERIFY).await;
    // not JSON: counts for nothing, said once
    disk.put(REPO_GUARD, r#"{"protectedPush": ["release/v*""#);
    disk.with(|d| d.files.remove(USER_GUARD));
    assert_eq!(both(&r).await, (None, None));
    let log = disk.read(ERRORS).unwrap_or_default();
    assert_eq!(
        log.split('\n')
            .filter(|line| line.contains(REPO_GUARD))
            .count(),
        1
    );
    assert!(log.contains("is no guard"));
    assert!(parse_guard(r#"{"denyNoVerify": "yes"}"#).is_none()); // a key of the wrong kind
    let nothing = Guard {
        deny_no_verify: false,
        protected_push: vec![],
        reason: HashMap::new(),
    };
    assert!(merge_guards(&[nothing]).is_none());
}

#[test]
fn the_tripwire_reads_the_raw_text_first_the_parse_only_makes_a_denial_more_precise() {
    let deny = |reason: &str| Some(Verdict::Deny(reason.to_string()));
    for command in [
        "((1<<2))\ngit push origin release/v9",
        "cat <<1 \\\n; git push origin release/v9\nx\n1",
        "cat <<'EOF'; bash -c ':'\ngit push origin release/v9\nEOF",
        "for ((i=0; i<<1; i++)); do :; done\ngit push origin release/v9",
    ] {
        assert!(
            matches!(verdict_of(command), Some(Verdict::Deny(_))),
            "{command}"
        );
    }
    // only where git stands as the command: a message line that merely names the flag goes
    // through; a heredoc line that starts with git still trips it (accepted)
    assert_eq!(
        verdict_of("git commit -F - <<'EOF'\nfix: never pass --no-verify\nEOF"),
        None
    );
    let as_text = format!("{RELEASE} {AS_TEXT}");
    assert_eq!(
        verdict_of("cat <<'EOF' > notes.md\ngit push origin release/v9\nEOF"),
        deny(&as_text)
    );
    assert_eq!(
        verdict_of(r#"git commit -m "mention release/v9""#),
        deny(&as_text)
    );
    // a real one: the parse's reason
    assert_eq!(verdict_of("git commit --no-verify -m x"), deny(NO_VERIFY));
    assert_eq!(
        verdict_of("git -c core.hooksPath=/dev/null commit -m x"),
        deny(HOOKS_OFF)
    );
    for command in [
        "git push origin :feat/old",
        "git push --mirror backup",
        "GIT_CONFIG_KEY_0=core.hooksPath git commit -m x",
    ] {
        assert!(
            matches!(verdict_of(command), Some(Verdict::Deny(_))),
            "{command}"
        );
    }
    for command in [
        "echo release/v9",
        "ls --no-verify",
        "git status",
        "gitk release/v9",
        "cat .git/release/v9",
    ] {
        assert_eq!(tripwire(command, &the_guard()), None, "{command}");
    }
    // the parse alone: arithmetic and continued lines are no heredocs, and a heredoc is a script
    // only in a shell's pipeline
    for command in [
        "((1<<2))\ngit commit -n -m x",
        "x=$[1<<2]\ngit commit -n -m x",
        "cat <<1 \\\n; git commit -n -m x\nx\n1",
        "cat <<'EOF' | bash -s\ngit commit -n -m x\nEOF",
        "git commit \\\n  -n -m x",
    ] {
        assert_eq!(parse_of(command), deny(NO_VERIFY), "{command}");
    }
    assert_eq!(
        parse_of("cat <<'EOF'; bash -c ':'\ngit commit -n -m x\nEOF"),
        None
    );
}
