use super::*;
#[test]
fn palette_cycle_is_reversible_in_seven_steps() {
    let mut look = Look::Classic;
    for v in ["tide", "folio", "orbit", "neon", "pulse", "sage", "classic"] {
        look = look.next();
        assert_eq!(look, Look::parse(v));
        assert_eq!(look.light(), ["folio", "pulse", "sage"].contains(&v));
    }
    assert_eq!(look, Look::Classic);
    assert_eq!(Look::parse("unknown"), Look::Classic);
}

#[test]
fn sage_is_the_unset_default_and_every_other_look_stays_selectable() {
    assert_eq!(Look::parse(""), Look::Sage);
    assert_eq!(Look::parse("  "), Look::Sage);
    for (value, look) in [
        ("classic", Look::Classic),
        ("sage", Look::Sage),
        ("moss", Look::Moss),
        ("sage-dark", Look::Moss),
        ("pulse", Look::Pulse),
        ("tide", Look::Tide),
    ] {
        assert_eq!(Look::parse(value), look, "{value}");
    }
    assert_eq!(Look::Sage.flip(), Look::Moss);
    assert_eq!(Look::Moss.flip(), Look::Sage);
    let mut dark = Look::Night;
    for look in [
        Look::Classic,
        Look::Tide,
        Look::Folio,
        Look::Orbit,
        Look::Neon,
        Look::Pulse,
        Look::Sage,
    ] {
        assert_ne!(look, Look::Moss, "the light cycle never turns dark");
    }
    for _ in 0..16 {
        dark = dark.next();
        if dark == Look::Moss {
            break;
        }
    }
    assert_eq!(Look::Clay.next(), Look::Moss);
    assert_eq!(Look::Moss.next(), Look::Night);
}

fn contrast(a: u32, b: u32) -> f64 {
    let lum = |v: u32| {
        let channel = |shift: u32| {
            let c = f64::from((v >> shift) & 255) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[test]
fn sage_text_reads_on_every_surface_it_is_painted_on() {
    for look in [Look::Sage, Look::Moss] {
        let p = look.palette();
        for (name, ink) in [
            ("body", p.fg),
            ("muted", p.dim),
            ("accent", p.accent),
            ("other", p.other),
        ] {
            for (ground_name, ground) in [("ground", p.bg), ("well", p.chip)] {
                let ratio = contrast(ink, ground);
                assert!(
                    ratio >= 4.5,
                    "{} {name} on {ground_name}: {ratio:.2}",
                    look.name()
                );
            }
        }
    }
    for fill in [soft::TANGERINE, soft::TANGERINE_LIGHT] {
        assert!(contrast(soft::INK_ON_TANGERINE, fill) >= 4.5);
    }
}

/// The Home rects the arrival springs into are the ones the Home lays out.
#[test]
fn sage_home_is_the_default_and_its_arrival_lands_on_the_cards() {
    use pane_home::{args, state_home, NOW};
    use rune::{Env, Runtime};
    if std::env::var_os("CSR_SAGE_CHECK").is_none() {
        let r = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "theme::cases::sage_home_is_the_default_and_its_arrival_lands_on_the_cards",
                "--nocapture",
            ])
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_SAGE_CHECK", "1")
            .env_remove("CSR_RUNE_THEME")
            .env_remove("CSR_RUNE_FLOW")
            .env_remove("CSR_RUNE_SNAPSHOT")
            .output()
            .unwrap();
        assert!(
            r.status.success() && String::from_utf8_lossy(&r.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        );
        return;
    }
    for width in [556., 402.] {
        let (_home, paths) = state_home("02-running");
        let (cols, rows) = grid(W, H);
        kitty::set_cell_override(Some((22, 40)));
        let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, Some(NOW));
        assert_eq!(state.look, Look::Sage);
        let mut rt = Runtime::new(state, super::super::view, (width, H), Env::new(true, 1.));
        rt.frame(0.);
        for _ in 0..96 {
            rt.frame(0.016);
        }
        let all = rt.elements();
        assert!(rt.system_materials().is_empty(), "Sage is solid");
        // The question and the current goal sit wholly inside their tiles.
        for (text, card) in [("dream-question", "open-1"), ("goal-now", "open-0")] {
            let find = |key: &str| {
                all.iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .map(|e| e.rect)
            };
            let outer = find(card).unwrap_or_else(|| panic!("missing {card}"));
            if let Some([x, y, cw, ch]) = find(text) {
                assert!(
                    x >= outer[0]
                        && y >= outer[1]
                        && x + cw <= outer[0] + outer[2] + 0.5
                        && y + ch <= outer[1] + outer[3] + 0.5,
                    "{text} leaves {card} at {width}: {:?} {outer:?}",
                    [x, y, cw, ch]
                );
            } else {
                assert_eq!(text, "goal-now", "the fixture has a dream waiting");
            }
        }
        let w = width.min(484.);
        let drops = bento::drops(&rt.state, width, H);
        for (i, key) in [
            (0, "bridge-field"),
            (1, "open-rsi"),
            (2, "open-0"),
            (3, "open-1"),
        ] {
            let [x, y, cw, ch] = all
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key} at {w}"))
                .rect;
            let d = drops[i];
            for (a, b) in [(x, d[0]), (y, d[1] + 56.), (cw, d[2]), (ch, d[3])] {
                assert!(
                    (a - b).abs() <= 1.,
                    "{key} at {width}: {:?} against {d:?}",
                    [x, y, cw, ch]
                );
            }
        }
    }
}

