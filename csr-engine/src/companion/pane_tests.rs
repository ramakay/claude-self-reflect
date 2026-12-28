#[test]
fn the_lost_card_row_is_the_whole_thread_after_the_title() {
    let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let title = lines(&["Lost and found"]);
    // The thread repeats the title: the embedded title is not the card's.
    let wrapped = lines(&["Investigate X", "Lost and found", "Investigate X"]);
    let rows = lines(&[
        "Lost and found",
        "Investigate X",
        "Lost and found",
        "Investigate X",
        "keys",
    ]);
    assert_eq!(lost_card_first_row(&rows, &title, &wrapped), Some(1));
    // An observation list above the card reads the same: the card is the last match.
    let one = lines(&["Investigate X"]);
    let rows = lines(&[
        "Lost and found",
        "Investigate X",
        "Lost and found",
        "Investigate X",
    ]);
    assert_eq!(lost_card_first_row(&rows, &title, &one), Some(3));
    // A card cut short keeps its title and first line.
    let long = lines(&["Investigate X", "and the rest"]);
    let rows = lines(&["Lost and found", "Investigate X"]);
    assert_eq!(lost_card_first_row(&rows, &title, &long), Some(1));
    // No such card, or an empty thread.
    assert_eq!(lost_card_first_row(&lines(&["keys"]), &title, &one), None);
    assert_eq!(lost_card_first_row(&rows, &title, &[]), None);
}

use super::*;

#[test]
fn the_road_is_off_unless_the_env_or_the_plugin_option_turns_it_on() {
    let none = json!({});
    assert!(!road_on(&none, None));
    assert!(!road_on(&none, Some("0")));
    assert!(road_on(&none, Some("1")));
    let option = |name: &str, v: Value| json!({"pluginConfigs": {name: {"options": {"road": v}}}});
    assert!(road_on(&option("csr-companion@csr", json!(true)), None));
    assert!(road_on(&option("csr-companion", json!(true)), None));
    assert!(!road_on(&option("csr-companion@csr", json!(false)), None));
    assert!(!road_on(&option("csr-companion@csr", json!("yes")), None));
    assert!(!road_on(&option("other@csr", json!(true)), None));
    assert!(!road_on(
        &json!({"pluginConfigs": {"csr-companion@csr": {"options": {"dreams": true}}}}),
        None
    ));
}
#[test]
fn test_the_legend_keeps_close_at_phone_width() {
    let (s, spans) = legend("main", 37, Some(42));
    assert!(len(&plain(&s)) <= 37);
    assert!(spans.iter().any(|(_, _, k)| k == "q"));
}
#[test]
fn test_log_marks_go_before_keys_do() {
    let (s, spans) = legend("log", 30, None);
    assert!(!plain(&s).contains("changed"));
    assert_eq!(
        spans.iter().map(|(_, _, s)| s.as_str()).collect::<Vec<_>>(),
        vec!["d", "q"]
    );
}

pub(super) fn quiet_pane() -> (tempfile::TempDir, Pane) {
    use clap::Parser;
    #[derive(Parser)]
    struct T {
        #[command(flatten)]
        pane: PaneArgs,
    }
    let home = tempfile::tempdir().unwrap();
    let args = T::parse_from([
        "t",
        "--watch",
        "--page",
        "main",
        "--sid",
        "sess-x",
        "--repo",
        home.path().to_str().unwrap(),
    ])
    .pane;
    let pane = Pane::new(Paths::new(home.path().to_path_buf()), &args);
    (home, pane)
}

#[test]
fn emitted_cjk_masthead_pads_to_twenty_terminal_cells() {
    let (_home, mut pane) = quiet_pane();
    pane.pixels = false;
    let registry = pane.paths.home.join(".claude/sessions");
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(
        registry.join("4242.json"),
        json!({"sessionId": pane.sid, "name": "csr-engine-4e", "nameSource": "derived"})
            .to_string(),
    )
    .unwrap();
    let now = 1_800_000_000.;
    super::super::work_name::offer(&pane.paths.keep, &pane.sid, "日本語の仕事", now).unwrap();
    let data = json!({"id": pane.sid});
    let mut composition =
        super::super::render::instrument::Composition::build(&json!({}), &data, now);
    super::super::bridge_view::attach_team(&mut composition, &pane.paths, &pane.sid, &data);

    let frame = pane.instrument_frame(&composition, 20, 30);
    let heading = plain(&frame[0]);
    assert_eq!(heading, "日… · csr-engine-4e ");
    assert_eq!(ratatui::text::Span::raw(&heading).width(), 20);
}

