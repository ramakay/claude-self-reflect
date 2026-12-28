//! Reference-side results only. Running this target never certifies Rune.
#[path = "support/fake_herdr.rs"]
mod fake_herdr;
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::{
    pane::Pane,
    render::{
        instrument::{CARD_REGISTRY, SHOULD_BE_KINDS, STACKABLE},
        kitty::set_cell_override,
        theme::Theme,
    },
};
use pane_home::*;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

fn write(name: &str, value: Value) {
    if let Some(d) = env::var_os("CSR_REFERENCE_OUT") {
        let path = PathBuf::from(d).join(name);
        fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    }
}
#[test]
fn production_reference() {
    let _guard = fake_herdr::FakeHerdr::new("claude");
    let transport = _guard.dir.path().join("herdr");
    let mut observed = vec![];
    // Check pointer coordinates and direct keys against independent fresh stores.
    for (cols, rows) in [(35, 30), (44, 30), (76, 67)] {
        for pointer in [false, true] {
            for (index, expected) in [
                "helpful",
                "thought_of_it",
                "not_relevant",
                "ask_claude",
                "ask_claude",
            ]
            .iter()
            .enumerate()
            {
                let fail = index == 4;
                let digit = (index + 1).min(4);
                let (_home, paths) = state_home("02-running");
                let mut args = args("main", "sess-now", cols, rows);
                args.agent = Some("parity-target".into());
                let mut p = Pane::new(paths.clone(), &args);
                p.pixels = true;
                p.enable_cards();
                p.frame(cols, rows, NOW);
                let (r, act) = p
                    .acts
                    .iter()
                    .find(|(_, a)| a["dream"].is_string())
                    .expect("missing Dreamer target");
                let (row, act) = (*r, act.clone());
                let span = &act["spans"][digit - 1];
                assert_eq!(span[2], *expected);
                let lo = span[0].as_f64().unwrap();
                let hi = span[1].as_f64().unwrap();
                assert!(hi > lo);
                let col = ((lo + hi) / 2.) as usize;
                assert!(col < cols && row < rows);
                let log = paths.keep.join("dreams.jsonl");
                let prior = fs::read_to_string(&log).unwrap();
                let start = _guard.calls().len();
                if fail {
                    env::set_var("HERDR_BIN_PATH", "/usr/bin/false");
                }
                let ok = if pointer {
                    p.click(row, col, NOW)
                } else {
                    p.key(&digit.to_string())
                };
                env::set_var("HERDR_BIN_PATH", &transport);
                assert!(ok);
                let content = fs::read_to_string(&log).unwrap();
                let new = content.strip_prefix(&prior).expect("history overwritten");
                assert_eq!(new.lines().count(), 1, "must persist exactly one answer");
                let record: Value = serde_json::from_str(new.trim()).unwrap();
                assert_eq!(record["kind"], "answer");
                assert_eq!(record["id"], act["dream"]);
                assert_eq!(record["answer"], *expected);
                assert_eq!(record["by"], "pane");
                let calls = _guard.calls();
                let sends: Vec<_> = calls[start..]
                    .iter()
                    .filter(|s| s.starts_with("pane send-"))
                    .collect();
                let sent = digit == 4 && !fail;
                assert_eq!(sends.len(), usize::from(sent));
                if digit == 4 {
                    assert_eq!(p.sent[1], sent);
                }
                if sent {
                    assert!(sends[0].starts_with("pane send-text parity-target "));
                    let payload = act["send"]
                        .as_str()
                        .unwrap()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    assert!(!payload.is_empty());
                    assert_eq!(
                        sends[0].split_whitespace().collect::<Vec<_>>().join(" "),
                        format!("pane send-text parity-target {payload}")
                    );
                }
                let reopened = fs::read_to_string(&log).unwrap();
                let mut q = Pane::new(paths.clone(), &args);
                q.pixels = true;
                q.enable_cards();
                q.frame(cols, rows, NOW + 1.);
                assert_eq!(
                    reopened,
                    fs::read_to_string(&log).unwrap(),
                    "redraw mutated the log"
                );
                assert!(
                    q.acts.values().all(|a| a["dream"] != act["dream"]),
                    "answered item active after reopen"
                );
                assert_eq!(
                    _guard.calls().len(),
                    calls.len(),
                    "unexpected transport calls on reopen"
                );
                observed.push(json!({"size":[cols,rows],"input":if pointer{"pointer"}else{"key"},"digit":digit,
                    "at":[row,col],"answer":expected,"id":act["dream"],"reopened":true,
                    "transport":if fail{"rejected"}else if sent{"test_sink"}else{"none"},"send_count":sends.len()}));
            }
        }
    }
    assert_eq!(observed.len(), 30);
    write("answers.json", json!(observed));
    // The explicit reference export still writes the original single, ordered record.
    // In the ordinary suite, the matrix's size cases below are scheduled independently.
    if env::var_os("CSR_REFERENCE_OUT").is_some() {
        let frames: Vec<_> = REFERENCE_SIZES
            .iter()
            .flat_map(|&(cols, rows, cell)| reference_size(cols, rows, cell, false))
            .collect();
        assert_eq!(frames.len(), 308);
        assert!(frames.iter().any(|f| f["pictures"].as_u64().unwrap() > 0));
        let registry: Vec<_> = CARD_REGISTRY
            .iter()
            .map(|s| json!({"titles":s.titles,"tier":s.tier,"stack":s.stack}))
            .collect();
        write(
            "rendered.json",
            json!({"cards":registry,"stack":STACKABLE,"ideas":SHOULD_BE_KINDS,"frames":frames}),
        );
    }
}

