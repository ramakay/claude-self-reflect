use super::*;
#[path = "edit_cases.rs"]
mod edits;
#[path = "journey_cases.rs"]
mod journeys;
#[path = "pane_home.rs"]
pub(crate) mod pane_home;
use pane_home::{args, state_home, NOW};
use rune::{Env, Runtime};
use std::collections::BTreeSet;

/// Advance the same logical time as the original settling loops. Only skip idle
/// frames if the runtime has no motion, pending frame or timed wake before the end.
pub(crate) fn settle_layout(rt: &mut Runtime<State>, frames: usize) {
    let step = 0.016;
    let end = rt.clock() + frames as f64 * step;
    for remaining in (1..frames).rev() {
        let changed = rt.step_headless(step);
        if !changed && !rt.animating() && rt.wake_deadline().is_none_or(|wake| wake > end) {
            rt.frame(remaining as f64 * step);
            return;
        }
    }
    // Paint the tested frame, even if a decorative loop is still moving.
    rt.frame(step);
}

fn pair(p: &Paths, cols: usize, rows: usize, light: bool) -> (Pane, Runtime<State>) {
    pair_mode(p, cols, rows, light, true)
}
fn pair_mode(
    p: &Paths,
    cols: usize,
    rows: usize,
    light: bool,
    pixels: bool,
) -> (Pane, Runtime<State>) {
    // As the panel sets it for itself (`companion::panel`); the same value in every case.
    let (name, value) = csr_engine::companion::panel::SETTINGS[0];
    std::env::set_var(name, value);
    let a = args(
        "main",
        if p.home.join(".test-codex").exists() {
            "codex:studio-case"
        } else {
            "sess-now"
        },
        cols,
        rows,
    );
    let create = || {
        let mut pane = Pane::new(p.clone(), &a);
        pane.pixels = pixels;
        if pixels {
            pane.enable_cards();
        }
        pane.theme = if light { Theme::Light } else { Theme::Dark };
        pane
    };
    let mut base = create();
    let mut rt = Runtime::new(
        classic(create(), cols, rows, NOW),
        view,
        (cols as f32 * CW, TOP + rows as f32 * CH),
        Env::new(!light, 1.),
    );
    rt.on_key = Some(input);
    rt.frame(0.);
    let lines = base.frame(cols, rows, NOW);
    compare(&base, &rt.state, &lines, "home");
    (base, rt)
}
/// These cases compare the native window with the terminal pane, which is the
/// Classic look. The unset default is Sage, so ask for Classic by name.
fn classic(pane: Pane, cols: usize, rows: usize, now: f64) -> State {
    let mut state = State::new(pane, cols, rows, Some(now));
    state.set_look(theme::Look::Classic);
    state
}