mod click_frame {
    use super::*;
    use crate::companion::{render::kitty::SYNC_OFF, watch::write_frame};
    use crossterm::event::{
        Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use std::{
        cell::RefCell,
        collections::VecDeque,
        io::{self, Write},
    };

    fn down() -> Event {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            row: 9,
            column: 3,
            modifiers: KeyModifiers::NONE,
        })
    }

    // Deliver the second batch at the write of SYNC_OFF. It must still be in the terminal
    // when write_frame returns. No clock or thread scheduling enters these tests.
    fn frame(before: Vec<Event>, after: Vec<Event>, input: bool) -> (Vec<MouseEvent>, Vec<Event>) {
        // Share the input queue between the terminal writer and the zero-wait read.
        let queue = RefCell::new(VecDeque::from(before));
        struct Writer<'a> {
            pending: &'a RefCell<VecDeque<Event>>,
            after: Vec<Event>,
        }
        impl Write for Writer<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if bytes.ends_with(SYNC_OFF.as_bytes()) {
                    self.pending.borrow_mut().extend(self.after.drain(..));
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut writer = Writer {
            pending: &queue,
            after,
        };
        let mut replay = VecDeque::new();
        let dropped = write_frame(
            &mut writer,
            format!("picture{SYNC_OFF}").as_bytes(),
            input,
            &mut replay,
            || Ok(queue.borrow_mut().pop_front()),
        )
        .unwrap();
        replay.extend(queue.into_inner());
        (dropped, replay.into())
    }

    fn popup() -> (tempfile::TempDir, Pane) {
        let (home, mut pane) = quiet_pane();
        pane.obs_lines[ObsCard::Bridge as usize] = vec!["bridge fixture".into()];
        pane.hits.insert(9, (ObsCard::Bridge, 0));
        assert!(pane.click(9, 3, 1.));
        assert!(pane.popup.is_some());
        (home, pane)
    }

    fn act(pane: &mut Pane, events: &[Event]) {
        for event in events {
            match event {
                Event::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) => {
                    assert!(pane.click(m.row.into(), m.column.into(), 1.));
                }
                Event::Key(k) if k.code == KeyCode::Esc => {
                    assert!(pane.key("escape"));
                }
                _ => (),
            }
        }
    }

    #[test]
    fn second_down_during_open_leaves_popup_open() {
        let (_home, mut pane) = popup();
        let (dropped, events) = frame(vec![down()], vec![], true);
        act(&mut pane, &events);
        assert!(pane.popup.is_some());
        assert_eq!(dropped.len(), 1);
    }

    /// The loop takes the reports of a wheel together, so a press behind them already waits in
    /// `replay` when their page is written. It was aimed at the page before that one.
    #[test]
    fn a_press_behind_wheel_reports_belongs_to_the_picture_before_them() {
        let key = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let write = |waits: Vec<Event>, bytes: String, input| {
            let mut replay = VecDeque::from(waits);
            let dropped = write_frame(
                &mut io::sink(),
                bytes.as_bytes(),
                input,
                &mut replay,
                || Ok(None),
            )
            .unwrap();
            (dropped.len(), Vec::from(replay))
        };
        let page = || format!("picture{SYNC_OFF}");
        let (late, rest) = write(vec![down(), key.clone()], page(), true);
        assert_eq!((late, rest), (1, vec![key.clone()]));
        // Behind a key it waits its turn, and a page nobody's input asked for takes none.
        let (late, rest) = write(vec![key.clone(), down()], page(), true);
        assert_eq!((late, rest), (0, vec![key, down()]));
        let (late, rest) = write(vec![down()], page(), false);
        assert_eq!((late, rest), (0, vec![down()]));
    }

    #[test]
    fn second_down_during_legend_close_does_not_open_bridge_underneath() {
        let (_home, mut pane) = popup();
        pane.acts
            .insert(9, json!({"key":"legend","keys":[[2,7,"escape"]]}));
        assert!(pane.click(9, 3, 1.));
        assert!(pane.popup.is_none());
        pane.acts.remove(&9);
        let (_, events) = frame(vec![down()], vec![], true);
        act(&mut pane, &events);
        assert!(pane.popup.is_none());
        assert!(pane.click(9, 3, 1.));
        assert_eq!(pane.popup.unwrap().card, ObsCard::Bridge);
    }

    #[test]
    fn down_at_marker_closes_popup_immediately() {
        let (_home, mut pane) = popup();
        let (_, events) = frame(vec![down()], vec![down()], true);
        act(&mut pane, &events);
        assert!(pane.popup.is_none());
        assert_eq!(events, [down()]);
        assert_eq!(frame(vec![down()], vec![], false).1, [down()]);
    }

    #[test]
    fn escape_and_other_queued_events_survive_draw_in_order() {
        let (_home, mut pane) = popup();
        let Event::Mouse(mut wheel) = down() else {
            unreachable!()
        };
        wheel.kind = MouseEventKind::ScrollDown;
        let mut up = wheel;
        up.kind = MouseEventKind::Up(MouseButton::Left);
        let kept = vec![
            Event::Mouse(wheel),
            Event::FocusLost,
            Event::Resize(35, 30),
            Event::Mouse(up),
            Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        ];
        let (_, events) = frame([vec![down()], kept.clone()].concat(), vec![], true);
        assert_eq!(events, kept);
        act(&mut pane, &events);
        assert!(pane.popup.is_none());
    }
}