/// The arrival paints over the page and nothing else: the same controls sit in
/// the same places during it and after it, a press still lands, and reduced
/// motion never shows it.
#[test]
fn sage_arrival_moves_no_hit_target_and_respects_reduced_motion() {
    use pane_home::{args, state_home, NOW};
    use rune::{Env, Runtime};
    let targets = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.role == "button")
            .map(|e| (e.key, e.label, e.rect.map(|v| v.round() as i32)))
            .collect::<Vec<_>>()
    };
    let covered = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("liquid-arrival"))
    };
    for reduced in [false, true] {
        let (_home, paths) = state_home("02-running");
        let (cols, rows) = grid(W, H);
        kitty::set_cell_override(Some((22, 40)));
        let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
        pane.enable_cards();
        pane.pixels = true;
        let mut state = State::new(pane, cols, rows, Some(NOW));
        state.set_look(Look::Sage);
        // The test clock is fixed, which holds motion still. Release it so the
        // arrival can run while the data keeps the fixture's time.
        state.fixed = None;
        let mut rt = Runtime::new(state, super::super::view, (556., H), Env::new(true, 1.));
        rt.set_system_reduced_motion(reduced);
        rt.frame(0.);
        assert_eq!(covered(&rt), !reduced);
        let during = targets(&rt);
        assert!(!during.is_empty());
        std::thread::sleep(soft::ARRIVE + std::time::Duration::from_millis(60));
        rt.update(|_, _| {});
        rt.frame(0.016);
        assert!(!covered(&rt), "the cover is gone at rest");
        assert_eq!(during, targets(&rt), "hit targets moved, reduced={reduced}");
    }
}

#[test]
fn bridge_marks_share_original_paints_and_keep_transparent_edges() {
    use csr_engine::companion::render::native_vendor_rgba;
    let mut marks = Vec::new();
    for (provider, dark) in [
        ("codex", true),
        ("codex", false),
        ("agy", false),
        ("claude", false),
    ] {
        let rgba = native_vendor_rgba(provider, dark).unwrap();
        assert_eq!(rgba.len(), 96 * 96 * 4);
        let pixels = rgba.as_chunks::<4>().0;
        assert!(pixels.iter().any(|p| p[3] == 0));
        assert!(pixels.iter().any(|p| p[3] == 255));
        assert!(!marks.contains(&rgba));
        marks.push(rgba);
    }
    assert!(native_vendor_rgba("unrecognized", false).is_none());
}

