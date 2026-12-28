use super::*;
use csr_engine::companion::bridge_view::{load_snapshot, BridgeTurnStatus};

fn participant(room: &Room, sid: &str) -> Origin {
    Origin {
        session: sid.into(),
        ..room.peer.clone()
    }
}

fn live_room() -> Room {
    let room = Room::new(true);
    let other = participant(&room, "second-codex");
    store::explicit_join(&room.store, &room.room, &other, None, NOW - 60.).unwrap();
    let ended = participant(&room, "ended-codex");
    store::explicit_join(&room.store, &room.room, &ended, None, NOW - 8000.).unwrap();
    room.publish_from(
        &ended,
        ItemKind::Task,
        "Old review request",
        true,
        NOW - 7200.,
    );
    room.store
        .mark_session_left(&ended.session, NOW - 7000.)
        .unwrap();
    room.publish(ItemKind::Blocker, "Choose a test fixture", true, NOW - 5.);
    room.publish(ItemKind::ContextState, "Window update", false, NOW - 4.);
    let own = Origin {
        provider: Provider::Claude,
        session: "sess-now".into(),
        worktree: room.peer.worktree.clone(),
    };
    room.publish_from(
        &own,
        ItemKind::FileChanged,
        "Edited my own file",
        false,
        NOW - 2.,
    );
    room
}

fn shot(pane: &Pane, page: &str, mode: &str, rows: usize, theme: Theme) {
    let Some(dir) = std::env::var_os("CSR_BRIDGE_SHOTS_R4") else {
        return;
    };
    let theme = if theme == Theme::Dark {
        "dark"
    } else {
        "light"
    };
    let name = format!("{page}-{mode}-35x{rows}-{theme}.png");
    fs::write(Path::new(&dir).join(name), &pane.placed[0].png).unwrap();
}

#[test]
fn solo_live_and_off_home_render_the_right_words_at_both_sizes_and_themes() {
    set_cell_override(Some((26, 58)));
    for mode in ["solo", "live", "off"] {
        let room = match mode {
            "live" => live_room(),
            "solo" => Room::new(false),
            _ => {
                let room = Room::new(true);
                scope::set_enabled(&room.paths.keep, false, "test", &[]).unwrap();
                room
            }
        };
        for rows in [30, 24] {
            for theme in THEMES {
                let mut pane = room.pane(rows, theme);
                let out = pane.frame(35, rows, NOW);
                let footer = text::plain(out.last().unwrap());
                assert!(
                    footer.contains("q close") && footer.trim_end().chars().count() <= 35,
                    "{footer}"
                );
                let home = words(&pane);
                assert!(
                    !home.contains("Nothing waiting") && !home.contains("No recent items"),
                    "{home}"
                );
                let count = usize::from(mode == "live");
                assert!(footer.contains(&format!("g bridge ({count})")), "{footer}");
                if mode == "solo" {
                    for label in [
                        "Claude · 90% of the week left",
                        "Codex · 59% of the week left",
                        "Gemini · 39% of the week left",
                        "Bridge on · no other agents in this repo · g opens Bridge",
                    ] {
                        assert!(home.contains(label), "{label}: {home}");
                    }
                    for label in ["Cl ", "Neon", "For Claude", "Recent", "for Claude"] {
                        assert!(!home_bridge_words(&pane).contains(label), "{label}: {home}");
                    }
                    let metrics = pane.instrument_metrics.as_ref().unwrap();
                    let card = metrics
                        .cards
                        .iter()
                        .find(|card| card.title == "Bridge overview")
                        .unwrap();
                    assert!(card.height >= 120., "{}", card.height);
                } else if mode == "live" {
                    for label in [
                        "Codex",
                        "+1 more",
                        "Claude Code",
                        "agy (Neon)",
                        "working · 6m",
                        "window 84% full",
                        "59% of the week left",
                        "1 for Claude",
                        "For Claude",
                        "Choose a test fixture",
                    ] {
                        assert!(home.contains(label), "{label}: {home}");
                    }
                    assert!(
                        !home.contains("my own file") && !home.contains("Old review request"),
                        "{home}"
                    );
                } else {
                    assert!(
                        home.contains("Bridge off · w turns it on")
                            && home.contains("59% of the week left"),
                        "{home}"
                    );
                    assert!(
                        !home.contains("For Claude") && !home.contains("Recent"),
                        "{home}"
                    );
                }
                shot(&pane, "home", mode, rows, theme);
                pane.key("g");
                pane.frame(35, rows, NOW);
                if mode == "live" {
                    let history = words(&pane);
                    assert!(
                        history.contains("You update")
                            && history.contains("needs you")
                            && history.contains("working · 6m"),
                        "{history}"
                    );
                }
                shot(&pane, "bridge", mode, rows, theme);
                if mode == "live" {
                    pane.key("g");
                    pane.key("v");
                    pane.frame(35, rows, NOW);
                    shot(&pane, "usage", mode, rows, theme);
                }
            }
        }
    }
    set_cell_override(None);
}