#[test]
fn the_usage_pane_refreshes_silent_faults_once_a_minute() {
    const NOW: f64 = 1_796_526_000.;
    let (_home, mut pane) = quiet_pane();
    let logs = pane.paths.home.join(".claude-self-reflect/logs");
    std::fs::create_dir_all(&logs).unwrap();
    drop(crate::storage::Storage::open(&pane.paths.db).unwrap());
    pane.pixels = false;
    pane.key("v");
    let shows_fault = |p: &mut Pane, now| {
        p.frame(76, 67, now)
            .iter()
            .any(|line| line.contains("Daemon failing 1 m (no access)."))
    };
    assert!(!shows_fault(&mut pane, NOW));
    let at = chrono::DateTime::from_timestamp(NOW as i64, 0)
        .unwrap()
        .to_rfc3339();
    let warning = format!("{at} WARN csr_engine::daemon: worker failed error=permission denied\n");
    std::fs::write(logs.join("daemon.err.log"), warning.repeat(5)).unwrap();
    assert!(!shows_fault(&mut pane, NOW + 59.));
    assert!(shows_fault(&mut pane, NOW + 60.));
    std::fs::remove_file(logs.join("daemon.err.log")).unwrap();
    assert!(shows_fault(&mut pane, NOW + 119.));
    assert!(!shows_fault(&mut pane, NOW + 120.));
}

fn lost_popup(key: &str) -> Popup {
    Popup {
        card: ObsCard::Lost,
        line: key.to_owned(),
        index: 0,
        copied: false,
        note: None,
        scroll: 0,
        group: Vec::new(),
    }
}

#[test]
fn r_and_s_on_the_handed_popup_type_only_what_a_drawn_frame_made() {
    let (_home, mut pane) = quiet_pane();
    pane.obs_lines[ObsCard::Handed as usize] = vec!["handed".into()];
    pane.popup = Some(Popup {
        card: ObsCard::Handed,
        line: "handed".into(),
        index: 0,
        copied: false,
        note: None,
        scroll: 0,
        group: Vec::new(),
    });
    pane.popup_send = Some("resume text".into());
    // No frame has drawn this popup: nothing is typed and nothing is said.
    for key in ["r", "s"] {
        assert!(pane.key(key), "{key} belongs to the popup");
        assert!(pane.popup.as_ref().unwrap().note.is_none(), "{key} typed");
    }
    // Once a frame has drawn it, `r` runs the send path (no Claude pane here: it says so).
    pane.popup_for = Some((ObsCard::Handed, "handed".into()));
    assert!(pane.key("r"));
    assert!(
        pane.popup.as_ref().unwrap().note.is_some(),
        "r ran the send path"
    );
    pane.popup.as_mut().unwrap().note = None;
    assert!(pane.key("s"));
    assert!(pane.popup.as_ref().unwrap().note.is_some(), "s still works");
    // `x` does not dismiss it, and the digits do not open another item
    pane.key("x");
    pane.key("2");
    assert_eq!(pane.popup.as_ref().unwrap().card, ObsCard::Handed);
}

