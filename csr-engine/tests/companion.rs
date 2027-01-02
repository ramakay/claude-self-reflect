use csr_engine::companion::{cli::PaneArgs, pane::Pane, paths::Paths};
use std::{fs, path::PathBuf, process::Command};
#[path = "support/brief_fixture.rs"]
mod brief_fixture;
#[path = "support/companion_golden.rs"]
mod companion_golden;
use companion_golden::KITTY;
#[path = "support/exec_script.rs"]
mod exec_script;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/companion")
}
fn home() -> (tempfile::TempDir, Paths) {
    let d = tempfile::tempdir().unwrap();
    let source = fixture().join("home");
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let e = entry.unwrap();
            if e.file_type().unwrap().is_dir() {
                copy(&e.path(), &to.join(e.file_name()));
            } else {
                let bytes = fs::read(e.path()).unwrap();
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .parent()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    fs::write(to.join(e.file_name()), text.replace("<REPO>", &repo)).unwrap();
                } else {
                    fs::write(to.join(e.file_name()), &bytes).unwrap();
                }
            }
        }
    }
    copy(&source, d.path());
    let paths = Paths::new(d.path().into());
    // *.db is gitignored, so the DB is built from home.sql, never copied.
    let _ = fs::remove_file(&paths.db);
    let con = rusqlite::Connection::open(&paths.db).unwrap();
    con.execute_batch(include_str!("fixtures/companion/home.sql"))
        .unwrap();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    con.execute(
        "update intent_events set transcript_path=?",
        [paths
            .projects
            .join("fixture/sess-now.jsonl")
            .to_string_lossy()
            .as_ref()],
    )
    .unwrap();
    for (id, file) in [(1, "csr-engine/src/main.rs"), (2, "csr-engine/src/lib.rs")] {
        con.execute(
            "update witness_ledger set file=?1 where id=?2",
            rusqlite::params![repo.join(file).to_string_lossy(), id],
        )
        .unwrap();
    }
    (d, paths)
}
/// The home the main-*.txt goldens were drawn from: pane.py's draw_main over a hand-built data dict with no
/// agents and no Codex runs (oracle.py). In flight is checked in companion_frame.rs, in the rich world.
fn bare_home() -> (tempfile::TempDir, Paths) {
    let (d, paths) = home();
    let _ = fs::remove_dir_all(d.path().join(".codex"));
    let _ = fs::remove_dir_all(paths.keep.join("agents"));
    // ... and no compaction of CSR's, so no "this session:" row under the masthead (the rich world checks it)
    let dreams = paths.keep.join("dreams.jsonl");
    let kept: String = fs::read_to_string(&dreams)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.contains("\"kind\": \"compact\""))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&dreams, kept).unwrap();
    (d, paths)
}
fn args(page: &str, cols: usize, rows: usize) -> PaneArgs {
    use clap::Parser;
    #[derive(Parser)]
    struct TestArgs {
        #[command(flatten)]
        pane: PaneArgs,
    }
    TestArgs::parse_from([
        "test",
        "--repo",
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_str()
            .unwrap(),
        "--frame",
        "--page",
        page,
        "--cols",
        &cols.to_string(),
        "--rows",
        &rows.to_string(),
        "--sid",
        "sess-now",
    ])
    .pane
}

