use super::*;

const TURN: &str = "active-codex-turn";
const UNKNOWN: &str = "weekly quota unknown while another candidate has a known reading";
const LOW: &str = "weekly quota 9.0% at or below 10.0% floor";

fn codex_incumbent(room: &Room) -> Origin {
    let codex = room.peer(Provider::Codex, true);
    let mut state = room.state();
    state.lead = codex.clone();
    state.mode = Some(store::Mode::Interactive);
    state.term = 31;
    save(&room.keep, &room.key, &state).unwrap();
    codex
}

fn readings(
    room: &Room,
    at: f64,
    claude_left: f64,
    sample: Option<(f64, f64, f64)>,
    local_left: Option<f64>,
    local_5h: Option<f64>,
) {
    let claude_week = json!({
        "kind": "seven_day", "at": at, "used": 100. - claude_left, "resets": at + 3_600.
    });
    let mut history = claude_week.to_string();
    if let Some((age_offset, reset_offset, left)) = sample {
        let codex_week = json!({
            "kind": crate::companion::vendor_meter::CODEX_KIND,
            "at": at + age_offset,
            "used": 100. - left,
            "resets": at + reset_offset,
        });
        history.push_str(&format!("\n{codex_week}"));
    }
    fs::write(room.keep.join("usage-history.jsonl"), history).unwrap();
    let mut buckets = Vec::new();
    for (window, left) in [("weekly", local_left), ("5h", local_5h)] {
        if let Some(left) = left {
            buckets.push(json!({"window": window, "left": left / 100., "resets": at + 3_600.}));
        }
    }
    fs::write(
        room.keep.join("agy-usage.json"),
        json!({"at": at, "groups": [{"name": "Codex", "buckets": buckets}]}).to_string(),
    )
    .unwrap();
}

fn preview(room: &Room, at: f64, as_json: bool) -> String {
    crate::bridge::run_cli::lead_elect_output_at(
        &room.keep,
        Path::new(&room.lead.worktree),
        false,
        as_json,
        at,
    )
    .unwrap()
}

fn preview_json(room: &Room, at: f64) -> serde_json::Value {
    serde_json::from_str(&preview(room, at, true)).unwrap()
}

fn preview_row<'a>(outcome: &'a serde_json::Value, who: &Origin) -> &'a serde_json::Value {
    outcome["ranked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session"].as_str() == Some(who.session.as_str()))
        .unwrap()
}

fn assert_preview_hold(room: &Room, at: f64, codex: &Origin) {
    let before = room.state();
    let outcome = preview_json(room, at);
    let row = preview_row(&outcome, codex);
    assert_eq!(outcome["winner"], row["index"]);
    assert_eq!(outcome["ranked"][0], *row);
    assert!(outcome["reason"].as_str().unwrap().contains("active turn"));
    assert!(outcome["reason"]
        .as_str()
        .unwrap()
        .contains("weekly quota unknown"));
    assert_eq!(outcome["held_by_active_turn"], true);
    assert_eq!(outcome["held_by_min_term"], false);
    assert_eq!(row["rejected"], json!([]));
    assert!(row["scores"].is_null());
    assert!(row["quota_left_pct"].is_null());
    assert!(preview(room, at, false).contains("held during active turn (weekly quota unknown)"));
    let after = room.state();
    assert_eq!(after.term, before.term);
    assert_eq!(after.checked_at, before.checked_at);
    assert_eq!(after.lead, before.lead);
    assert!(crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .is_none());
}