#[test]
fn observe_four_is_what_csr_told_claude() {
    assert_eq!(observe_key("observe:4:0"), Some((ObsCard::Handed, 0)));
    assert_eq!(observe_key("observe:3:2"), Some((ObsCard::Lost, 2)));
    assert_eq!(observe_key("observe:2:1"), Some((ObsCard::More, 1)));
}

#[test]
fn a_conversation_read_nobody_waits_for_is_dropped_and_leaves_the_pane_idle() {
    let (_home, mut pane) = quiet_pane();
    let (send, receive) = std::sync::mpsc::channel::<Value>();
    pane.handoff_wait = Some(("k1".into(), receive));
    pane.popup = Some(lost_popup("k1"));
    pane.poll_handoff();
    assert!(
        pane.handoff_pending(),
        "its popup is open: it keeps waiting"
    );
    // the popup closes while the read runs: the next frame ends the wait, finished or not
    pane.popup = None;
    pane.frame(40, 20, 1_800_000_000.);
    assert!(!pane.handoff_pending());
    assert!(!pane.busy());
    assert!(send.send(json!({})).is_err(), "nothing listens any more");
    // a finished read of the open popup is taken, and the pane is idle again
    let (send, receive) = std::sync::mpsc::channel::<Value>();
    pane.handoff_wait = Some(("k2".into(), receive));
    pane.popup = Some(lost_popup("k2"));
    send.send(json!({"conv": "c"})).unwrap();
    pane.poll_handoff();
    assert!(!pane.handoff_pending());
    assert_eq!(pane.handoff_done["k2"]["conv"], "c");
    // a read for a thread the popup has moved off is dropped
    let (_send, receive) = std::sync::mpsc::channel::<Value>();
    pane.handoff_wait = Some(("k3".into(), receive));
    pane.poll_handoff();
    assert!(!pane.handoff_pending());
}

#[test]
fn opening_the_same_lost_popup_again_leaves_no_draft_for_c_or_s_to_use() {
    let (_home, mut pane) = quiet_pane();
    pane.obs_lines[ObsCard::Lost as usize] = vec!["k1".into()];
    pane.popup = Some(lost_popup("k1"));
    pane.popup_copy = Some("the old draft".into());
    pane.popup_send = Some("the old draft".into());
    pane.popup_for = Some((ObsCard::Lost, "k1".into()));
    pane.handoff_done
        .insert("k1".into(), json!({"conv": "old"}));
    let (_send, receive) = std::sync::mpsc::channel::<Value>();
    pane.handoff_wait = Some(("k1".into(), receive));
    // Tab on a one-thread list opens the same popup again
    assert!(pane.open_observation(ObsCard::Lost, 0));
    assert!(pane.popup_copy.is_none() && pane.popup_send.is_none());
    assert!(!pane.popup_drawn());
    assert!(!pane.handoff_done.contains_key("k1"));
    assert!(
        !pane.handoff_pending(),
        "the read before it is not the one wanted now"
    );
    pane.key("c");
    assert!(pane.take_copy().is_none());
    pane.key("s");
    assert!(
        pane.popup.as_ref().unwrap().note.is_none(),
        "nothing was typed"
    );
}

#[test]
fn a_draft_still_being_read_is_no_text_to_copy_or_type() {
    let items = vec![json!({"key": "k1", "text": "T", "line": "T", "reading": true})];
    let at = PopupAt {
        card: ObsCard::Lost,
        index: 0,
        copied: false,
        note: None,
        scroll: 0,
    };
    let d = observation::detail(&items, at).unwrap();
    assert_eq!(action_texts(Some(&d)), (None, None));
    assert_eq!(action_texts(None), (None, None));
    let ready = vec![json!({"key": "k1", "text": "T", "line": "T",
                            "handoff": {"conv": "c-1", "summary": null, "stats": null}})];
    let d = observation::detail(&ready, at).unwrap();
    let (copy, send) = action_texts(Some(&d));
    assert!(copy
        .as_deref()
        .is_some_and(|c| c.contains("csr_transcript")));
    assert_eq!(copy, send);
}