fn assert_picture(name: &str, pixmap: tiny_skia::Pixmap) {
    use csr_engine::companion::render::raster;
    let expected = image::open(fixture().join("pictures").join(format!("{name}.png")))
        .unwrap()
        .to_rgba8();
    let actual = image::load_from_memory(&raster::png(&pixmap).unwrap())
        .unwrap()
        .to_rgba8();
    assert_eq!(
        actual.dimensions(),
        expected.dimensions(),
        "{name} dimensions"
    );
    let difference: f64 = actual
        .as_raw()
        .iter()
        .zip(expected.as_raw())
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).abs())
        .sum::<f64>()
        / actual.as_raw().len() as f64;
    // 4/255 allows 1x AA versus Pillow's 2x Lanczos edges, and font hinting,
    // while rejecting missing shapes, wrong grounds and misplaced chart data.
    let threshold = 4.;
    eprintln!("pixel difference: {name}: {difference:.4}, threshold {threshold}");
    assert!(
        difference < threshold,
        "{name}: {difference:.4} >= {threshold}"
    );
}
#[test]
fn pictures_match_pillow_dimensions_and_pixels() {
    use csr_engine::companion::render::{raster::*, text};
    let facts: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/companion/pictures.json")).unwrap();
    let cell = (16, 34);
    let backs = text::dark_steps(3);
    let ground = text::tint("last", 0.07);
    let fonts = csr_engine::companion::sources::picture_fonts();
    let f = SessionFacts::from_value(&facts["session"], 2030.);
    assert_picture("session-rich", session(&f, 40, cell, &backs).unwrap());
    assert_picture("session-light", session(&f, 40, cell, &[]).unwrap());
    assert_picture(
        "last-rich",
        last(&LastFacts::from_value(&facts["last"]), 43, 3, cell, ground).unwrap(),
    );
    // These three draw text. Their goldens are in the Mac's Menlo, as the pane draws
    // them; where Menlo is missing (Linux CI) the text comes from another font.
    let menlo = std::path::Path::new("/System/Library/Fonts/Menlo.ttc").exists();
    if !menlo {
        eprintln!("pixel difference: payback, paid, context: skipped, no Menlo");
    }
    for name in ["payback", "paid"].into_iter().filter(|_| menlo) {
        assert_picture(
            name,
            payback(
                &PaybackFacts::from_value(&facts[name]),
                40,
                5,
                cell,
                ground,
                fonts,
            )
            .unwrap(),
        );
    }
    if menlo {
        assert_picture(
            "context",
            context(
                &ContextFacts::from_value(&facts["context"]),
                40,
                3,
                cell,
                &backs,
                fonts,
            )
            .unwrap(),
        );
    }
    for name in [
        "session",
        "touching",
        "risk",
        "rules",
        "dreams",
        "memory",
        "changed",
        "remembered",
        "kept",
        "story",
        "coach",
        "told",
        "last",
        "todos",
        "compacted",
        "flight",
        "earlier",
        "lost",
    ] {
        assert_picture(
            &format!("iso-{name}"),
            iso(name, cell, [text::tint(name, 0.10), text::tint(name, 0.07)]).unwrap(),
        );
    }
    assert_picture("emblem", emblem(cell, [backs[0], backs[1]]).unwrap());
    assert_picture("logo", logo(cell, backs[0]).unwrap());
}