#[test]
fn t4_challenge_uses_valid_cached_codex_weekly_for_an_active_incumbent() {
    for (case, elapsed, sample, local_left, expected_left, rejection) in [
        ("missing", 901., None, None, None, None),
        ("min term", 899., None, None, None, None),
        (
            "fresh",
            901.,
            Some((-1., 3_600., 73.)),
            None,
            Some(73.),
            None,
        ),
        (
            "stale",
            901.,
            Some((-3_601., 3_600., 73.)),
            None,
            None,
            None,
        ),
        ("future", 901., Some((61., 3_600., 73.)), None, None, None),
        ("reset", 901., Some((-1., 0., 73.)), None, None, None),
        (
            "term 45",
            7_241.,
            Some((-7_241., 3_600., 61.)),
            None,
            None,
            None,
        ),
        (
            "below floor",
            901.,
            Some((-1., 3_600., 9.)),
            None,
            Some(9.),
            Some(LOW),
        ),
        (
            "local reading",
            901.,
            Some((-1., 3_600., 9.)),
            Some(73.),
            Some(73.),
            None,
        ),
    ] {
        let room = Room::new_at(1_800_000_000.);
        let codex = codex_incumbent(&room);
        let at = room.now + elapsed;
        let claude_left = if elapsed == 7_241. { 90. } else { 40. };
        readings(&room, at, claude_left, sample, local_left, None);
        room.db
            .begin_turn(&room.key, &codex, TURN, None, room.now)
            .unwrap();
        let challenger = typing_peer(&room, Provider::Claude, at);

        if expected_left.is_none() {
            assert_preview_hold(&room, at, &codex);
        } else {
            let outcome = preview_json(&room, at);
            let incumbent = preview_row(&outcome, &codex);
            assert_eq!(incumbent["quota_left_pct"], json!(expected_left), "{case}");
            assert_eq!(incumbent["incumbent"], true, "{case}");
            let winner = if rejection.is_some() {
                &challenger
            } else {
                &codex
            };
            assert_eq!(
                outcome["winner"],
                preview_row(&outcome, winner)["index"],
                "{case}"
            );
        }
        room.tick(elapsed);
        let state = room.state();
        assert_eq!(state.checked_at, at, "{case}");
        if let Some(reason) = rejection {
            assert_eq!(state.lead, challenger, "{case}");
            let transfer = crate::bridge::store_lead::latest(&room.db, &room.key)
                .unwrap()
                .unwrap();
            assert_eq!(transfer.how, "election", "{case}");
            let ranked: Vec<election::Scored> =
                serde_json::from_str(transfer.scores.as_deref().unwrap()).unwrap();
            let incumbent = ranked
                .iter()
                .find(|entry| entry.session.as_deref() == Some(codex.session.as_str()))
                .unwrap();
            assert!(incumbent.incumbent, "{case}");
            assert_eq!(incumbent.rejected, [reason], "{case}");
        } else {
            assert_eq!(state.lead, codex, "{case}");
            assert_eq!(state.term, 31, "{case}");
            assert!(crate::bridge::store_lead::latest(&room.db, &room.key)
                .unwrap()
                .is_none());
        }
    }
}

#[test]
fn t4_unknown_weekly_hands_off_without_an_open_turn_or_after_it_ends() {
    for active in [false, true] {
        let room = Room::new_at(1_800_000_000.);
        let codex = codex_incumbent(&room);
        let at = room.now + 901.;
        readings(&room, at, 40., None, None, None);
        if active {
            room.db
                .begin_turn(&room.key, &codex, TURN, None, room.now)
                .unwrap();
        } else {
            // Keep the lead recently active without an open turn, so unknown weekly
            // quota is its sole rejection rather than the separate idle filter.
            room.db
                .touch_session(&codex.session, None, None, at - 1.)
                .unwrap();
        }
        let challenger = typing_peer(&room, Provider::Claude, at);
        let handoff_at = if active {
            assert_preview_hold(&room, at, &codex);
            room.tick(901.);
            assert_eq!(room.state().lead, codex);
            room.db
                .finish_turn(&room.key, &codex, TURN, None, at + 1.)
                .unwrap();
            at + 61.
        } else {
            at
        };
        let outcome = preview_json(&room, handoff_at);
        assert_eq!(
            outcome["winner"],
            preview_row(&outcome, &challenger)["index"]
        );
        assert_eq!(preview_row(&outcome, &codex)["rejected"], json!([UNKNOWN]));
        room.tick(handoff_at - room.now);
        assert_eq!(room.state().lead, challenger);
    }
}