/// Start matrix cases directly in their asserted look. The other tests still exercise
/// `set_look` from the default, while the matrix need not render an unobserved Sage page first.
fn classic_case(name: &str, case: impl FnOnce()) {
    if std::env::var_os("CSR_CLASSIC_MATRIX_CASE").is_some() {
        return case();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("native_cases::{name}"), "--nocapture"])
        .env("CSR_CLASSIC_MATRIX_CASE", "1")
        .env("CSR_RUNE_THEME", "classic")
        .env_remove("CSR_RUNE_FLOW")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
}
fn compare(base: &Pane, s: &State, lines: &[String], tag: &str) {
    let p = &s.pane;
    assert_eq!(p.acts, base.acts, "{tag} action");
    assert_eq!(p.hit_rows(), base.hit_rows(), "{tag} regions");
    assert_eq!(p.ui_mark(), base.ui_mark(), "{tag} UI");
    assert_eq!(
        s.lines,
        lines
            .iter()
            .map(|t| plain(t).replace("\x1b[K", ""))
            .collect::<Vec<_>>(),
        "{tag} lines"
    );
    for (runs, raw) in s.runs.iter().zip(&s.lines) {
        assert_eq!(
            runs.iter().map(|r| r.value.as_str()).collect::<String>(),
            *raw,
            "{tag} styled content"
        );
    }
    assert_eq!(p.placed.len(), base.placed.len(), "{tag} placement");
    assert_eq!(
        s.layers.len(),
        base.placed.len() + base.arrival_overlays().len(),
        "{tag} layers"
    );
    for (layer, (raw, png)) in s.layers.iter().zip(p.placed.iter().zip(&base.placed)) {
        assert_eq!(
            (raw.row, raw.col, raw.rows, raw.cols),
            (png.row, png.col, png.rows, png.cols)
        );
        let pixels = image::load_from_memory(&png.png).unwrap().into_rgba8();
        if let Some(n) = &p.surface {
            assert!(raw.png.is_empty());
            assert_eq!(pixels.dimensions(), (n.width, n.height));
            assert!(
                pixels.as_raw().as_slice() == &*n.rgba,
                "{tag} RGBA mismatch"
            );
            assert!(Arc::ptr_eq(&n.rgba, &layer.data));
            assert_eq!(p.encodes, 0);
        } else {
            assert_eq!(raw.png, png.png)
        }
    }
}
fn key(base: &mut Pane, rt: &mut Runtime<State>, k: &str) {
    let ev = match k {
        "enter" => Key::Enter,
        "escape" => Key::Escape,
        "down" => Key::Down,
        "up" => Key::Up,
        "right" => Key::Right,
        "left" => Key::Left,
        _ => Key::Text(k.to_owned()),
    };
    let old = rt.state.stamp;
    rt.key(KeyEvent {
        key: ev,
        mods: Default::default(),
    });
    rt.frame(0.016);
    assert!(rt.state.stamp > old, "key did not reach Rune: {k}");
    assert!(base.key(k));
    let lines = base.frame(rt.state.cols, rt.state.rows, NOW);
    compare(base, &rt.state, &lines, k);
}
fn click(base: &mut Pane, rt: &mut Runtime<State>, row: usize, col: usize) {
    let x = (col as f32 + 0.5) * CW;
    let y = TOP + (row as f32 + 0.5) * CH;
    let old = rt.state.stamp;
    rt.pointer_down(x, y);
    rt.frame(0.016);
    rt.pointer_up(x, y);
    rt.frame(0.016);
    assert!(rt.state.stamp > old, "pointer failed at {row}:{col}");
    assert!(base.click(row, col, NOW));
    let lines = base.frame(rt.state.cols, rt.state.rows, NOW);
    compare(base, &rt.state, &lines, "click");
}
fn real_rune_pointer_and_navigation(spec: &str, required: &[usize], details: usize) {
    kitty::set_cell_override(Some((22, 40)));
    let mut seen = BTreeSet::new();
    let mut clicks = 0;
    {
        let (_home, paths) = if spec == "owner" {
            pane_home::owner_home()
        } else if spec == "codex" {
            state_home("08b-nothing")
        } else {
            state_home(spec)
        };
        let (_home, paths) = if spec == "codex" {
            let (tmp, p) = (_home, paths);
            std::fs::write(p.home.join(".test-codex"), "").unwrap();
            let record = json!({"kind":"look","at":NOW-12.,"session":"codex:studio-case","outcome":"none","confusing_claude":[{"line":"Wrong pane was selected.","evidence":"Turn 3: select the companion"}],"should_be":[{"kind":"skill","line":"Test every card.","evidence":"Turn 5: open details"}]});
            std::fs::write(p.keep.join("dreams.jsonl"), format!("{record}\n")).unwrap();
            (tmp, p)
        } else {
            (_home, paths)
        };
        let (mut base, mut rt) = pair(&paths, 44, 38, false);
        let hits = base.hit_rows();
        for (r, id) in hits {
            seen.insert(id.clone());
            click(&mut base, &mut rt, r, 17);
            clicks += 1;
            assert_eq!(
                rt.state.pane.click_target(r, 17)["popup"],
                true,
                "detail missing {id}"
            );
            for k in ["down", "up", "right", "left", "escape"] {
                key(&mut base, &mut rt, k)
            }
            eprintln!("detail {spec} {id} row={r}");
        }
        for k in [
            "b", "b", "T", "escape", "N", "escape", "G", "escape", "e", "n", "escape", "o",
            "escape",
        ] {
            key(&mut base, &mut rt, k)
        }
        for (i, (_, k)) in NAV.iter().enumerate().skip(1) {
            let pt = (8. + (44. * CW - 16.) * (i as f32 + 0.5) / 6., 57.);
            rt.pointer_down(pt.0, pt.1);
            rt.pointer_up(pt.0, pt.1);
            rt.frame(0.016);
            base.key(k);
            let lines = base.frame(44, 38, NOW);
            compare(&base, &rt.state, &lines, "tab");
            key(&mut base, &mut rt, "escape");
            clicks += 1;
        }
    }
    eprintln!(
        "pointer {spec} routes={clicks} distinct details={}",
        seen.len()
    );
    assert_eq!(clicks, details + NAV.len() - 1);
    for i in required {
        assert!(
            seen.contains(&format!("observe:{i}:0")),
            "missing observation type {i}: {seen:?}"
        )
    }
}

