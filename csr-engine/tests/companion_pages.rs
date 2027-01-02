//! The in-place figure and retained summary/threads endpoints through Pane::frame and the CLI.
//! Golden updates use the real Rust top frame; the info endpoint is retired.
use csr_engine::companion::{cli::PaneArgs, pane::Pane, paths::Paths};
use std::{fs, path::PathBuf};

const NOW: f64 = 1792320000.;

fn utc() {
    std::env::set_var("TZ", "UTC");
}
fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/companion")
}
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
fn home() -> (tempfile::TempDir, Paths) {
    let d = tempfile::tempdir().unwrap();
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let e = entry.unwrap();
            if e.file_type().unwrap().is_dir() {
                copy(&e.path(), &to.join(e.file_name()));
            } else {
                let bytes = fs::read(e.path()).unwrap();
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    let text = text.replace("<REPO>", &repo().to_string_lossy());
                    fs::write(to.join(e.file_name()), text).unwrap();
                } else {
                    fs::write(to.join(e.file_name()), &bytes).unwrap();
                }
            }
        }
    }
    copy(&fixture().join("home"), d.path());
    let paths = Paths::new(d.path().into());
    // *.db is gitignored, so the DB is built from home.sql, never copied.
    let _ = fs::remove_file(&paths.db);
    let con = rusqlite::Connection::open(&paths.db).unwrap();
    con.execute_batch(include_str!("fixtures/companion/home.sql"))
        .unwrap();
    con.execute(
        "update intent_events set transcript_path=?",
        [paths
            .projects
            .join("fixture/sess-now.jsonl")
            .to_string_lossy()
            .as_ref()],
    )
    .unwrap();
    // Pinned input: pane.py counts a chunk whose created_at is NULL as learned, the Rust session
    // read drops it. Real rows always carry created_at, so the fixture's one chunk is given one.
    con.execute(
        "update chunks set created_at=timestamp where id='chunk-now'",
        [],
    )
    .unwrap();
    for (id, file) in [(1, "csr-engine/src/main.rs"), (2, "csr-engine/src/lib.rs")] {
        con.execute(
            "update witness_ledger set file=?1 where id=?2",
            rusqlite::params![repo().join(file).to_string_lossy(), id],
        )
        .unwrap();
    }
    (d, paths)
}
fn args_for(page: &str, cols: usize, rows: usize, sid: &str) -> PaneArgs {
    use clap::Parser;
    #[derive(Parser)]
    struct TestArgs {
        #[command(flatten)]
        pane: PaneArgs,
    }
    TestArgs::parse_from([
        "test",
        "--repo",
        repo().to_str().unwrap(),
        "--frame",
        "--page",
        if page == "figure" { "main" } else { page },
        "--cols",
        &cols.to_string(),
        "--rows",
        &rows.to_string(),
        "--sid",
        sid,
    ])
    .pane
}

const SIZES: [(usize, usize); 2] = [(46, 30), (100, 40)];
const PAGES: [&str; 3] = ["figure", "summary", "threads"];

fn golden(name: &str) -> String {
    fs::read_to_string(fixture().join(name)).unwrap_or_else(|_| panic!("missing golden {name}"))
}
/// One frame of `page` for `sid`, with a thread opened when `open` is given.
fn draw(
    page: &str,
    sid: &str,
    (cols, rows): (usize, usize),
    pixels: bool,
    open: Option<&str>,
) -> (Pane, Vec<String>, tempfile::TempDir) {
    utc();
    let (home, paths) = home();
    let mut pane = Pane::new(paths, &args_for(page, cols, rows, sid));
    pane.pixels = pixels;
    if page == "figure" {
        pane.key("i");
    }
    if let Some(key) = open {
        pane.open = serde_json::json!(key);
    }
    let lines = pane.frame(cols, rows, NOW);
    if std::env::var_os("CSR_PAGE_UPDATE").is_some() {
        let tag = if sid == "sess-lost" { "lost-" } else { "" };
        let name = format!(
            "{}{}-{}{}{}x{}",
            if pixels { "pixels-" } else { "" },
            page,
            if open.is_some() { "open-" } else { "" },
            tag,
            cols,
            rows
        );
        fs::write(
            fixture().join(format!("{name}.txt")),
            lines.join("\n") + "\n",
        )
        .unwrap();
        let acts = pane
            .acts
            .iter()
            .map(|(r, a)| format!("{r}\t{a}\n"))
            .collect::<String>();
        fs::write(fixture().join(format!("{name}.acts.txt")), acts).unwrap();
        if pixels {
            fs::write(
                fixture().join(format!("{name}.pictures.txt")),
                pane.placed
                    .iter()
                    .map(|p| format!("{} {} {} {}\n", p.row, p.col, p.cols, p.rows))
                    .collect::<String>(),
            )
            .unwrap();
        }
    }
    (pane, lines, home)
}
fn acts_of(pane: &Pane) -> Vec<(usize, serde_json::Value)> {
    pane.acts.iter().map(|(r, a)| (*r, a.clone())).collect()
}
fn acts_golden(name: &str) -> Vec<(usize, serde_json::Value)> {
    golden(name)
        .lines()
        .map(|line| {
            let (row, json) = line.split_once('\t').unwrap();
            (row.parse().unwrap(), serde_json::from_str(json).unwrap())
        })
        .collect()
}
fn assert_same(actual: &[String], expected: &str, what: &str) {
    let actual = actual.join("\n") + "\n";
    assert_eq!(actual.lines().count(), expected.lines().count(), "{what}");
    for (i, (a, b)) in actual.lines().zip(expected.lines()).enumerate() {
        assert_eq!(a, b, "{what}, row {}", i + 1);
    }
    assert_eq!(actual, expected, "{what}");
}

#[test]
fn pixel_frames_are_byte_equal_to_pane_py_and_place_the_same_pictures() {
    for page in PAGES {
        for (tag, sid) in [("", "sess-now"), ("lost-", "sess-lost")] {
            for size in SIZES {
                let name = format!("pixels-{page}-{tag}{}x{}", size.0, size.1);
                let (pane, lines, _home) = draw(page, sid, size, true, None);
                assert_same(&lines, &golden(&format!("{name}.txt")), &name);
                assert_eq!(
                    acts_of(&pane),
                    acts_golden(&format!("{name}.acts.txt")),
                    "{name} acts"
                );
                let mut placed: Vec<String> = pane
                    .placed
                    .iter()
                    .map(|p| format!("{} {} {} {}", p.row, p.col, p.cols, p.rows))
                    .collect();
                let mut wanted: Vec<String> = golden(&format!("{name}.pictures.txt"))
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned)
                    .collect();
                placed.sort();
                wanted.sort();
                assert_eq!(placed, wanted, "{name} pictures");
            }
        }
    }
}