#[test]
fn t4_unknown_weekly_hold_survives_fresh_healthy_reading_until_turn_ends() {
    let room = Room::new_at(1_800_000_000.);
    let codex = codex_incumbent(&room);
    let at = room.now + 901.;
    readings(&room, at, 97., None, None, None);
    room.db
        .begin_turn(&room.key, &codex, TURN, None, room.now)
        .unwrap();
    let challenger = typing_peer(&room, Provider::Claude, at);
    room.tick(901.);
    assert_eq!(room.state().lead, codex);

    let next = at + 61.;
    readings(&room, next, 97., Some((-1., 3_600., 21.)), None, None);
    let outcome = preview_json(&room, next);
    let incumbent = preview_row(&outcome, &codex);
    assert_eq!(incumbent["quota_left_pct"], 21.);
    assert!(incumbent["scores"].is_object());
    assert_eq!(outcome["held_by_active_turn"], true);
    assert_eq!(outcome["winner"], incumbent["index"]);
    room.tick(next - room.now);
    assert_eq!(room.state().lead, codex);

    room.db
        .finish_turn(&room.key, &codex, TURN, None, next + 1.)
        .unwrap();
    let after = next + 61.;
    let outcome = preview_json(&room, after);
    assert!(outcome.get("held_by_active_turn").is_none());
    assert_eq!(
        outcome["winner"],
        preview_row(&outcome, &challenger)["index"]
    );
    room.tick(after - room.now);
    assert_eq!(room.state().lead, challenger);
}

fn fable_challenger(room: &Room, at: f64) -> Origin {
    let challenger = typing_peer(room, Provider::Claude, at);
    fs::write(
        room.keep
            .join("usage")
            .join(format!("{}.json", challenger.session)),
        json!({"at": at, "model": {"id": "claude-fable-5-2"}}).to_string(),
    )
    .unwrap();
    observe_model(&room.db, &challenger, Some("claude-fable-5-2")).unwrap();
    challenger
}

#[test]
fn t4_term_47_superior_fable_waits_for_healthy_astra_turn_even_in_another_worktree() {
    for moved in [false, true] {
        let room = Room::new_at(1_800_000_000.);
        let codex = codex_incumbent(&room);
        let at = room.now + 901.;
        if moved {
            let mut same_session = codex.clone();
            same_session.worktree = room
                ._home
                .path()
                .join("other-worktree")
                .to_string_lossy()
                .into_owned();
            fs::create_dir_all(&same_session.worktree).unwrap();
            let process = scope::proc_info(std::process::id()).unwrap();
            store::explicit_join(
                &room.db,
                &room.key,
                &same_session,
                Some((process.pid, process.started_at_us)),
                room.now,
            )
            .unwrap();
            assert_ne!(room.state().lead.worktree, same_session.worktree);
        }
        readings(&room, at, 89., None, Some(60.), None);
        room.db
            .begin_turn(&room.key, &codex, TURN, None, room.now)
            .unwrap();
        let challenger = fable_challenger(&room, at);
        let outcome = preview_json(&room, at);
        let incumbent = preview_row(&outcome, &codex);
        let rival = preview_row(&outcome, &challenger);
        assert_eq!(incumbent["rung"], 4);
        assert_eq!(rival["rung"], 5);
        assert_eq!(incumbent["quota_left_pct"], 60.);
        assert_eq!(rival["quota_left_pct"], 89.);
        assert!(
            rival["scores"]["total"].as_f64().unwrap()
                > incumbent["scores"]["total"].as_f64().unwrap()
        );
        assert_eq!(outcome["held_by_active_turn"], true);
        assert_eq!(outcome["winner"], incumbent["index"]);
        assert!(preview(&room, at, false).contains("held during active turn"));
        room.tick(901.);
        assert_eq!(room.state().lead.session, codex.session);

        room.db
            .finish_turn(&room.key, &codex, TURN, None, at + 1.)
            .unwrap();
        let after = at + 61.;
        let outcome = preview_json(&room, after);
        assert!(outcome.get("held_by_active_turn").is_none());
        assert_eq!(
            outcome["winner"],
            preview_row(&outcome, &challenger)["index"]
        );
        room.tick(after - room.now);
        assert_eq!(room.state().lead, challenger);
    }
}