// Each fixture runs the same full pointer/key journey. The observation kinds
// required by the original union assertion are checked where the old run saw them.
macro_rules! pointer_navigation_cases {
    ($(($name:ident, $spec:literal, $kinds:expr, $details:literal)),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                classic_case(stringify!($name), || real_rune_pointer_and_navigation($spec, $kinds, $details));
            }
        )+
        #[test]
        fn pointer_navigation_partitions() {
            let fixtures = [$($spec),+];
            assert_eq!(fixtures, ["02-running", "05-compacting", "06-after", "08b-nothing",
                "15-fresh-start", "owner", "codex", "13-flat", "14-soak"]);
            let kinds: [&[usize]; 9] = [$($kinds),+];
            let covered: BTreeSet<_> = kinds.into_iter().flatten().copied().collect();
            assert_eq!(covered, (0..4).collect());
            assert_eq!([$($details),+].into_iter().sum::<usize>() + fixtures.len() * (NAV.len() - 1), 75);
        }
    };
}
pointer_navigation_cases!(
    (pointer_running, "02-running", &[2], 5),
    (pointer_compacting, "05-compacting", &[2], 5),
    (pointer_after, "06-after", &[], 0),
    (pointer_nothing, "08b-nothing", &[2, 3], 7),
    (pointer_fresh, "15-fresh-start", &[], 0),
    (pointer_owner, "owner", &[], 0),
    (pointer_codex, "codex", &[0, 1], 8),
    (pointer_flat, "13-flat", &[2], 5),
    (pointer_soak, "14-soak", &[], 0),
);
const MATRIX_KEYS: [&str; 11] = ["", "v", "i", "t", "l", "d", "g", "a", "e", "T", "N"];

fn native_pixel_cases(cols: usize, rows: usize, cell: (u32, u32), light: bool, expected: usize) {
    let (mut frames, mut direct, mut fallback) = (0, 0, 0);
    kitty::set_cell_override(Some(cell));
    for pixels in [true, false] {
        for k in MATRIX_KEYS {
            let (_home, paths) = state_home("02-running");
            let (mut base, mut rt) = pair_mode(&paths, cols, rows, light, pixels);
            if !k.is_empty() {
                rt.state.fixed = Some(NOW + 1.);
                rt.key(KeyEvent {
                    key: Key::Text(k.into()),
                    mods: Default::default(),
                });
                rt.frame(0.016);
                assert!(base.key(k));
                let lines = base.frame(cols, rows, NOW + 1.);
                compare(&base, &rt.state, &lines, k);
            }
            if !pixels {
                assert!(rt.state.layers.is_empty());
            }
            frames += 1;
            if rt.state.pane.surface.is_some() {
                direct += 1
            } else {
                fallback += 1
            }
        }
    }
    eprintln!("matrix {cols}x{rows} light={light} total={frames} raw={direct} other={fallback}");
    assert_eq!(frames, 22);
    assert_eq!(direct, expected);
}

macro_rules! native_pixel_matrix {
    ($(($light:ident, $dark:ident, $cols:literal, $rows:literal, $cell:expr, $direct:literal)),+ $(,)?) => {
        $(
            #[test]
            fn $light() {
                classic_case(stringify!($light), || native_pixel_cases($cols, $rows, $cell, true, $direct));
            }
            #[test]
            fn $dark() {
                classic_case(stringify!($dark), || native_pixel_cases($cols, $rows, $cell, false, $direct));
            }
        )+
        #[test]
        fn native_pixel_matrix_partitions() {
            let sizes = [$(($cols, $rows, $cell)),+];
            assert_eq!(sizes.len() * 2 * 2 * MATRIX_KEYS.len(), 308);
            assert_eq!(sizes.into_iter().collect::<BTreeSet<_>>().len(), 7);
            assert_eq!([$($direct),+].into_iter().sum::<usize>() * 2, 114);
        }
    };
}
native_pixel_matrix!(
    (pixel_35x30_light, pixel_35x30_dark, 35, 30, (26, 58), 11),
    (pixel_44x30_light, pixel_44x30_dark, 44, 30, (16, 34), 11),
    (pixel_26x58_light, pixel_26x58_dark, 26, 58, (16, 34), 0),
    (pixel_35x20_light, pixel_35x20_dark, 35, 20, (26, 58), 11),
    (pixel_60x24_light, pixel_60x24_dark, 60, 24, (16, 34), 11),
    (pixel_30x16_light, pixel_30x16_dark, 30, 16, (16, 34), 2),
    (pixel_32x16_light, pixel_32x16_dark, 32, 16, (16, 34), 11),
);