const REFERENCE_KEYS: [&[&str]; 11] = [
    &[],
    &["v"],
    &["i"],
    &["t"],
    &["l"],
    &["d"],
    &["g"],
    &["a"],
    &["e"],
    &["T"],
    &["N"],
];

fn reference_size(cols: usize, rows: usize, cell: (u32, u32), unseen: bool) -> Vec<Value> {
    let mut frames = vec![];
    set_cell_override(Some(cell));
    for light in [true, false] {
        for pixels in [true, false] {
            for keys in REFERENCE_KEYS {
                frames.push(reference_case(
                    cols, rows, cell, light, pixels, keys, unseen,
                ));
            }
        }
    }
    set_cell_override(None);
    assert_eq!(frames.len(), 44);
    frames
}

fn reference_case(
    cols: usize,
    rows: usize,
    cell: (u32, u32),
    light: bool,
    pixels: bool,
    keys: &[&str],
    unseen: bool,
) -> Value {
    let (_home, paths) = state_home("02-running");
    let mut p = Pane::new(paths, &args("main", "sess-now", cols, rows));
    p.pixels = pixels;
    if pixels {
        p.enable_cards();
    }
    p.theme = if light { Theme::Light } else { Theme::Dark };
    let frame = |p: &mut Pane, now, unseen| {
        #[cfg(feature = "rune-native")]
        csr_engine::companion::render::unseen_page(unseen, || p.frame(cols, rows, now));
        #[cfg(not(feature = "rune-native"))]
        {
            let _ = unseen;
            p.frame(cols, rows, now);
        }
    };
    frame(&mut p, NOW, unseen);
    for k in keys {
        p.key(k);
        // The native usage route has different geometry, so keep that visible.
        frame(&mut p, NOW + 1., unseen && !matches!(*k, "v" | "i"));
    }
    let targets: BTreeMap<_, _> = p
        .acts
        .iter()
        .map(|(r, a)| {
            let mut target = json!({"key":a["key"]});
            for name in ["heart", "spans", "gauges", "stack", "keys"] {
                if !a[name].is_null() {
                    target[name] = a[name].clone();
                }
            }
            (*r, target)
        })
        .collect();
    let regions: Vec<_> = p
        .instrument_metrics
        .as_ref()
        .into_iter()
        .flat_map(|m| &m.cards)
        .map(|c| c.title)
        .collect();
    json!({"size":[cols,rows],"cell":cell,"light":light,"pixels_requested":pixels,
             "pictures":p.placed.len(),"keys":keys,"targets":targets,"hits":p.hit_rows(),"regions":regions})
}