#[test]
fn t4_low_allowance_inside_configured_margin_never_gets_active_hold() {
    for (local, how) in [(true, "quota"), (false, "election")] {
        let room = Room::new_at(1_800_000_000.);
        room.config("auto_handoff = true\nauto_handoff_margin_pct = 20.0\n");
        let codex = codex_incumbent(&room);
        let at = room.now + 901.;
        let sample = (!local).then_some((-1., 3_600., 29.));
        readings(&room, at, 97., sample, local.then_some(29.), None);
        room.db
            .begin_turn(&room.key, &codex, TURN, None, room.now)
            .unwrap();
        let challenger = fable_challenger(&room, at);
        let outcome = preview_json(&room, at);
        assert!(outcome.get("held_by_active_turn").is_none());
        assert_eq!(
            outcome["winner"],
            preview_row(&outcome, &challenger)["index"]
        );
        room.tick(901.);
        assert_eq!(room.state().lead, challenger);
        assert_eq!(
            crate::bridge::store_lead::latest(&room.db, &room.key)
                .unwrap()
                .unwrap()
                .how,
            how
        );
    }
}

#[test]
fn t4_unknown_weekly_does_not_hide_low_five_hour_or_local_weekly() {
    for (local_left, local_5h, how, rejected) in [
        (
            None,
            Some(9.),
            "election",
            json!(["5h quota 9.0% under 10.0% floor", UNKNOWN]),
        ),
        (
            Some(60.),
            Some(9.),
            "election",
            json!(["5h quota 9.0% under 10.0% floor"]),
        ),
        (Some(9.), None, "quota", json!([LOW])),
        (
            Some(10.),
            None,
            "quota",
            json!(["weekly quota 10.0% at or below 10.0% floor"]),
        ),
    ] {
        let room = Room::new_at(1_800_000_000.);
        let codex = codex_incumbent(&room);
        let at = room.now + 901.;
        readings(&room, at, 40., None, local_left, local_5h);
        room.db
            .begin_turn(&room.key, &codex, TURN, None, room.now)
            .unwrap();
        let challenger = typing_peer(&room, Provider::Claude, at);
        let outcome = preview_json(&room, at);
        assert_eq!(
            outcome["winner"],
            preview_row(&outcome, &challenger)["index"]
        );
        assert!(outcome.get("held_by_active_turn").is_none());
        assert_eq!(preview_row(&outcome, &codex)["rejected"], rejected);
        room.tick(901.);
        assert_eq!(room.state().lead, challenger);
        assert_eq!(
            crate::bridge::store_lead::latest(&room.db, &room.key)
                .unwrap()
                .unwrap()
                .how,
            how
        );
    }
}