// Opt-in because it requires a private copy of the same Studio session in each arm.
#[test]
#[ignore]
fn producer() {
    use std::{hint::black_box, io};
    let paths = Paths::from_env();
    assert!(paths.home.join(".csr-rune-review").is_file());
    assert_eq!(env::var("HERDR_BIN_PATH").unwrap(), "/usr/bin/false");
    let sid = env::var("CSR_TEST_SESSION").unwrap();
    let start: f64 = env::var("CSR_TEST_NOW").unwrap().parse().unwrap();
    let arm = env::var("CSR_TEST_PRODUCER").unwrap();
    assert!(matches!(arm.as_str(), "png" | "rune"));
    kitty::set_cell_override(Some((22, 40)));
    let a = args("main", &sid, 44, 38);
    let mut pane = Pane::new(paths, &a);
    pane.pixels = true;
    pane.enable_cards();
    pane.theme = Theme::Dark;
    let mut cut = kitty::BandCache::default();
    let mut drawn = None;
    let mut png = None;
    let mut rt = None;
    if arm == "rune" {
        let mut r = Runtime::new(
            classic(pane, 44, 38, start),
            view,
            (W, H),
            Env::new(true, 1.),
        );
        r.on_key = Some(input);
        r.frame(0.);
        rt = Some(r);
    } else {
        png = Some(pane)
    }
    fn barrier(tag: &str) {
        println!("\nREADY {tag}");
        io::stdout().flush().unwrap();
        let mut msg = String::new();
        assert!(io::stdin().read_line(&mut msg).unwrap() > 0);
    }
    let mut run = |k: &str, now: f64| {
        let t = Instant::now();
        let refreshed;
        let p = if let Some(r) = &mut rt {
            r.state.fixed = Some(now);
            if k.is_empty() {
                refreshed = r.state.pane.due(now);
                if refreshed {
                    r.state.draw("due");
                    r.frame(0.016);
                }
            } else {
                refreshed = true;
                let old = r.state.stamp;
                r.key(KeyEvent {
                    key: if k == "escape" {
                        Key::Escape
                    } else {
                        Key::Text(k.into())
                    },
                    mods: Default::default(),
                });
                r.frame(0.016);
                assert!(r.state.stamp > old);
            }
            &r.state.pane
        } else {
            let p = png.as_mut().unwrap();
            refreshed = if k.is_empty() {
                p.due(now)
            } else {
                assert!(p.key(k));
                true
            };
            if refreshed {
                let rows = p.frame(44, 38, now);
                let (paint, next) = kitty::repaint_layered(
                    drawn.as_ref(),
                    44,
                    38,
                    rows,
                    cut.update(&p.placed, p.bridge_bands()),
                    p.arrival_overlays(),
                );
                black_box(paint);
                drawn = Some(next);
            }
            &*p
        };
        let us = t.elapsed().as_micros();
        (us, refreshed, p.encodes, p.rasters, p.hit_rows().len())
    };
    let keys = [
        "v", "escape", "l", "escape", "t", "escape", "d", "escape", "g", "escape", "b", "b",
    ];
    for k in keys {
        run(k, start);
    }
    let mut records = Vec::new();
    for phase in ["idle", "busy"] {
        barrier(phase);
        let count = if phase == "idle" { 16 } else { 48 };
        let t = Instant::now();
        for i in 0..count {
            let (tag, k, now) = if phase == "idle" {
                std::thread::sleep(
                    (t + Duration::from_millis((i + 1) as u64 * 500))
                        .saturating_duration_since(Instant::now()),
                );
                ("poll", "", start + (i + 1) as f64 * 0.5)
            } else {
                ("input", keys[i % keys.len()], start + 8.)
            };
            let (us, refresh, encodes, rasters, hits) = run(k, now);
            records.push((tag, k, us, refresh, encodes, rasters, hits));
        }
    }
    barrier("stop");
    println!("DATA {}", serde_json::to_string(&records).unwrap());
}