#[test]
fn png_mode_writes_the_oracle_session_and_screen_without_touching_home() {
    // No keychain read and no network, in this process's frames and the child's: the month-spend
    // fetch writes api-cost.json under HOME.
    std::env::set_var("CSR_ADMIN_COST", "off");
    let (_home, paths) = bare_home();
    let output = tempfile::tempdir().unwrap();
    fn snapshot(root: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn visit(
            root: &std::path::Path,
            at: &std::path::Path,
            found: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
        ) {
            for entry in fs::read_dir(at).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    visit(root, &entry.path(), found);
                } else {
                    found.insert(
                        entry.path().strip_prefix(root).unwrap().into(),
                        fs::read(entry.path()).unwrap(),
                    );
                }
            }
        }
        let mut found = std::collections::BTreeMap::new();
        visit(root, root, &mut found);
        found
    }
    let before = snapshot(&paths.home);
    let out = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .env("HOME", &paths.home)
        .envs(KITTY)
        .env_remove("CSR_COMPANION_PIXELS")
        .env("CSR_COMPANION_NOW", "1792320000")
        .args([
            "companion",
            "pane",
            "--repo",
            args("main", 46, 30).repo.to_str().unwrap(),
            "--sid",
            "sess-now",
            "--png",
            output.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("{}\n", output.path().display())
    );
    let actual = fs::read_to_string(output.path().join("screen.txt")).unwrap();
    let mut screen_args = args("main", 44, 30);
    screen_args.png = Some(output.path().into());
    let mut screen_pane = Pane::new(paths.clone(), &screen_args);
    screen_pane.pixels = true;
    let expected = screen_pane.frame(44, 30, 1792320000.).join("\n") + "\n";
    assert_eq!(actual, expected);
    let actual = image::open(output.path().join("session.png"))
        .unwrap()
        .to_rgba8();
    let expected = image::open(fixture().join("pictures/session.png"))
        .unwrap()
        .to_rgba8();
    assert_eq!(actual.dimensions(), expected.dimensions());
    let difference = actual
        .as_raw()
        .iter()
        .zip(expected.as_raw())
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).abs())
        .sum::<f64>()
        / actual.as_raw().len() as f64;
    eprintln!("pixel difference: session-export: {difference:.4}, threshold 4");
    assert!(difference < 4.);
    assert!(!paths.keep.join("seen").exists());
    assert!(!paths.keep.join("previous").exists());
    assert!(!paths.keep.join("panes").exists());
    assert!(!output.path().join("last.png").exists());
    use csr_engine::companion::render::{kitty, theme::Theme};
    let cell = kitty::cell_size();
    let check = |cols: usize, rows: usize| {
        for (name, theme) in [("dark", Theme::Dark), ("light", Theme::Light)] {
            let image = image::open(output.path().join(format!("instrument-{name}.png")))
                .unwrap()
                .to_rgba8();
            assert_eq!(
                image.dimensions(),
                (cols as u32 * cell.0, rows as u32 * cell.1)
            );
            let mut shot = args("main", cols, rows);
            shot.png = Some(output.path().into());
            let mut pane = Pane::new(paths.clone(), &shot);
            pane.theme = theme;
            pane.pixels = true;
            pane.enable_cards();
            let lines = pane.frame(cols, rows, 1792320000.);
            assert!(
                !pane.placed.is_empty(),
                "instrument must export actual pane pixels"
            );
            for placement in &pane.placed {
                assert!(placement.col + placement.cols <= cols);
                assert!(placement.row + placement.rows < rows);
                let source = image::load_from_memory(&placement.png).unwrap().to_rgba8();
                let source = image::imageops::resize(
                    &source,
                    placement.cols as u32 * cell.0,
                    placement.rows as u32 * cell.1,
                    image::imageops::FilterType::Lanczos3,
                );
                let mut expected = image::RgbaImage::from_pixel(
                    source.width(),
                    source.height(),
                    image::Rgba(theme.tokens().ground),
                );
                image::imageops::overlay(&mut expected, &source, 0, 0);
                let region = image::imageops::crop_imm(
                    &image,
                    placement.col as u32 * cell.0,
                    placement.row as u32 * cell.1,
                    source.width(),
                    source.height(),
                )
                .to_image();
                assert_eq!(region, expected, "placement pixels at {cols}x{rows} {name}");
            }
            assert!(lines.last().unwrap().contains("q "));
            let footer = image::imageops::crop_imm(
                &image,
                0,
                (rows as u32 - 1) * cell.1,
                image.width(),
                cell.1,
            )
            .to_image();
            assert!(
                footer.pixels().any(|p| p.0 != theme.tokens().ground),
                "footer text must be drawn"
            );
        }
    };
    check(44, 30);
    for (cols, rows) in [(44, 30), (60, 40)] {
        let out = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .env("HOME", &paths.home)
            .envs(KITTY)
            .env("CSR_COMPANION_NOW", "1792320000")
            .env_remove("CSR_COMPANION_PIXELS")
            .args([
                "companion",
                "pane",
                "--repo",
                args("main", cols, rows).repo.to_str().unwrap(),
                "--sid",
                "sess-now",
                "--png",
                output.path().to_str().unwrap(),
                "--cols",
                &cols.to_string(),
                "--rows",
                &rows.to_string(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        check(cols, rows);
    }
    assert_eq!(
        snapshot(&paths.home),
        before,
        "PNG export must leave HOME untouched"
    );
}

fn normalized(mut value: serde_json::Value, paths: &Paths) -> serde_json::Value {
    fn visit(v: &mut serde_json::Value, replacements: &[(&str, &str)]) {
        match v {
            serde_json::Value::Number(n) => *v = serde_json::Value::from(n.as_f64().unwrap()),
            serde_json::Value::String(s) => {
                for (from, to) in replacements {
                    *s = s.replace(from, to);
                }
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(|v| visit(v, replacements)),
            serde_json::Value::Object(o) => o.values_mut().for_each(|v| visit(v, replacements)),
            _ => (),
        }
    }
    let repo = args("main", 46, 30).repo;
    visit(
        &mut value,
        &[
            (paths.home.to_str().unwrap(), "<HOME>"),
            (repo.to_str().unwrap(), "<REPO>"),
        ],
    );
    value
}

fn hook(paths: &Paths, argv: &[&str], stdin: &str) -> std::process::Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .env("HOME", &paths.home)
        .env("CSR_COMPANION_NOW", "1792320000")
        .args(["companion", "pane", "--repo"])
        .arg(args("main", 46, 30).repo)
        .args(argv)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

mod relay {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Read, Write};

    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::time::{Duration, Instant};

    struct Serve {
        child: Child,
        lines: Option<BufReader<ChildStdout>>,
        sock: PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Drop for Serve {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// The version the relay posts: the engine checks it against its own build.
    const V: &str = env!("CARGO_PKG_VERSION");

    fn start(relay: &str, extra_env: &[(&str, &Path)]) -> Serve {
        let dir = tempfile::Builder::new().prefix("csr-t").tempdir().unwrap();
        let sock = dir.path().join("run/a.sock");
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        command
            .env("HOME", dir.path())
            .args(["companion", "serve", "--sock"])
            .arg(&sock)
            .args(["--relay", relay])
            .stdout(Stdio::piped());
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let mut child = command.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap());
        let mut first = String::new();
        lines.read_line(&mut first).unwrap();
        assert_eq!(first, "ready\n");
        Serve {
            child,
            lines: Some(lines),
            sock,
            _dir: dir,
        }
    }

    fn request(stream: &mut UnixStream, path: &str, body: &Value) -> Value {
        let body = body.to_string();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: csr\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
        assert!(head.starts_with("http/1.1 200"), "{head}");
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .unwrap()
            .trim()
            .parse::<usize>()
            .unwrap();
        let mut reply = vec![0u8; length];
        stream.read_exact(&mut reply).unwrap();
        serde_json::from_slice(&reply).unwrap()
    }

    fn post(sock: &Path, path: &str, body: &Value) -> Value {
        request(&mut UnixStream::connect(sock).unwrap(), path, body)
    }

    /// What the engine pushes on stdout, read apart so a test can wait for it with a time limit.
    fn listen(serve: &mut Serve) -> std::sync::mpsc::Receiver<Value> {
        let mut lines = serve.lines.take().unwrap();
        let (send, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                if lines.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let Ok(pushed) = serde_json::from_str(&line) else {
                    continue;
                };
                if send.send(pushed).is_err() {
                    break;
                }
            }
        });
        got
    }

    /// What Claude Code says to a call of the engine's: a long conversation, where an empty
    /// history pays a compaction back in 14 calls, the compactor on auto, a terminal to draw on;
    /// anything else nothing.
    fn said(call: &Value) -> Value {
        match call["m"].as_str().unwrap_or("") {
            "session.usage" => json!({ "startedAt": 0, "rateLimits": [],
                "context": { "tokens": 260_000, "window": 1_000_000, "percent": 26 } }),
            "config.list" => json!([{ "key": "csr-companion.autoCompact", "kind": "enum",
                "value": "auto" }]),
            "session.surfaces" => json!(["terminal"]),
            _ => Value::Null,
        }
    }

    /// A reply that holds calls is answered, and its answer too, until one holds none.
    fn settle(sock: &Path, mut reply: Value) -> Value {
        while let Some(calls) = reply["calls"].as_array() {
            let results: Vec<Value> = (calls.iter())
                .map(|call| json!({ "id": call["id"], "v": said(call) }))
                .collect();
            let body = json!({ "v": V, "id": reply["id"], "results": results });
            reply = post(sock, "/step", &body);
        }
        reply
    }

    /// Answer what the engine pushes until `done` holds, for at most ten seconds.
    fn pump(sock: &Path, pushed: &std::sync::mpsc::Receiver<Value>, done: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(10);
        while !done() && Instant::now() < limit {
            if let Ok(conversation) = pushed.recv_timeout(Duration::from_millis(20)) {
                settle(sock, conversation);
            }
        }
        assert!(done(), "the engine did not get there");
    }

    /// The text and the buttons (label, key) of a tree.
    fn drawn(tree: &Value, texts: &mut Vec<String>, buttons: &mut Vec<(String, String)>) {
        if tree["type"] == "Button" {
            let (label, key) = (&tree["props"]["label"], &tree["props"]["key"]);
            buttons.push((label.as_str().unwrap().into(), key.as_str().unwrap().into()));
        }
        for child in tree["children"].as_array().into_iter().flatten() {
            match child.as_str() {
                Some(text) => texts.push(text.to_string()),
                None => drawn(child, texts, buttons),
            }
        }
    }

    fn band(sock: &Path, sid: &str) -> Value {
        let e = json!({ "component": "AbovePrompt", "props": {}, "beneath": null });
        let reply = post(
            sock,
            "/event",
            &json!({ "v": V, "sid": sid, "cwd": "/repo", "k": "band", "e": e }),
        );
        settle(sock, reply)
    }

    fn press(sock: &Path, sid: &str, key: &str) -> Value {
        let body = json!({ "v": V, "sid": sid, "cwd": "/repo", "key": key, "requestId": "r1" });
        settle(sock, post(sock, "/press", &body))
    }

    fn button_of(tree: &Value, label: &str) -> String {
        let (mut texts, mut buttons) = (Vec::new(), Vec::new());
        drawn(tree, &mut texts, &mut buttons);
        let found = buttons.iter().find(|(shown, _)| shown == label);
        found
            .unwrap_or_else(|| panic!("no button {label} in {buttons:?}"))
            .1
            .clone()
    }

    #[test]
    fn the_band_draws_a_remembered_note_and_a_countdown_s_cancel_reaches_the_compactor() {
        use csr_engine::companion::store::{Store, MACHINE};
        let mut serve = start("1", &[]);
        let pushed = listen(&mut serve);
        let root = serve._dir.path().join(".claude-self-reflect/csr-companion");
        let store = Store::at(root.join("companion.db"));
        let note = json!({
            "id": "shift:src/hooks/mod.rs:ca5655a841fb:d8fe3a96", "kind": "shift",
            "file": "src/hooks/mod.rs",
            "line": "`dispatch_hook` in mod.rs changed in ca5655a on 09-17.",
            "title": "Your 09-14 work on dispatch_hook has changed since",
            "text": "On 09-14 you asked “switch to main”.", "sketch": [],
            "oid": "ca5655a841fb", "conversation": "d8fe3a96-e6f8", "at": 1,
        });
        let up = json!({ "kind": "offer", "note": note, "tag": "Heads up", "shownAt": 1,
            "promptsSurvived": 0 });
        store.set("s1", "view", &up).unwrap();

        // A session with a remembered note: the band draws the note and its buttons.
        let tree = band(&serve.sock, "s1");
        let (mut texts, mut buttons) = (Vec::new(), Vec::new());
        drawn(&tree["tree"], &mut texts, &mut buttons);
        assert!(texts.iter().any(|t| t == "Heads up · "), "{texts:?}");
        assert!(
            texts.iter().any(|t| t.contains("changed in ca5655a")),
            "{texts:?}"
        );
        let labels: Vec<&str> = buttons.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["Learn more", "Knew this already", "Dismiss"]);

        // Knew this already: the press is answered, and the note never shows again.
        let key = button_of(&tree["tree"], "Knew this already");
        assert_eq!(press(&serve.sock, "s1", &key), json!({}));
        assert_eq!(
            store.get(MACHINE, "known").unwrap().unwrap(),
            json!([note["id"]])
        );
        assert_eq!(store.get("s1", "view").unwrap(), None);
        assert_eq!(band(&serve.sock, "s1"), json!({}));
        assert_eq!(
            press(&serve.sock, "s1", &key),
            json!({}),
            "a late press is nothing"
        );

        // A turn that ends high on context, on auto: a countdown, with its Cancel on the band.
        let start = post(
            &serve.sock,
            "/event",
            &json!({ "v": V, "sid": "s2", "cwd": "/repo", "k": "start",
                "e": { "cwd": "/repo", "isInteractive": true } }),
        );
        settle(&serve.sock, start);
        let notify = |k: &str, e: Value| {
            let body = json!({ "v": V, "sid": "s2", "cwd": "/repo", "k": k, "e": e });
            post(&serve.sock, "/event", &body)
        };
        notify("turn_start", json!({ "text": "", "turnId": "t" }));
        notify(
            "stop",
            json!({ "stop_hook_active": false, "background_tasks": [] }),
        );
        let landed = "Done. Codex committed 6369e6b on the study branch; the gates are green.";
        notify(
            "turn_complete",
            json!({ "answer": landed, "durationMs": 1000, "isAborted": false, "turnId": "t",
                "reason": "answer" }),
        );
        let counting = || {
            store
                .get("s2", "compact")
                .ok()
                .flatten()
                .is_some_and(|v| v["kind"] == "countdown")
        };
        pump(&serve.sock, &pushed, counting);
        let tree = band(&serve.sock, "s2");
        let (mut texts, mut buttons) = (Vec::new(), Vec::new());
        drawn(&tree["tree"], &mut texts, &mut buttons);
        assert!(
            texts.iter().any(|t| t.starts_with("Compacting in")),
            "{texts:?}"
        );
        let key = button_of(&tree["tree"], "Cancel");
        assert_eq!(key, "compact-cancel");

        // The band's press goes to the compactor: the countdown is over, and the log says who.
        assert_eq!(press(&serve.sock, "s2", &key), json!({}));
        pump(&serve.sock, &pushed, || !counting());
        let log = root.join("dreams.jsonl");
        let cancelled = || {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            text.lines()
                .any(|l| l.contains("\"event\":\"cancel\"") && l.contains("\"by\":\"press\""))
        };
        pump(&serve.sock, &pushed, cancelled);
        let after = band(&serve.sock, "s2");
        let (mut texts, mut buttons) = (Vec::new(), Vec::new());
        drawn(&after["tree"], &mut texts, &mut buttons);
        assert!(
            !texts.iter().any(|t| t.starts_with("Compacting")),
            "{texts:?}"
        );
    }
}