fn bento_home_reaches_team_reviews_usage_and_full_pane(name: &str, flow: &str, layout: &str) {
    use crate::nav::Spot;
    use pane_home::{args, state_home, NOW};
    use rune::{Env, Runtime};
    if std::env::var_os("CSR_BENTO_CHECK").is_none() {
        let r = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("theme::cases::{name}"), "--nocapture"])
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", layout)
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_FLOW", flow)
            .env("CSR_RUNE_THEME", "night")
            .env("CSR_BENTO_CHECK", "1")
            .env("CSR_COMPANION_RENDERER", "rune-v3-test")
            .env_remove("CSR_RUNE_SNAPSHOT")
            .output()
            .unwrap();
        assert!(
            r.status.success() && String::from_utf8_lossy(&r.stdout).contains("1 passed"),
            "{flow} {layout} {} {}",
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        );
        return;
    }
    // Allow both the matched card transform and the inner spring to finish.
    // Geometry comparisons below intentionally require exact restoration.
    fn settle(rt: &mut Runtime<State>) {
        crate::native_cases::settle_layout(rt, 96);
    }
    // The taller Usage card can push the review cards below the dock. Exercise
    // the actual Home scroll surface before pressing a card outside its band.
    fn reach_home_card(rt: &mut Runtime<State>, key: &str, width: f32) {
        let bounds = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        let [_, y, _, h] = bounds(rt, key);
        let dock = bounds(rt, "pulse-dock")[1];
        let delta = if y < 56. {
            60. - y
        } else if y + h >= dock {
            dock - y - h - 8.
        } else {
            0.
        };
        if delta != 0. {
            rt.wheel_xy(width / 2., H / 2., 0., delta);
            settle(rt);
        }
        let [x, y, w, h] = bounds(rt, key);
        assert!(
            x >= 0. && x + w <= width && y >= 56. && y + h < dock,
            "{key} {:?}",
            [x, y, w, h]
        );
    }
    fn tap(rt: &mut Runtime<State>, key: &str) {
        let list = rt.elements();
        let [x, y, w, h] = list
            .iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.frame(0.016);
        rt.pointer_up(x + w / 2., y + h / 2.);
        settle(rt);
    }
    for width in [556., 402.] {
        let (_home, paths) = state_home("02-running");
        let dream_log = paths.keep.join("dreams.jsonl");
        let (cols, rows) = grid(W, H);
        kitty::set_cell_override(Some((22, 40)));
        let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, Some(NOW));
        assert!(state.captured_team.is_none());
        let mut rt = Runtime::new(state, super::super::view, (width, H), Env::new(true, 1.));
        rt.frame(0.);
        settle(&mut rt);
        let all = rt.elements();
        assert_eq!(rt.system_materials().len(), 1);
        let dock = all
            .iter()
            .find(|e| e.key.as_deref() == Some("pulse-dock"))
            .unwrap()
            .rect;
        assert!(dock[1] > H - 83. && dock[1] + dock[3] < H);
        for key in [
            "open-0",
            "open-1",
            "bridge-field",
            "open-2",
            "open-3",
            "open-4",
        ] {
            let [x, y, w, h] = all
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect;
            assert!(x >= 0. && x + w <= width, "{key} {:?}", [x, y, w, h]);
            if y + h >= dock[1]
                && key == "open-1"
                && std::env::var("CSR_RUNE_HOME").ok().as_deref() == Some("edition")
            {
                for child in ["helpful", "thought_of_it", "not_relevant", "ask_claude"] {
                    let [_, child_y, _, child_h] = all
                        .iter()
                        .find(|e| e.key.as_deref() == Some(child))
                        .unwrap()
                        .rect;
                    assert!(
                        child_y + child_h <= dock[1],
                        "{child} is below the Home dock"
                    );
                }
            } else if y + h >= dock[1] && matches!(key, "open-0" | "open-2" | "open-3") {
                reach_home_card(&mut rt, key, width);
                rt.wheel_xy(width / 2., H / 2., 0., H);
                settle(&mut rt);
            } else {
                assert!(y + h < dock[1], "{key} {:?}", [x, y, w, h]);
            }
        }
        assert!(!rt.state.pane.native_team_members().is_empty());
        assert_eq!(
            all.iter()
                .filter(|e| e.text.as_deref() == Some("Derived goals"))
                .count(),
            1
        );
        if std::env::var("CSR_RUNE_HOME").unwrap() == "edition" {
            let bounds = |rt: &Runtime<State>, key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap()
                    .rect
            };
            let check_cover = |rt: &Runtime<State>, card: &str, art: &str| {
                let frame = bounds(rt, card);
                let painted = bounds(rt, art);
                for (a, b) in frame.into_iter().zip(painted) {
                    assert!(
                        (a - b).abs() <= 1.,
                        "{art} should fill {card}: {painted:?} vs {frame:?}"
                    );
                }
                assert!(
                    rt.elements().iter().any(|e| !e.exiting
                        && e.backdrop_blur > 0.
                        && (e.rect[0] - frame[0]).abs() < 1.
                        && (e.rect[2] - frame[2]).abs() < 1.
                        && e.rect[1] > frame[1] + 40.
                        && e.rect[1] < frame[1] + frame[3] - 30.),
                    "missing caption frost for {art}"
                );
            };
            check_cover(&rt, "open-0", "art-0");
            check_cover(&rt, "open-1", "art-1");
            // On Home the standard bento grid remains visible. Six named,
            // keyboard-accessible dock buttons draw no permanent text.
            let home = bounds(&rt, "open-1");
            for (key, title) in [
                ("helpful", "Helpful"),
                ("thought_of_it", "Considered"),
                ("not_relevant", "Not relevant"),
                ("ask_claude", "Ask the agent"),
            ] {
                let choice = bounds(&rt, key);
                assert!(choice[0] >= home[0] && choice[0] + choice[2] <= home[0] + home[2]);
                assert!(choice[1] >= home[1] && choice[1] + choice[3] <= home[1] + home[3]);
                assert!(choice[3] >= 40.);
                assert!(
                    choice[1] + choice[3] <= dock[1],
                    "{key} is below the Home dock"
                );
                assert_eq!(
                    rt.elements()
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap()
                        .label
                        .as_deref(),
                    Some(title)
                );
            }
            assert!(!all.iter().any(|e| e.key.as_deref() == Some("folded-cards")));
            assert!(dock[3] <= 45. && dock[2] <= 340.);
            for (name, _) in NAV {
                let tab = all.iter().find(|e| e.key.as_deref() == Some(name)).unwrap();
                assert_eq!(tab.label.as_deref(), Some(name));
                assert!(tab.rect[2] >= 44. && tab.rect[3] >= 44.);
                // The open tab alone carries its name.
                let mut below = all.iter().filter(|e| e.rect[1] >= dock[1]);
                let named = below.any(|e| e.text.as_deref() == Some(name));
                assert_eq!(named, name == "Home");
            }
            assert!(bounds(&rt, "verdict-loop")[2] >= 110.);
            let first = bounds(&rt, "bridge-field");
            let duck = bounds(&rt, "open-rsi");
            let dream = bounds(&rt, "open-1");
            // Goals and Dream follow Bridge; Duck stays nested in Dream's shared card.
            for second in [bounds(&rt, "open-0"), dream] {
                assert!(first[1] + first[3] <= second[1]);
            }
            assert!(duck[0] >= dream[0] && duck[0] + duck[2] <= dream[0] + dream[2]);
            assert!(duck[1] >= dream[1] && duck[1] + duck[3] <= dream[1] + dream[3]);
            assert!(
                duck[1] + duck[3] <= dock[1],
                "Duck section is below the Home dock"
            );
            let prior_snapshot = std::env::var_os("CSR_RUNE_SNAPSHOT");
            std::env::set_var("CSR_RUNE_SNAPSHOT", "1");
            let before_dream_choice = std::fs::read(&dream_log).unwrap();
            for key in ["helpful", "thought_of_it", "not_relevant", "ask_claude"] {
                rt.state.deck.feedback = None;
                tap(&mut rt, key);
                assert_eq!(rt.state.active(), 0);
                assert!(!rt.state.discovering);
                assert_eq!(
                    rt.state.deck.feedback,
                    Some("Snapshot · No changes made"),
                    "{key}"
                );
            }
            if let Some(value) = prior_snapshot {
                std::env::set_var("CSR_RUNE_SNAPSHOT", value);
            } else {
                std::env::remove_var("CSR_RUNE_SNAPSHOT");
            }
            assert_eq!(std::fs::read(&dream_log).unwrap(), before_dream_choice);
            let before = rt.state.pane.native_latest_evidence();
            tap(&mut rt, "open-rsi");
            assert!(rt.state.evidence.is_some());
            assert!(rt
                .elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("rsi-detail")));
            rt.state.key("1");
            rt.state.key("4");
            rt.state.key("y");
            let prev = rt.state.look;
            rt.update(|s, _| s.key("b"));
            settle(&mut rt);
            assert_ne!(prev, rt.state.look);
            assert!(rt.state.evidence.is_some());
            rt.update(|s, _| s.key("b"));
            settle(&mut rt);
            tap(&mut rt, "close-rsi");
            assert!(rt.state.evidence.is_none());
            tap(&mut rt, "open-rsi");
            rt.update(|s, _| s.key("escape"));
            settle(&mut rt);
            assert!(rt.state.evidence.is_none());
            tap(&mut rt, "open-rsi");
            tap(&mut rt, "Usage");
            assert_eq!(rt.state.active(), 4);
            let named = |rt: &Runtime<State>| {
                let all = rt.elements();
                let name = all
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some("dock-name"));
                name.and_then(|e| e.text.clone()).unwrap_or_default()
            };
            assert_eq!(named(&rt), "Usage");
            tap(&mut rt, "Home");
            assert!(rt.state.evidence.is_none());
            assert_eq!(named(&rt), "Home");
            assert_eq!(before, rt.state.pane.native_latest_evidence());
            reach_home_card(&mut rt, "context", width);
            let original = bounds(&rt, "context");
            let usage = bounds(&rt, "open-4");
            assert!(usage[2] > width * 0.89 && usage[1] + usage[3] <= original[1]);
            tap(&mut rt, "context");
            let expanded = bounds(&rt, "context-wide");
            assert!(rt.state.context_open && expanded[2] > original[2] + 60.);
            assert!(expanded[0] + expanded[2] <= bounds(&rt, "open-2")[0]);
            assert!(bounds(&rt, "open-3")[2] >= 44.);
            tap(&mut rt, "context-wide");
            assert!(!rt.state.context_open);
            assert_eq!(original, bounds(&rt, "context"));
            rt.wheel_xy(width / 2., H / 2., 0., H);
            settle(&mut rt);
            // Switch directly between expanded sections. The outgoing pane must
            // lose its hit targets, even when the model is holding pinned detail.
            tap(&mut rt, "open-1");
            check_cover(&rt, "expanded-story", "expanded-art");
            // The bar at the foot is the one navigation: its tabs are whole targets side by side.
            let mut left = 0.;
            for (name, _) in NAV {
                let [x, y, w, h] = bounds(&rt, name);
                assert!(x >= left - 0.5 && x + w <= width && w >= 43.9 && h >= 44. && y > H / 2.);
                left = x + w;
            }
            // Escape returns to the same geometry. Both the headline and the
            // picture are independently inside the same actionable surface.
            rt.update(|s, _| s.key("escape"));
            settle(&mut rt);
            assert!(!rt.state.discovering);
            assert_eq!(home, bounds(&rt, "open-1"));
            for fraction in [0.18, 0.71, 0.915] {
                let [x, y, w, h] = bounds(&rt, "dream-home-open");
                assert!(y + h <= bounds(&rt, "helpful")[1], "open overlaps choices");
                rt.pointer_down(x + w * 0.4, y + h * fraction);
                rt.frame(0.016);
                rt.pointer_up(x + w * 0.4, y + h * fraction);
                settle(&mut rt);
                assert!(rt.state.discovering);
                check_cover(&rt, "expanded-story", "expanded-art");
                tap(&mut rt, "back");
                assert_eq!(home, bounds(&rt, "open-1"));
            }
            tap(&mut rt, "open-1");
            let inline = |rt: &Runtime<State>| {
                let active = rt.elements();
                assert!(active
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some("edition-reading")));
                assert!(!active.iter().any(|e| !e.exiting
                    && matches!(
                        e.key.as_deref(),
                        Some("csr-page" | "edition-grid" | "open-1")
                    )));
            };
            inline(&rt);
            for choice in ["helpful", "thought_of_it", "not_relevant", "ask_claude"] {
                let [x, _, w, h] = bounds(&rt, choice);
                // Small icons with whole targets, the same row as Home's.
                assert!(w >= 44. && x >= 0. && x + w <= width && h >= 44.);
            }
            // Append older questions after opening. Title equality must never
            // choose a target, and records from other sessions must stay out.
            let first = rt.state.deck.current().unwrap().clone();
            let append = |row: serde_json::Value| {
                use std::io::Write;
                let mut out = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&dream_log)
                    .unwrap();
                writeln!(out, "{row}").unwrap()
            };
            for (id, sid, at) in [
                ("old", "sess-now", 2),
                ("asked", "sess-now", 1),
                ("foreign", "unrelated", 3),
            ] {
                append(
                    serde_json::json!({"kind":"dream","session":sid,"id":id,"line":"Same text?","text":id,"at":at}),
                );
            }
            append(serde_json::json!({"kind":"answer","id":"asked","answer":"ask_claude","at":3}));
            rt.update(|s, _| s.draw("due"));
            settle(&mut rt);
            assert_eq!(rt.state.deck.current(), Some(&first));
            assert!(rt.state.deck.cards.iter().all(|d| d["id"] != "foreign"));
            let n = rt.state.deck.cards.len();
            assert!((3..100).contains(&n));
            for _ in 0..n - 1 {
                tap(&mut rt, "dream-next")
            }
            assert_eq!(rt.state.deck.current().unwrap()["id"], "asked");
            assert!(!rt
                .elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("ask_claude")));
            let original_log = std::fs::read(&dream_log).unwrap();
            rt.update(|s, _| {
                s.key("right");
                s.key("4")
            });
            settle(&mut rt);
            assert_eq!(rt.state.deck.page(), n);
            tap(&mut rt, "dream-repeat");
            assert!(rt.state.deck.review.as_ref().unwrap().1.contains("asked"));
            let ticket = rt.state.deck.review.as_ref().unwrap().0.clone();
            let claims = dream_log.parent().unwrap().join("ask-intents");
            std::fs::create_dir_all(&claims).unwrap();
            let pending = claims.join(&ticket);
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&pending, b"pending incomplete\n").unwrap();
            std::fs::set_permissions(&pending, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(rt
                .state
                .pane
                .native_repeat_preview(rt.state.deck.current().unwrap())
                .is_none());
            std::fs::remove_file(pending).unwrap();
            rt.update(|s, _| s.key("escape"));
            settle(&mut rt);
            assert!(rt.state.deck.review.is_none() && rt.state.discovering);
            tap(&mut rt, "dream-repeat");
            tap(&mut rt, "confirm-repeat");
            assert_eq!(rt.state.deck.feedback, Some("Draft unavailable"));
            assert_eq!(std::fs::read(&dream_log).unwrap(), original_log);
            tap(&mut rt, "dream-previous");
            assert_eq!(rt.state.deck.current().unwrap()["id"], "old");
            rt.update(|s, _| s.key("right"));
            settle(&mut rt);
            assert_eq!(rt.state.deck.current().unwrap()["id"], "asked");
            rt.update(|s, _| s.key("left"));
            settle(&mut rt);
            assert_eq!(rt.state.deck.current().unwrap()["id"], "old");
            tap(&mut rt, "ask_claude");
            assert_eq!(rt.state.deck.feedback, Some("Enable Bridge for this agent"));
            assert_eq!(std::fs::read(&dream_log).unwrap(), original_log);
            tap(&mut rt, "helpful");
            // It is written at once, and nothing more when the person goes on.
            let written = std::fs::read(&dream_log).unwrap();
            assert_ne!(written, original_log);
            rt.update(|s, _| s.go(Spot::Card(5)));
            settle(&mut rt);
            assert_eq!(std::fs::read(&dream_log).unwrap(), written);
            let saved = std::fs::read_to_string(&dream_log).unwrap();
            let last: serde_json::Value =
                serde_json::from_str(saved.lines().last().unwrap()).unwrap();
            assert_eq!(last["id"], "old");
            assert_eq!(last["answer"], "helpful");
            let go = |rt: &mut Runtime<State>, to: Spot| {
                rt.update(move |s, _| s.go(to));
                settle(rt)
            };
            tap(&mut rt, "Usage");
            assert_eq!(rt.state.active(), 4);
            inline(&rt);
            go(&mut rt, Spot::Card(5));
            assert_eq!(rt.state.expanded, Some(5));
            inline(&rt);
            go(&mut rt, Spot::Duck);
            assert!(rt.state.evidence.is_some());
            inline(&rt);
            tap(&mut rt, "Bridge");
            assert_eq!(rt.state.active(), 5);
            inline(&rt);
            // The Bridge page's node opens its details under the map, not another page.
            let shows_detail = |rt: &Runtime<State>| {
                rt.elements()
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some("map-detail"))
            };
            tap(&mut rt, "node-sess-now");
            assert!(shows_detail(&rt) && !rt.state.roster_open);
            inline(&rt);
            rt.update(|s, _| s.key("escape"));
            settle(&mut rt);
            assert!(!shows_detail(&rt));
            assert_eq!(rt.state.active(), 5);
            inline(&rt);
            go(&mut rt, Spot::Dreamer);
            assert!(rt.state.discovering);
            inline(&rt);
            tap(&mut rt, "back");
            // Back goes to the page before it, not to Home.
            assert!(!rt.state.discovering && rt.state.active() == 5);
            assert_eq!(before, rt.state.pane.native_latest_evidence());
            tap(&mut rt, "Home");
        }
        // A person on Home is a place on the Bridge page's map.
        tap(&mut rt, "member-0");
        assert_eq!(rt.state.active(), 5);
        tap(&mut rt, "Home");
        assert!(!rt.state.roster_open);
        tap(&mut rt, "open-4");
        assert_eq!(rt.state.active(), 4);
        tap(&mut rt, "Home");
        assert_eq!(rt.state.active(), 0);
        for (key, skills) in [("open-2", false), ("open-3", true)] {
            let has = rt.state.pane.native_review_count(skills) > 0;
            reach_home_card(&mut rt, key, width);
            tap(&mut rt, key);
            if has {
                assert_eq!(rt.state.pane.click_target(0, 0)["popup"], true);
                if std::env::var("CSR_RUNE_HOME").unwrap() == "edition" {
                    let items = rt.elements();
                    assert!(items
                        .iter()
                        .any(|e| !e.exiting && e.key.as_deref() == Some("inline-detail")));
                    assert!(!items
                        .iter()
                        .any(|e| !e.exiting && e.key.as_deref() == Some("csr-page")));
                    assert!(items
                        .iter()
                        .any(|e| !e.exiting && e.key.as_deref() == Some("detail-esc")));
                }
            } else if std::env::var("CSR_RUNE_HOME").unwrap() == "edition" {
                assert_eq!(rt.state.expanded, Some(if skills { 7 } else { 6 }));
            } else {
                assert!(rt.state.discovering);
            }
            if std::env::var("CSR_RUNE_HOME").unwrap() == "edition" {
                rt.update(|s, _| s.go(Spot::Dreamer));
                settle(&mut rt);
                assert!(rt.state.discovering);
                assert_ne!(rt.state.pane.click_target(0, 0)["popup"], true);
            }
            tap(&mut rt, "Home");
        }
        rt.wheel_xy(width / 2., H / 2., 0., H);
        settle(&mut rt);
        tap(&mut rt, "open-1");
        assert!(rt.state.discovering);
        assert!(!rt
            .state
            .pane
            .instrument_metrics
            .as_ref()
            .unwrap()
            .answer_spans
            .is_empty());
        if std::env::var("CSR_RUNE_HOME").unwrap() == "edition" {
            assert!(!rt
                .elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Derived goals")));
        }
        tap(&mut rt, "Home");
        assert!(!rt.state.discovering);
        for (k, i) in [("Threads", 2), ("Home", 0), ("Bridge", 5), ("Home", 0)] {
            tap(&mut rt, k);
            assert_eq!(rt.state.active(), i, "{k}");
        }
    }
}