pub(crate) fn isolate_room(p: &Paths) {
    use csr_engine::bridge::{
        item::{ItemKind, Origin, Provider, Trust},
        scope,
        store::{self, BridgeStore, PublishRequest},
    };
    scope::set_enabled(&p.keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&pane_home::repo(), Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&p.keep)).unwrap();
    let host = Origin {
        provider: Provider::Claude,
        session: "sess-now".into(),
        worktree: worktree.clone(),
    };
    let peer = Origin {
        provider: Provider::Codex,
        session: "0a21f000-fixture-codex".into(),
        worktree,
    };
    for o in [&host, &peer] {
        store::explicit_join(&store, &room, o, None, NOW - 100.).unwrap();
    }
    store
        .begin_turn(
            &room,
            &peer,
            "active",
            Some("Review the companion"),
            NOW - 60.,
        )
        .unwrap();
    for (kind, name, at) in [
        (ItemKind::Decision, "Choose release time", NOW - 4.),
        (ItemKind::Blocker, "Resolve fixture path", NOW - 2.),
    ] {
        store
            .publish(
                PublishRequest {
                    room: room.clone(),
                    origin: peer.clone(),
                    kind,
                    summary: name.into(),
                    data: json!({}),
                    to: Some("sess-now".into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: name.into(),
                    caused_by: None,
                    observed_at: at,
                    ttl_secs: None,
                },
                Some(&p.keep),
            )
            .unwrap();
    }
}

#[test]
fn derived_goals_switch_sources() {
    use csr_engine::bridge::{
        goals::store::Proposal,
        scope::{self, folder_rooms},
        store::{self, BridgeStore},
    };
    use std::fs;
    let (_home, p) = state_home("02-running");
    // The pane fixture is inside the checkout. Named rooms must be outside any git tree.
    let external = tempfile::tempdir().unwrap();
    let parent = external.path().join("room-a");
    let child = parent.join("room-b");
    fs::create_dir_all(&child).unwrap();
    let parent = parent.canonicalize().unwrap();
    let child = child.canonicalize().unwrap();
    let a = folder_rooms::folder_room_id(&parent);
    let b = folder_rooms::folder_room_id(&child);
    let rooms = p.keep.join(folder_rooms::FILE);
    scope::set_enabled(&p.keep, true, "test", &[]).unwrap();
    fs::write(&rooms, parent.to_str().unwrap()).unwrap();
    let db = BridgeStore::open(&store::default_path(&p.keep)).unwrap();
    for (room, scope, title) in [
        (&a, "project", "Old goal"),
        (&a, "release-2.0.0", "Next release"),
        (&b, "project", "Other room"),
    ] {
        db.propose_goal(
            room,
            &Proposal {
                scope,
                title,
                actor: "Charter",
                origin: "Test charter",
                alias: title,
                shared: false,
                candidate: true,
                criterion: "",
            },
        )
        .unwrap();
    }
    let mut opts = args("main", "sess-now", 35, 30);
    opts.repo = child.clone();
    let mut pane = Pane::new(p.clone(), &opts);
    pane.pixels = false;
    let mut r = Runtime::new(
        classic(pane, 35, 30, NOW),
        view,
        (35. * CW, TOP + 30. * CH),
        Env::new(true, 1.),
    );
    r.frame(0.);
    let check = |s: &State, title: &str| {
        let (goals, _, open) = s.pane.native_goals();
        assert!(
            !open,
            "goal sheet remained open before {title}; room={:?}",
            s.pane.native_goal_room()
        );
        assert_eq!(goals.unwrap().len(), 1, "expected {title}");
        assert_eq!(goals.unwrap()[0].title, title);
        assert!(!s.pane.editing_goal());
    };
    check(&r.state, "Old goal");
    r.state.key("G");
    r.state.key("enter");
    r.state.key("down");
    r.state.key("enter");
    assert!(r.state.pane.editing_goal());
    csr_engine::bridge::goals::derive::charter::select(&db, &p.keep, &a, &parent, "2.0.0").unwrap();
    r.state.key("enter");
    r.frame(0.);
    check(&r.state, "Next release");
    assert!(!r.state.lines.join(" ").contains("Old goal"));
    r.state.key("G");
    r.state.key("enter");
    fs::write(&rooms, child.to_str().unwrap()).unwrap();
    r.state.key("enter");
    r.frame(0.);
    check(&r.state, "Other room");
    assert!(!r.state.lines.join(" ").contains("Next release"));
    r.state.key("G");
    r.state.key("enter");
    scope::set_enabled(&p.keep, false, "test", &[]).unwrap();
    r.state.key("enter");
    assert!(!r.state.pane.native_goal_room());
    assert!(r.state.pane.native_goals().0.is_none());
    assert!(!r.state.pane.native_goals().2);
    for (room, scope) in [(&a, "project"), (&a, "release-2.0.0"), (&b, "project")] {
        let all = db.goals(room, scope, false).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].feedback, "candidate");
    }
}