#[test]
fn empty_sections_and_missing_node_context_take_no_row() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(false);
    store::explicit_join(&room.store, &room.room, &room.peer, None, NOW - 120.).unwrap();
    let mut pane = room.pane(30, Theme::Dark);
    pane.frame(35, 30, NOW);
    let home = words(&pane);
    assert!(
        home.contains("0 for Claude") && !home.contains("For Claude") && !home.contains("Recent"),
        "{home}"
    );
    let m = pane.instrument_metrics.as_ref().unwrap();
    let name = m.text_runs.iter().find(|r| r.4 == "Codex").unwrap();
    let in_node_column =
        |r: &&(f32, f32, f32, f32, String)| ((r.0 + r.2) / 2. - (name.0 + name.2) / 2.).abs() < 20.;
    let away = m
        .text_runs
        .iter()
        .filter(in_node_column)
        .find(|r| r.4 == "away")
        .unwrap_or_else(|| panic!("{home}"));
    let seen = m
        .text_runs
        .iter()
        .filter(in_node_column)
        .find(|r| r.4 == "seen 2m ago")
        .unwrap_or_else(|| panic!("{home}"));
    assert!(
        away.1 > name.1 && away.1 - name.1 < 23.,
        "{name:?} {away:?}"
    );
    assert!(
        seen.1 > away.1 && seen.1 - away.1 < 23.,
        "{away:?} {seen:?}"
    );
    set_cell_override(None);
}

#[test]
fn ended_senders_task_answer_and_turn_show_one_waiting_row() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(false);
    store::explicit_join(&room.store, &room.room, &room.peer, None, NOW).unwrap();
    let sender = participant(&room, "round-four-codex");
    store::explicit_join(&room.store, &room.room, &sender, None, NOW - 620.).unwrap();
    room.publish_from(&sender, ItemKind::Task, "Review R4", true, NOW - 610.);
    room.publish_from(&sender, ItemKind::Answer, "Build ready", true, NOW - 605.);
    assert!(room
        .store
        .record_turn_reply(&room.room, &sender, "r4", "Finished R4.", NOW - 601.)
        .unwrap());
    room.store
        .mark_session_left(&sender.session, NOW - 600.)
        .unwrap();
    let snap = load_snapshot(&room.paths.keep, &room.repo, "sess-now", NOW);
    assert_eq!(snap.unread, 3);
    assert_eq!(snap.card.waiting_rows.len(), 1);
    assert_eq!(snap.rows[snap.card.waiting_rows[0]].kind, "task");
    let mut pane = room.pane(30, Theme::Dark);
    let frame = pane.frame(35, 30, NOW);
    let home = words(&pane);
    assert!(
        home.contains("1 for Claude") && frame.last().unwrap().contains("bridge (1)"),
        "{home}"
    );
    let (_, section) = home.split_once("For Claude").unwrap();
    let (waiting, recent) = section.split_once("Recent").unwrap();
    assert!(
        waiting.contains("Review R4") && !waiting.contains("more"),
        "{waiting}"
    );
    assert!(
        recent.contains("Build ready") && recent.contains("Finished R4"),
        "{recent}"
    );
    set_cell_override(None);
}