macro_rules! bento_home_appearances {
    ($(($name:ident, $flow:literal, $layout:literal)),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                bento_home_reaches_team_reviews_usage_and_full_pane(stringify!($name), $flow, $layout);
            }
        )+
        #[test]
        fn bento_home_appearances_cover_the_original_matrix() {
            assert_eq!([$(($flow, $layout)),+], [
                ("silk", "bento"), ("aura", "bento"), ("silk", "edition"), ("aura", "edition")
            ]);
        }
    };
}
bento_home_appearances!(
    (bento_home_silk, "silk", "bento"),
    (bento_home_aura, "aura", "bento"),
    (edition_home_silk, "silk", "edition"),
    (edition_home_aura, "aura", "edition"),
);

// Same private SQLite fixture as the original parity tests. Exercise Rune hit testing,
// including the return to the standard opaque surface, through the real app view.
use crate::native_cases::pane_home;

#[test]
fn themes_keep_the_question_placement_and_pointer_routes() {
    use pane_home::{args, state_home, NOW};
    use rune::{Env, Runtime};
    let (_home, paths) = state_home("02-running");
    let (cols, rows) = grid(W, H);
    kitty::set_cell_override(Some((22, 40)));
    let a = args("main", "sess-now", cols, rows);
    let mut pane = Pane::new(paths, &a);
    pane.pixels = true;
    pane.enable_cards();
    pane.theme = Theme::Dark;
    let mut state = State::new(pane, cols, rows, Some(NOW));
    state.set_look(Look::Classic);
    let mut rt = Runtime::new(state, super::super::view, (W, H), Env::new(true, 1.));
    rt.frame(0.);
    let original = rt.state.pane.instrument_metrics.as_ref().unwrap();
    let panels = original.panels.clone();
    let answers = original.answer_spans.clone();
    let lines = original.question_lines.clone();
    assert!(!lines.is_empty() && !answers.is_empty());
    let targets = rt.state.pane.hit_rows();
    fn press(rt: &mut Runtime<State>, x: f32, y: f32) {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        for _ in 0..5 {
            rt.frame(0.12);
        }
    }
    let mut inter_lines: Option<Vec<String>> = None;
    for look in [
        Look::Tide,
        Look::Folio,
        Look::Orbit,
        Look::Neon,
        Look::Pulse,
        Look::Sage,
        Look::Classic,
    ] {
        press(&mut rt, W - 64., 20.);
        assert_eq!(rt.state.look, look);
        assert_eq!(
            rt.state.pane.theme,
            if look.light() {
                Theme::Light
            } else {
                Theme::Dark
            }
        );
        let m = rt.state.pane.instrument_metrics.as_ref().unwrap();
        assert_eq!(m.panels, panels, "{look:?}");
        assert_eq!(m.answer_spans, answers, "{look:?}");
        assert_eq!(rt.state.pane.hit_rows(), targets, "{look:?}");
        // The new Inter face may place a whole word on an adjacent line.
        // Preserve every word, row count, panel, action and exact cross-theme wrap.
        assert_eq!(m.question_lines.join(" "), lines.join(" "), "{look:?}");
        assert_eq!(m.question_lines.len(), lines.len(), "{look:?}");
        if look == Look::Classic {
            assert_eq!(m.question_lines, lines);
        } else {
            assert_eq!(
                &m.question_lines,
                inter_lines.get_or_insert_with(|| m.question_lines.clone()),
                "{look:?}"
            );
        }
        let surface = rt.state.pane.surface.as_ref().unwrap();
        assert_eq!(surface.rgba[3], if look == Look::Classic { 255 } else { 0 });
        if look == Look::Classic {
            break;
        }
        let hero = m.cards.iter().find(|a| a.title == "hero").unwrap();
        let inset = if look == Look::Pulse { 25. } else { 0. };
        let foot = if look == Look::Pulse { 72. } else { 0. };
        let scale = rt.state.layers[0].rect[3]
            * (H - TOP - inset - foot).max(if look == Look::Pulse { W * 1.65 } else { 0. })
            / m.height;
        let bounds = (
            TOP + inset + hero.top * scale,
            TOP + inset + (hero.top + hero.height) * scale,
        );
        let elements = rt.elements();
        for line in &m.question_lines {
            let e = elements
                .iter()
                .find(|e| !e.exiting && e.text.as_ref() == Some(line))
                .unwrap_or_else(|| panic!("missing {look:?} question line {line:?}"));
            let [x, y, w, h] = e.rect;
            assert!(e.opacity > 0.95 && w > 0. && h > 0.);
            assert!(
                x >= 0. && x + w <= W && y >= bounds.0 - 1. && y + h <= bounds.1 + 1.,
                "{look:?}: {:?} outside {bounds:?}",
                e.rect
            );
        }
        for i in [2usize, 0, 5, 0] {
            if look == Look::Pulse {
                press(&mut rt, 16. + (W - 32.) * (i as f32 + 0.5) / 6., H - 32.)
            } else {
                press(&mut rt, 8. + (W - 16.) * (i as f32 + 0.5) / 6., 57.)
            }
            assert_eq!(rt.state.active(), i, "{look:?} tab {i}");
        }
    }
}