fn reference_size_case(name: &str, cols: usize, rows: usize, cell: (u32, u32)) {
    // FakeHerdr changes process-wide routing state. Like the other panel cases,
    // give each independently scheduled size its own process and private sink.
    if env::var_os("CSR_REFERENCE_SIZE_CASE").is_none() {
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("CSR_REFERENCE_SIZE_CASE", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let _guard = fake_herdr::FakeHerdr::new("claude");
    // The complete matrix was checked against visible draws, including every metric,
    // before using this path. The explicit reference export above still renders pictures.
    let frames = reference_size(cols, rows, cell, true);
    if cols >= 32 {
        assert!(frames.iter().any(|f| f["pictures"].as_u64().unwrap() > 0));
    }
}

macro_rules! reference_matrix {
    ($(($name:ident, $cols:literal, $rows:literal, $cell:expr)),+ $(,)?) => {
        const REFERENCE_SIZES: [(usize, usize, (u32, u32)); 7] = [$(($cols, $rows, $cell)),+];
        $(
            #[test]
            fn $name() {
                reference_size_case(stringify!($name), $cols, $rows, $cell);
            }
        )+
        #[test]
        fn reference_matrix_partitions() {
            assert_eq!(REFERENCE_SIZES.len() * 2 * 2 * REFERENCE_KEYS.len(), 308);
            assert_eq!(REFERENCE_SIZES.into_iter().collect::<std::collections::BTreeSet<_>>().len(), 7);
        }
    };
}
reference_matrix!(
    (reference_35x30, 35, 30, (26, 58)),
    (reference_44x30, 44, 30, (16, 34)),
    (reference_26x58, 26, 58, (16, 34)),
    (reference_35x20, 35, 20, (26, 58)),
    (reference_60x24, 60, 24, (16, 34)),
    (reference_30x16, 30, 16, (16, 34)),
    (reference_32x16, 32, 16, (16, 34)),
);
fn collect(root: &Path, paths: &mut Vec<PathBuf>) {
    for e in fs::read_dir(root).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            collect(&e.path(), paths)
        } else if e.path().extension().is_some_and(|v| v == "rs") {
            paths.push(e.path())
        }
    }
}
#[test]
fn witness_source() {
    use ast_grep_core::{matcher::KindMatcher, tree_sitter::LanguageExt};
    use ast_grep_language::SupportLang;
    use codewitness::{Anchor, Auditor};
    let mut all = vec![];
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for folder in ["src/companion", "src/bridge", "src/hooks", "tests"] {
        collect(&root.join(folder), &mut all);
    }
    all.sort();
    let mut files = BTreeMap::new();
    let mut edges = vec![];
    let mut tests = vec![];
    for path in all {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .to_string();
        if rel.ends_with("rune_reference.rs") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        let stamp = Auditor::stamp_file_content(&Anchor::new(&rel), source.as_bytes()).unwrap();
        files.insert(rel.clone(), stamp.as_str().to_owned());
        let lang = SupportLang::Rust;
        let tree = lang.ast_grep(&source);
        let nodes = tree.root();
        for f in nodes.find_all(&KindMatcher::new("function_item", lang)) {
            let name = f.field("name").expect("function name").text().to_string();
            let start = f.start_pos().line() + 1;
            let before = source[..f.range().start]
                .lines()
                .rev()
                .take(5)
                .collect::<Vec<_>>()
                .join(" ");
            if before.contains("#[test]") || before.contains("#[tokio::test") {
                tests.push(json!([rel, start, name]));
                continue;
            }
            if !rel.starts_with("src/companion/") {
                continue;
            }
            let dispatcher = matches!(
                name.as_str(),
                "key"
                    | "popup_key"
                    | "click"
                    | "goal_key"
                    | "handle_goal_key"
                    | "map_key"
                    | "scroll"
                    | "bridge_action"
                    | "lost_click"
                    | "press_dreams_offer"
                    | "send_popup"
                    | "dismiss_popup"
                    | "footer_keys"
                    | "cta_keys"
                    | "open_sheet"
            );
            let r = f.range();
            if !dispatcher && !rel.ends_with("watch.rs") && !rel.contains("/pane_") {
                continue;
            }
            for kind in ["match_arm", "if_expression"] {
                for a in f.find_all(&KindMatcher::new(kind, lang)) {
                    if !r.contains(&a.range().start) {
                        continue;
                    }
                    let loc = a.start_pos().line() + 1;
                    let end = a.end_pos().line() + 1;
                    let anchor = Anchor::new(&rel)
                        .with_symbol(&name)
                        .with_span(loc as u32, end as u32);
                    let stamp = Auditor::stamp_file_content(&anchor, source.as_bytes()).unwrap();
                    let condition = a
                        .text()
                        .split(if kind == "match_arm" { "=>" } else { "{" })
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    edges.push(json!({"file":rel,"line":loc,"end":end,"function":name,"branch":condition,"stamp":stamp.as_str(),"dispatcher":dispatcher}));
                }
            }
        }
    }
    assert!(files.len() > 100 && edges.len() > 50 && tests.len() > 100);
    write(
        "witnesses.json",
        json!({"files":files,"branches":edges,"test_candidates":tests}),
    );
}