#[test]
fn opening_the_same_lost_popup_again_changes_the_page_mark_and_starts_the_read_at_once() {
    let (_home, mut pane) = quiet_pane();
    let thread = json!({"key": "k1", "text": "T", "line": "T", "origin_sid": "sid-1"});
    pane.lost_items = vec![thread];
    pane.obs_lines[ObsCard::Lost as usize] = vec!["k1".into()];
    assert!(pane.open_observation(ObsCard::Lost, 0));
    // a frame reads the conversation and settles: the facts are kept, nothing waits
    let first = pane.lost_with_handoff("k1");
    while pane.handoff_pending() {
        std::thread::sleep(std::time::Duration::from_millis(5));
        pane.poll_handoff();
    }
    assert!(pane.handoff_done.contains_key("k1"), "{first:?}");
    // the watch loop draws when the mark changed over a key: Tab on a one-thread list is one
    let mark = pane.ui_mark();
    pane.key("tab");
    assert_ne!(pane.ui_mark(), mark, "the loop would not redraw");
    assert!(
        !pane.handoff_done.contains_key("k1"),
        "the old read is gone"
    );
    // that redraw starts the read again, and the popup shows it reading
    let again = pane.lost_with_handoff("k1");
    assert!(pane.handoff_pending() || pane.handoff_done.contains_key("k1"));
    assert!(
        again[0]["reading"] == true || again[0]["handoff"].is_object(),
        "{again:?}"
    );
    // and every further Tab is another change
    let mark = pane.ui_mark();
    pane.key("tab");
    assert_ne!(pane.ui_mark(), mark);
}

#[test]
fn a_scroll_that_woke_a_resting_pane_moves_the_page_once() {
    use crate::companion::wake_input;
    // What the watch loop does with each event it replays: a wheel moves the page by
    // `scroll_step`, nothing else moves it.
    fn replay(pane: &mut Pane) {
        for event in wake_input::take_events() {
            if let crossterm::event::Event::Mouse(m) = event {
                pane.scroll(wake_input::scroll_step(m.kind));
            }
        }
    }
    let (_home, mut pane) = quiet_pane();
    assert_eq!(pane.top, 0);
    // The resting pane woke on a wheel (Shift held: button 69), then a key was typed.
    std::env::set_var(wake_input::VARIABLE, wake_input::encode(b"\x1b[<69;3;4Mb"));
    wake_input::take_from_env();
    replay(&mut pane);
    assert_eq!(
        pane.top, 3,
        "one notch is one step down, the key moves nothing"
    );
    // A later exec of the pane (a rest, a new engine) carries nothing, and a second look at
    // the same bytes finds none: the page stays where the person left it.
    wake_input::take_from_env();
    replay(&mut pane);
    assert_eq!(pane.top, 3, "the scroll is not delivered twice");
    // Two notches are two steps: the count is the scrolls, not one per wake.
    std::env::set_var(
        wake_input::VARIABLE,
        wake_input::encode(b"\x1b[<65;3;4M\x1b[<65;3;4M"),
    );
    wake_input::take_from_env();
    replay(&mut pane);
    assert_eq!(pane.top, 9);
}

#[test]
fn a_header_row_on_the_name_opens_the_sheet_and_a_row_on_the_team_row_the_team() {
    use pane_click::header_rows;
    let (s, t) = (pane_click::NAME_ACT, "instrument:roster");
    // 35x30 on the owner's cells: one terminal row each.
    assert_eq!(header_rows(8., 54., 2, 38.56), vec![(0, s), (1, t)]);
    // No team row: the whole header is the name.
    assert_eq!(header_rows(8., 30., 1, 38.56), vec![(0, s)]);
    // Small rows: two rows on the name, two on the team row.
    assert_eq!(
        header_rows(8., 54., 2, 16.9),
        vec![(0, s), (1, s), (2, t), (3, t)]
    );
    // A taller name row (38 + 26) splits the same way.
    assert_eq!(header_rows(8., 64., 2, 38.56), vec![(0, s), (1, t)]);
    // The one-line header of a short pane, and no rows at all.
    assert_eq!(header_rows(2., 13., 1, 21.4), vec![(0, s)]);
    assert!(header_rows(2., 13., 1, 0.).is_empty());
}