#[test]
fn five_waiting_tasks_show_the_total_and_overflow_on_short_home() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(true);
    for i in 1..=5 {
        room.publish(
            ItemKind::Task,
            &format!("Review task {i}"),
            true,
            NOW - 10. + f64::from(i),
        );
    }
    let mut pane = room.pane(24, Theme::Dark);
    let frame = pane.frame(35, 24, NOW);
    let home = words(&pane);
    assert!(
        home.contains("5 for Claude") && frame.last().unwrap().contains("bridge (5)"),
        "{home}"
    );
    let (_, section) = home.split_once("For Claude").unwrap();
    let (waiting, _) = section.split_once("Recent").unwrap();
    assert_eq!(waiting.matches("Review task").count(), 1, "{waiting}");
    assert!(
        waiting.contains("Review task 5") && waiting.trim_end().ends_with("+4 more · g all"),
        "{waiting}"
    );
    set_cell_override(None);
}

#[test]
fn stale_unanswered_and_own_activity_stay_in_turn_history() {
    let room = live_room();
    let fresh = participant(&room, "brief-visit");
    store::explicit_join(&room.store, &room.room, &fresh, None, NOW - 8000.).unwrap();
    room.publish_from(
        &fresh,
        ItemKind::Decision,
        "Still recent",
        true,
        NOW - 7199.,
    );
    room.store
        .mark_session_left(&fresh.session, NOW - 7100.)
        .unwrap();
    room.publish(ItemKind::Ask, "Old but still live", true, NOW - 7300.);
    let snap = |at| load_snapshot(&room.paths.keep, &room.repo, "sess-now", at);
    let before = snap(NOW);
    assert_eq!(before.card.waiting_rows.len(), 3);
    assert_eq!(before.card.waiting_deadline, Some(NOW + 1.));
    let after = snap(NOW + 1.);
    assert_eq!(after.card.waiting_rows.len(), 2);
    for phrase in ["Old review request", "Still recent"] {
        let turn = after
            .turns
            .iter()
            .find(|t| t.steps.iter().any(|line| line.contains(phrase)))
            .unwrap();
        assert!(!turn.open && turn.status == BridgeTurnStatus::NotAnswered);
    }
    assert!(after.turns.iter().any(|turn| turn.origin_label == "You"
        && turn.steps.iter().any(|line| line.contains("my own file"))));
    for i in after.card.waiting_rows.iter().chain(&after.card.recent) {
        assert_ne!(after.rows[*i].origin_session, "sess-now");
    }
}

#[test]
fn opening_by_number_and_click_acknowledges_only_the_opened_item() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(true);
    room.publish(ItemKind::Decision, "Choose release time", true, NOW - 4.);
    room.publish(ItemKind::Blocker, "Resolve fixture path", true, NOW - 2.);
    let mut pane = room.pane(30, Theme::Dark);
    for (count, label) in [(2, "Resolve fixture path"), (1, "Choose release time")] {
        let rows = pane.frame(35, 30, NOW);
        assert!(words(&pane).contains(&format!("{count} for Claude")));
        assert!(rows
            .last()
            .unwrap()
            .contains(&format!("g bridge ({count})")));
        if count == 2 {
            pane.key("1");
        } else {
            let m = pane.instrument_metrics.as_ref().unwrap();
            let (_, _, y) = m
                .observation_rows
                .iter()
                .find(|(card, _, _)| {
                    *card == csr_engine::companion::render::observation::ObsCard::Bridge
                })
                .unwrap();
            let row = (*y / m.height * 29.) as usize;
            assert!(pane.click(row, 12, NOW));
        }
        pane.frame(35, 30, NOW);
        assert!(words(&pane).contains(label));
        assert!(!pane
            .instrument_metrics
            .as_ref()
            .unwrap()
            .popup_keys
            .is_empty());
        pane.key("escape");
    }
    pane.frame(35, 30, NOW);
    assert!(words(&pane).contains("0 for Claude") && !words(&pane).contains("For Claude"));
    set_cell_override(None);
}

#[test]
fn text_usage_figure_starts_below_the_masthead_after_v_then_i() {
    let room = Room::new(false);
    let mut pane = room.pane(30, Theme::Dark);
    pane.pixels = false;
    pane.frame(46, 30, NOW);
    pane.key("v");
    pane.key("i");
    let rows = pane.frame(46, 30, NOW);
    assert_eq!(text::plain(&rows[0]).trim(), "claude-sess");
    assert_eq!(pane.acts[&0]["key"], "instrument:team");
    let (figure_row, _) = rows
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| !text::plain(line).trim().is_empty())
        .expect("the first card below the masthead is drawn");
    assert_eq!(pane.acts[&figure_row]["key"], "instrument:figure");
}
