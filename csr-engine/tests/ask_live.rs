//! Explicit opt-in on a private Studio receiver only.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::{pane::Pane, render::kitty::set_cell_override};
use pane_home::*;
use serde_json::{json, Value};
use std::{env, fs};

// The parent owns the request and consumes the ticket even if validation fails.
struct Ticket(Option<Value>);
impl Ticket {
    fn consume(&mut self, e: &Value) -> bool {
        self.0.take().is_some_and(|v| v == *e)
    }
}
#[test]
#[ignore = "requires the dedicated Studio Codex test receiver"]
fn ask_live() {
    let sid = format!("codex:{}", env::var("PROBE_SESSION").unwrap());
    let mode = env::var("PROBE_MODE").unwrap();
    let pane = env::var("PROBE_PANE").unwrap();
    let path = std::path::PathBuf::from(env::var_os("PROBE_OUT").unwrap());
    let pointer = mode.contains("click");
    let pixels = mode.starts_with("png");
    let reject = mode.contains("reject");
    let mark = path.join(format!("{mode}.interrupt"));
    if let Some(dir) = env::var_os("STAGE_CHILD") {
        assert!(mode.starts_with("crash-") && !reject);
        let paths = csr_engine::companion::paths::Paths::new(dir.into());
        let expected = fs::read_to_string(path.join(format!("{mode}.expected"))).unwrap();
        if env::var_os("RECOVER_CHILD").is_some() {
            use csr_engine::companion::send::ask::recovery::{review, Decision, Status};
            assert_eq!(
                review(&paths, &sid, "b-top", &expected, NOW, Decision::ConfirmSave),
                Status::Recorded
            );
            fs::write(path.join(format!("{mode}.appended")), "append synced").unwrap();
            std::thread::sleep(std::time::Duration::from_secs(10));
            panic!("supervisor missed synced answer");
        }
        use csr_engine::companion::send::ask::{deliver, Outcome};
        assert_eq!(
            deliver(&paths, &sid, Some(&pane), "b-top", &expected),
            Outcome::Verified
        );
        assert!(mode.contains("verified"));
        fs::write(&mark, "verified before history append").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(10));
        panic!("test supervisor missed crash point");
    }
    let (_home, paths) = state_home("02-running");
    let (cols, rows) = (44, 30);
    set_cell_override(Some((16, 34)));
    let log = paths.keep.join("dreams.jsonl");
    let prior = fs::read_to_string(&log).unwrap().replace("sess-now", &sid);
    fs::write(&log, &prior).unwrap();
    let mut a = args("main", &sid, cols, rows);
    a.agent = Some(pane.clone());
    let mut p = Pane::new(paths.clone(), &a);
    p.pixels = pixels;
    if pixels {
        p.enable_cards();
    }
    let frame = p.frame(cols, rows, NOW);
    let (row, act) = p
        .acts
        .iter()
        .find(|(_, a)| a["dream"].is_string())
        .map(|(r, a)| (*r, a.clone()))
        .unwrap_or_else(|| {
            panic!(
                "no dream; acts={:?} frame={:?}",
                p.acts.keys(),
                frame.iter().take(5).collect::<Vec<_>>()
            )
        });
    assert_eq!(!p.placed.is_empty(), pixels, "wrong renderer");
    let span = &act["spans"][3];
    assert_eq!(span[2], "ask_claude");
    let col = (span[0].as_u64().unwrap() + span[1].as_u64().unwrap()) as usize / 2;
    // Inject a transport stress vector only after collecting the real hit spans.
    let mut act = act;
    if mode.contains("rich") {
        act["send"] = json!("  First  line\n  नमस्ते café 🌊\n\nLast line");
        p.acts.insert(row, act.clone());
    }
    if mode.contains("limit") {
        act["send"] = json!(if mode.contains("bytes") {
            "🌊".repeat(4000)
        } else {
            "a ".repeat(1999) + "ab"
        });
        p.acts.insert(row, act.clone());
    }
    if mode.contains("trailing") {
        act["send"] = json!("Trailing newline\n");
        p.acts.insert(row, act.clone());
    }
    let ask = act["send"].as_str().unwrap();
    assert!(!ask.is_empty());
    fs::write(path.join(format!("{mode}.expected")), ask.as_bytes()).unwrap();
    eprintln!(
        "mode={mode} row={row} col={col} pictures={} bytes={}",
        p.placed.len(),
        ask.len()
    );
    if mode.starts_with("crash-") && !reject {
        use std::{os::unix::process::ExitStatusExt, process::Command, time::Duration};
        assert_eq!(act["dream"], "b-top");
        assert!(!mark.exists());
        let wrapper = path.parent().unwrap().join("probes/interrupt-router");
        let socket = std::path::PathBuf::from(env::var_os("CSR_ASK_SOCKET").unwrap());
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "ask_live", "--nocapture"])
            .env("STAGE_CHILD", &paths.home)
            .env("MARK", &mark)
            .env("HERDR_BIN_PATH", &wrapper)
            .spawn()
            .unwrap();
        for _ in 0..600 {
            if mark.exists() || child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        child.kill().unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(9));
        assert!(mark.exists());
        let stale = socket.exists();
        assert_eq!(stale, mode.contains("between"));
        let journal = fs::read_dir(paths.keep.join("ask-intents"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let claim = fs::read_to_string(&journal).unwrap();
        assert!(claim.starts_with("pending "));
        assert_eq!(claim.ends_with("\nverified\n"), mode.contains("verified"));
        env::set_var("HERDR_BIN_PATH", &wrapper);
        env::set_var("MARK", &mark);
        let count = || {
            fs::read_to_string(path.join(format!("{mode}.interrupt.keys")))
                .unwrap()
                .lines()
                .count()
        };
        let keys = count();
        assert_eq!(keys, if stale { 1 } else { 2 });
        assert!(p.click(row, col, NOW));
        assert_eq!(p.sent[3], "Unresolved");
        assert!(!socket.exists());
        env::remove_var("CSR_ASK_SOCKET");
        env::remove_var("CSR_COMPANION_RENDERER");
        let mut fallback = Pane::new(paths.clone(), &a);
        fallback.frame(cols, rows, NOW + 1.);
        assert!(fallback.key("4"));
        assert_eq!(fallback.sent[3], "Unresolved");
        assert_eq!(count(), keys);
        assert_eq!(fs::read_to_string(&journal).unwrap(), claim);
        assert_eq!(fs::read_to_string(&log).unwrap(), prior);
        let mut proof = json!({"renderer":"text","input":"restart and fallback","result":fallback.sent,"staleSocketFound":stale,"socketClear":true,"keysBeforeKill":keys,"keysAfterRestart":0,"recordsAppended":0});
        if mode.contains("restore") {
            use csr_engine::companion::send::ask::recovery::{review, Decision, Status};
            use std::{
                io::{BufRead, BufReader, Write},
                process::Stdio,
            };
            let id = "b-top";
            assert_eq!(
                review(&paths, &sid, id, ask, NOW, Decision::Inspect),
                Status::NeedsReview
            );
            assert_eq!(
                review(&paths, &sid, id, "mismatch", NOW, Decision::ConfirmSave),
                Status::NeedsReview
            );
            assert_eq!(fs::read_to_string(&log).unwrap(), prior);
            let ticket = uuid::Uuid::new_v4().to_string();
            let mut once = Ticket(Some(
                json!({"version":1,"id":id,"ticket":ticket,"source":"pointer","action":"save_receipt"}),
            ));
            let mut ui = Command::new(env::var_os("PROBE_RUNE").unwrap())
                .env_clear()
                .env("HOME", env::var_os("HOME").unwrap())
                .env("CSR_COMPANION_RENDERER", "rune-v3-test")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut writer = ui.stdin.take().unwrap();
            writeln!(writer,"{}",json!({"id":id,"ticket":ticket,"version":1,"draft":ask,"review":if stale{"pending"}else{"verified"}})).unwrap();
            fs::write(path.join(format!("{mode}.pid")), ui.id().to_string()).unwrap();
            if stale {
                assert_eq!(
                    review(&paths, &sid, id, ask, NOW, Decision::ConfirmSave),
                    Status::NeedsReview
                );
                assert_eq!(fs::read_to_string(&log).unwrap(), prior);
                proof["review"] = json!("NeedsReview");
            } else {
                let line = BufReader::new(ui.stdout.take().unwrap())
                    .lines()
                    .next()
                    .unwrap()
                    .unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                assert!(once.consume(&request));
                assert!(!once.consume(&request));
                let ack = path.join(format!("{mode}.appended"));
                assert!(!ack.exists());
                let mut committer = Command::new(env::current_exe().unwrap())
                    .args(["--ignored", "--exact", "ask_live", "--nocapture"])
                    .env("STAGE_CHILD", &paths.home)
                    .env("RECOVER_CHILD", "yes")
                    .spawn()
                    .unwrap();
                for _ in 0..200 {
                    if ack.exists() || committer.try_wait().unwrap().is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                committer.kill().unwrap();
                assert_eq!(committer.wait().unwrap().signal(), Some(9));
                assert!(ack.exists());
                let recorded = fs::read_to_string(&log).unwrap();
                let delta = recorded.strip_prefix(&prior).unwrap();
                assert_eq!(delta.lines().count(), 1);
                let answer: Value = serde_json::from_str(delta).unwrap();
                assert_eq!(answer["id"], id);
                assert_eq!(answer["answer"], "ask_claude");
                assert_eq!(
                    review(&paths, &sid, id, ask, NOW, Decision::ConfirmSave),
                    Status::AlreadySaved
                );
                assert_eq!(fs::read_to_string(&log).unwrap(), recorded);
                writeln!(
                    writer,
                    "{}",
                    json!({"ticket":ticket,"version":1,"result":"Saved"})
                )
                .unwrap();
                proof["review"] = json!("AlreadySaved");
                proof["recordsAfterConfirmation"] = json!(1);
                proof["killedAfterAppend"] = json!(true);
            }
            fs::write(path.join(format!("{mode}.done")), "complete").unwrap();
            for _ in 0..130 {
                if path.join(format!("{mode}.seen")).exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = ui.kill();
            ui.wait().unwrap();
            assert_eq!(count(), keys);
            assert_eq!(fs::read_to_string(&journal).unwrap(), claim);
        }
        fs::write(
            path.join(format!("{mode}.json")),
            serde_json::to_vec_pretty(&proof).unwrap(),
        )
        .unwrap();
        return;
    }
    let native = mode.starts_with("rune") && !reject;
    let ans = if native {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};
        assert_eq!(
            env::var("CSR_COMPANION_RENDERER").as_deref(),
            Ok("rune-v3-test")
        );
        let ticket = uuid::Uuid::new_v4().to_string();
        let id = act["dream"].as_str().unwrap();
        assert!(!p.ask_displayed_dream("incorrect-id", ask, NOW));
        assert!(!p.ask_displayed_dream(id, "tampered preview", NOW));
        let expected = json!({"version":1,"ticket":ticket,"id":id,"action":"ask_claude","source":if pointer{"pointer"}else{"keyboard"}});
        let mut forged = expected.clone();
        forged["ticket"] = json!("stale");
        let mut invalid = Ticket(Some(expected.clone()));
        assert!(!invalid.consume(&forged));
        assert!(!invalid.consume(&expected));
        let saved = std::mem::take(&mut p.acts);
        let mut stale = Ticket(Some(expected.clone()));
        assert!(stale.consume(&expected));
        assert!(!p.ask_displayed_dream(id, ask, NOW));
        p.acts = saved;
        assert!(!stale.consume(&expected));
        assert_eq!(fs::read_to_string(&log).unwrap(), prior);
        let mut once = Ticket(Some(expected));
        let mut child = Command::new(env::var_os("PROBE_RUNE").unwrap())
            .env_remove("HERDR_SOCKET_PATH")
            .env_remove("CSR_ASK_SOCKET")
            .env_remove("PROBE_SESSION")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut writer = child.stdin.take().unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        writeln!(
            writer,
            "{}",
            json!({"version":1,"ticket":ticket,"id":id,"draft":ask})
        )
        .unwrap();
        fs::write(path.join(format!("{mode}.pid")), child.id().to_string()).unwrap();
        let line = reader.lines().next().expect("no action").unwrap();
        let e: Value = serde_json::from_str(&line).unwrap();
        assert!(once.consume(&e));
        assert!(!once.consume(&e));
        eprintln!("forged, stale frame and replay refused");
        let done = p.ask_displayed_dream(id, ask, NOW);
        writeln!(
            writer,
            "{}",
            json!({"version":1,"ticket":ticket,"result":p.sent[3]})
        )
        .unwrap();
        fs::write(path.join(format!("{mode}.done")), p.sent[3].to_string()).unwrap();
        for _ in 0..100 {
            if path.join(format!("{mode}.seen")).exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = child.kill();
        child.wait().unwrap();
        done
    } else if pointer {
        p.click(row, col, NOW)
    } else {
        p.key("4")
    };
    eprintln!("result={:?}", p.sent);
    assert!(ans);
    let after = fs::read_to_string(&log).unwrap();
    let added = after.strip_prefix(&prior).unwrap();
    if reject {
        assert_eq!(added, "");
        assert_eq!(p.sent[1], false);
        return;
    }
    assert_eq!(p.sent[1], true);
    assert_eq!(added.lines().count(), 1);
    let record: Value = serde_json::from_str(added).unwrap();
    assert_eq!(record["answer"], "ask_claude");
    assert_eq!(record["id"], act["dream"]);
    let first = p.sent.clone();
    if native {
        p.ask_displayed_dream(act["dream"].as_str().unwrap(), ask, NOW + 0.1);
    } else {
        p.click(row, col, NOW + 0.1);
    }
    assert_eq!(fs::read_to_string(&log).unwrap(), after);
    let mut q = Pane::new(paths.clone(), &a);
    q.pixels = pixels;
    if pixels {
        q.enable_cards();
    }
    q.frame(cols, rows, NOW + 1.);
    assert!(q.acts.values().all(|a| a["dream"] != act["dream"]));
    assert_eq!(fs::read_to_string(&log).unwrap(), after);
    let proof = json!({"renderer":if native{"rune"}else if pixels{"png"}else{"text"},"input":if pointer{"pointer"}else{"key-4"},
        "cell":[row,col],"pictures":p.placed.len(),"result":first,"persisted":record,
        "after_duplicate":p.sent,"reopened":true});
    fs::write(
        path.join(format!("{mode}.json")),
        serde_json::to_vec_pretty(&proof).unwrap(),
    )
    .unwrap();
}