#[test]
fn story_arrows_select_the_goal_that_opens_in_the_sheet() {
    use csr_engine::bridge::{
        goals::store::Proposal,
        scope,
        store::{self, BridgeStore},
    };
    use pane_home::{args, repo, state_home, NOW};
    use rune::{Env, Runtime};

    let (_home, p) = state_home("02-running");
    scope::set_enabled(&p.keep, true, "test", &[]).unwrap();
    let (room, _) = scope::resolve_room(&repo(), Instant::now() + Duration::from_secs(5)).unwrap();
    let db = BridgeStore::open(&store::default_path(&p.keep)).unwrap();
    // Three candidates distinguish Next from Previous even when selection wraps.
    let titles = ["First target", "Second target", "Third target"];
    for title in titles {
        db.propose_goal(
            &room,
            &Proposal {
                scope: "project",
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

    kitty::set_cell_override(Some((22, 40)));
    let (cols, rows) = grid(W, H);
    let mut pane = Pane::new(p, &args("main", "sess-now", cols, rows));
    pane.pixels = true;
    let mut state = State::new(pane, cols, rows, Some(NOW));
    let journal = typeface::journal();
    if !journal {
        state.set_look(Look::Tide);
    }
    let outer = if journal { W + 72. } else { W };
    let mut rt = Runtime::new(state, super::super::view, (outer, H), Env::new(true, 1.));
    rt.frame(0.);
    rt.frame(0.016); // Commit the grid resize under the expanded story before pressing.
    fn press(rt: &mut Runtime<State>, x: f32, y: f32) {
        rt.pointer_down(x, y);
        rt.frame(0.016);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }
    let (prev, next, y) = if journal {
        (outer - 121., outer - 35., 70.)
    } else {
        (W - 74., W - 37., 99.)
    };
    for (x, expected) in [(next, 1), (prev, 0), (next, 1)] {
        press(&mut rt, x, y);
        let (goals, index, open) = rt.state.pane.native_goals();
        assert_eq!((index, open), (expected, false));
        assert_eq!(goals.unwrap()[index].title, titles[expected]);
        assert!(rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(titles[expected])));
    }
    press(&mut rt, 140., GOAL_Y + 50.);
    let (_, index, open) = rt.state.pane.native_goals();
    assert_eq!((index, open), (1, true));
    if journal {
        rt.frame(0.016);
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Derived goals")),
            "sheet already draws its own heading"
        );
    }
    assert!(rt
        .state
        .pane
        .instrument_metrics
        .as_ref()
        .unwrap()
        .text_runs
        .iter()
        .any(|run| run.4.contains(titles[index])));
    assert!(db
        .goals(&room, "project", false)
        .unwrap()
        .iter()
        .all(|g| g.feedback == "candidate"));
}

#[test]
fn every_material_has_a_reversible_alternate_appearance() {
    for base in [
        Look::Pulse,
        Look::Tide,
        Look::Folio,
        Look::Neon,
        Look::Orbit,
    ] {
        let alt = base.flip();
        assert_ne!(base.light(), alt.light());
        assert_eq!(alt.flip(), base);
        for look in [base, alt] {
            let p = look.palette();
            let luminance = |rgb: u32| {
                let channel = |shift: u32| {
                    let s = ((rgb >> shift) & 255) as f32 / 255.;
                    if s <= 0.04045 {
                        s / 12.92
                    } else {
                        ((s + 0.055) / 1.055).powf(2.4)
                    }
                };
                0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
            };
            let a = luminance(p.bg);
            for ink in [p.fg, p.dim, p.accent] {
                let b = luminance(ink);
                assert!(
                    (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5,
                    "{look:?} {ink:x}"
                );
            }
            let _ = material_field(look, look.study());
        }
    }
}

#[test]
fn tide_heading_and_reading_roles_survive_both_appearances() {
    // This matrix also covers the reversible pre-bento Journal.
    use pane_home::{args, state_home, NOW};
    use rune::{Env, Runtime};
    // Each app latches its appearance. Exercise both without changing another test's environment.
    if std::env::var_os("CSR_TEST_TIDE_TYPE").is_none() {
        for (mode, layout) in [
            ("silk", "tide"),
            ("aura", "tide"),
            ("silk", "journal"),
            ("aura", "journal"),
        ] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "theme::cases::tide_heading_and_reading_roles_survive_both_appearances",
                    "--nocapture",
                ])
                .env_remove("CSR_RUNE_HOME")
                .env("CSR_RUNE_LAYOUT", layout)
                .env("CSR_TEST_TIDE_TYPE", "1")
                .env("CSR_RUNE_THEME", "night")
                .env("CSR_RUNE_STUDY", "tide")
                .env("CSR_RUNE_FLOW", mode)
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && out.contains("1 passed"),
                "{mode} {out} {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        return;
    }
    let light = std::env::var("CSR_RUNE_FLOW").unwrap() == "silk";
    if typeface::journal() {
        story_arrows_select_the_goal_that_opens_in_the_sheet();
    }
    assert_eq!(Look::from_env().light(), light);
    const {
        assert!(
            typeface::SECTION.size > typeface::HEADING.size
                && typeface::HEADING.size > typeface::BODY.size
        )
    };
    assert_eq!(
        (typeface::HEADING.weight, typeface::BODY.weight),
        (600., 400.)
    );
    for width in [W, 396.] {
        let outer = if typeface::journal() {
            width + 72.
        } else {
            width
        };
        let (_home, paths) = state_home("02-running");
        let (cols, rows) = grid(width, H);
        kitty::set_cell_override(Some((22, 40)));
        let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, Some(NOW));
        let mut rt = Runtime::new(state, super::super::view, (outer, H), Env::new(!light, 1.));
        rt.frame(0.);
        rt.frame(0.016);
        let m = rt.state.pane.instrument_metrics.as_ref().unwrap();
        assert_eq!(m.question_size, typeface::BODY.pane_size());
        assert_eq!(m.question_line_height, typeface::BODY.pane_line());
        assert!((1..=2).contains(&m.question_lines.len()));
        let hero = m.cards.iter().find(|c| c.title == "hero").unwrap();
        let title = m
            .text_runs
            .iter()
            .find(|r| {
                r.1 >= hero.top
                    && r.3 < hero.top + hero.height
                    && r.4.to_lowercase().contains("dreamer")
            })
            .expect("dreamer heading");
        let expected = typeface::HEADING.pane_size() * 0.92;
        assert!((title.3 - title.1 - expected).abs() < 0.1, "{title:?}");
        for r in m.text_runs.iter().filter(|r| {
            matches!(
                r.4.as_str(),
                "Same page?" | "Should be a skill / memory / tool" | "What CSR can do"
            )
        }) {
            assert!((r.3 - r.1 - expected).abs() < 0.1, "{r:?}");
        }
        for line in &m.question_lines {
            let items = rt.elements();
            let matches: Vec<_> = items
                .iter()
                .filter(|e| !e.exiting && e.text.as_ref() == Some(line))
                .collect();
            assert_eq!(matches.len(), 1);
            let [x, _, w, _] = matches[0].rect;
            assert!(x >= 0. && x + w <= outer + 0.1);
        }
        assert!(!m.answer_spans.is_empty());
        if typeface::journal() {
            let surfaces = rt.system_materials();
            assert_eq!(
                surfaces.len(),
                1,
                "one native glass surface behind the whole window"
            );
            assert!(
                (surfaces[0].rect[2] - outer).abs() < 1. && (surfaces[0].rect[3] - H).abs() < 1.
            );
            let items = rt.elements();
            let visible = |value: &str| {
                items
                    .iter()
                    .filter(|e| !e.exiting && e.text.as_deref() == Some(value))
                    .count()
            };
            assert_eq!(visible("Goals"), 0);
            assert_eq!(visible("Quota"), 0);
            assert_eq!(visible("Derived goals"), 1);
            assert!(!m.text_runs.iter().any(|r| r.4.starts_with("G Goals")));
            assert!(!m.heading_runs.is_empty());
            for &n in &m.heading_runs {
                let value = &m.text_runs[n].4;
                assert_eq!(visible(value), 1, "missing or duplicated heading: {value}");
            }
            if let Some(control) = items
                .iter()
                .find(|e| e.text.as_deref() == Some("Examples  +"))
            {
                let [x, y, w, h] = control.rect;
                if y + h < H {
                    for expect in [true, false] {
                        rt.pointer_down(x + w / 2., y + h / 2.);
                        rt.frame(0.016);
                        rt.pointer_up(x + w / 2., y + h / 2.);
                        rt.frame(0.016);
                        rt.frame(0.05);
                        assert_eq!(rt.state.help_open, expect);
                        assert_eq!(
                            rt.elements()
                                .iter()
                                .filter(
                                    |e| !e.exiting && e.text.as_deref() == Some("What CSR can do")
                                )
                                .count(),
                            1
                        );
                    }
                }
            }
            for i in [2usize, 0, 4, 0, 5, 0] {
                let y = 77. + 65. * i as f32;
                rt.pointer_down(35., y);
                rt.frame(0.016);
                rt.pointer_up(35., y);
                rt.frame(0.016);
                rt.frame(0.05);
                assert_eq!(rt.state.active(), i, "{} at {width}", NAV[i].0);
            }
        }
    }
}