#[test]
fn t4_unknown_weekly_requires_verified_process_identity() {
    for identity in ["missing", "wrong start", "wrong pid"] {
        let room = Room::new_at(1_800_000_000.);
        let codex = codex_incumbent(&room);
        let at = room.now + 901.;
        readings(&room, at, 40., None, None, None);
        room.db
            .begin_turn(&room.key, &codex, TURN, None, at - 1.)
            .unwrap();
        let challenger = typing_peer(&room, Provider::Claude, at);
        if identity == "missing" {
            room.db
                .with_conn(|conn| {
                    conn.execute(
                        "UPDATE bridge_sessions SET agent_pid = NULL, agent_started_at = NULL WHERE session = ?1",
                        [&codex.session],
                    )?;
                    Ok(())
                })
                .unwrap();
        } else {
            let process = scope::proc_info(std::process::id()).unwrap();
            let (pid, start) = if identity == "wrong pid" {
                (2_000_000_000, process.started_at_us)
            } else {
                (process.pid, process.started_at_us + 1)
            };
            room.db
                .touch_session(&codex.session, Some(pid), Some(start), at)
                .unwrap();
        }
        let outcome = preview_json(&room, at);
        assert!(outcome.get("held_by_active_turn").is_none());
        assert_eq!(
            outcome["winner"],
            preview_row(&outcome, &challenger)["index"]
        );
        let row = preview_row(&outcome, &codex);
        assert!(row["rejected"].as_array().unwrap().len() >= 2);
        assert!(row["scores"].is_null());
    }
}

#[test]
fn t4_preview_unknown_quota_with_disabled_challenge_and_with_no_known_peer() {
    let room = Room::new_at(1_800_000_000.);
    let codex = codex_incumbent(&room);
    let at = room.now + 899.;
    readings(&room, at, 90., None, None, None);
    room.db
        .begin_turn(&room.key, &codex, TURN, None, room.now)
        .unwrap();
    let alone = preview_json(&room, at);
    assert_eq!(alone["winner"], preview_row(&alone, &codex)["index"]);
    assert!(alone.get("held_by_active_turn").is_none());
    assert!(preview_row(&alone, &codex)["quota_left_pct"].is_null());
    assert!(preview_row(&alone, &codex)["scores"].is_object());

    let _challenger = fable_challenger(&room, at);
    assert_preview_hold(&room, at, &codex);
    assert_preview_hold(&room, at + 1., &codex);
    readings(&room, at, 89., None, Some(60.), None);
    let min_term = preview_json(&room, at);
    assert_eq!(min_term["winner"], preview_row(&min_term, &codex)["index"]);
    assert_eq!(min_term["held_by_min_term"], true);
    assert!(min_term.get("held_by_active_turn").is_none());
    readings(&room, at + 1., 89., None, None, None);
    fs::write(policy::path(&room.keep), "[election]\nchallenge = false\n").unwrap();
    assert_preview_hold(&room, at + 1., &codex);
    readings(&room, at + 1., 89., None, Some(60.), None);
    let disabled = preview_json(&room, at + 1.);
    assert_eq!(disabled["winner"], preview_row(&disabled, &codex)["index"]);
    assert!(preview_row(&disabled, &codex)["scores"].is_object());
    room.tick(900.);
    assert_eq!(room.state().lead, codex);
}

#[test]
fn t4_preview_rejects_invalid_existing_config_including_nan_margin() {
    let room = Room::new_at(1_800_000_000.);
    let at = room.now + 901.;
    let codex = codex_incumbent(&room);
    readings(&room, at, 89., None, Some(60.), None);
    room.db
        .begin_turn(&room.key, &codex, TURN, None, room.now)
        .unwrap();
    let _challenger = fable_challenger(&room, at);
    room.config("auto_handoff_margin_pct = nan\n");
    let preview = || {
        crate::bridge::run_cli::lead_elect_output_at(
            &room.keep,
            Path::new(&room.lead.worktree),
            false,
            true,
            at,
        )
    };
    assert!(format!("{:#}", preview().unwrap_err()).contains("auto_handoff_margin_pct"));
    fs::write(room.keep.join("bridge.toml"), "broken = [").unwrap();
    assert!(preview().is_err());
    room.config("auto_handoff = true\n");
    let overlay = Path::new(&room.lead.worktree).join(".csr");
    fs::create_dir_all(&overlay).unwrap();
    fs::write(overlay.join("bridge.toml"), "broken = [").unwrap();
    assert!(preview().is_err());
    assert_eq!(room.state().lead, codex);
}
