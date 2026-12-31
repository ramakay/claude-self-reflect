//! The seat stays with a live lead. It moves on a take, a hand-off, a lead that is gone or the
//! weekly quota gate, and on nothing else.
use super::*;

const HOUR: f64 = 3_600.;

/// A lead with a verified live process, healthy weekly quota and a known term.
fn seated(room: &Room) -> (Origin, u64) {
    join_factory_incumbent(room, &room.lead);
    let mut state = room.state();
    state.term = 41;
    state.mode = Some(store::Mode::Interactive);
    save(&room.keep, &room.key, &state).unwrap();
    (room.lead.clone(), 41)
}

fn assert_kept(room: &Room, lead: &Origin, term: u64) {
    let state = room.state();
    assert_eq!(state.lead, *lead);
    assert_eq!(state.term, term);
    assert!(!state.ended);
    assert!(state.demoted_notices.is_empty());
    assert!(crate::bridge::store_lead::latest(&room.db, &room.key)
        .unwrap()
        .is_none());
    assert!(room.items(ItemKind::Decision).is_empty());
}

fn caller(room: &Room, origin: &Origin) -> (BoundCaller, Vec<scope::ProcInfo>) {
    let mut process = scope::proc_info(std::process::id()).unwrap();
    process.comm = "claude".into();
    (
        BoundCaller {
            room: room.key.clone(),
            origin: origin.clone(),
        },
        vec![process],
    )
}

fn take_seat(room: &Room, origin: &Origin, force: bool) -> Result<String> {
    let (caller, chain) = caller(room, origin);
    take(
        &room.keep,
        &room._home.path().join("projects"),
        &room.db,
        &caller,
        &chain,
        force,
    )
}

#[test]
fn an_owner_prompt_in_another_window_leaves_the_seat_and_term_alone() {
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        let room = Room::new();
        let (lead, term) = seated(&room);
        // The owner types in the other window again and again, for an hour past the old
        // 15-minute minimum term. The lead's own window gets no prompt.
        for minutes in [16., 31., 46., 76.] {
            let at = room.now + minutes * 60.;
            room.budgets_at(85., 95., 95., at);
            typing_peer(&room, provider, at);
            room.tick(minutes * 60.);
            // The time goes through a JSON file, which can move its last bit.
            let checked = room.state().checked_at;
            assert!((checked - at).abs() < 0.001, "the monitor ran");
            assert_kept(&room, &lead, term);
        }
    }
}

#[test]
fn a_live_lead_that_nobody_prompted_for_an_hour_keeps_the_seat() {
    // Quiet as well as unattended, and busy but unattended (a fresh heartbeat).
    for heartbeat in [false, true] {
        let room = Room::new();
        let (lead, term) = seated(&room);
        let at = room.now + HOUR + 60.;
        room.budgets_at(85., 95., 95., at);
        if heartbeat {
            room.db
                .touch_session(&lead.session, None, None, at - 1.)
                .unwrap();
        }
        typing_peer(&room, Provider::Codex, at);
        room.tick(HOUR + 60.);
        assert_kept(&room, &lead, term);
    }
}

#[test]
fn a_better_or_tied_challenger_never_replaces_a_live_lead() {
    // (lead's week, challenger's provider, challenger's model, its week)
    for (left, provider, model) in [
        // Higher capability rung, same week.
        (85., Provider::Claude, "claude-fable-5-2"),
        // Same rung and week: a near-tie that a seeded draw used to settle.
        (85., Provider::Claude, "claude-opus-5-5"),
        // Much more weekly quota.
        (40., Provider::Codex, "gpt-6.2-astra"),
    ] {
        let room = Room::new();
        let (lead, term) = seated(&room);
        for minutes in [16., 32., 48.] {
            let at = room.now + minutes * 60.;
            room.budgets_at(left, 99., 49., at);
            let peer = typing_peer(&room, provider, at);
            if provider == Provider::Claude {
                fs::write(
                    room.keep
                        .join("usage")
                        .join(format!("{}.json", peer.session)),
                    json!({"at": at, "model": {"id": model}}).to_string(),
                )
                .unwrap();
            }
            room.tick(minutes * 60.);
            assert_kept(&room, &lead, term);
            // The preview says what the monitor does.
            let table = crate::bridge::run_cli::lead_elect_output_at(
                &room.keep,
                Path::new(&room.lead.worktree),
                false,
                false,
                at,
            )
            .unwrap();
            assert!(table.contains("a live lead keeps its seat"), "{table}");
        }
    }
}

#[test]
fn an_old_policy_file_that_asks_for_challenges_does_not_move_the_seat() {
    let room = Room::new();
    let (lead, term) = seated(&room);
    fs::write(
        policy::path(&room.keep),
        "[election]\nchallenge = true\nmin_term_secs = 1\nattended_secs = 1\n",
    )
    .unwrap();
    let at = room.now + HOUR;
    room.budgets_at(40., 99., 99., at);
    typing_peer(&room, Provider::Codex, at);
    room.tick(HOUR);
    assert_kept(&room, &lead, term);
}

#[test]
fn a_gone_lead_lets_the_election_fill_the_seat() {
    for left_room in [false, true] {
        let room = Room::new();
        let (lead, term) = seated(&room);
        room.budgets(85., 95., 49.);
        let peer = room.peer(Provider::Codex, true);
        if left_room {
            room.db
                .mark_session_left(&lead.session, room.now + 1.)
                .unwrap();
        } else {
            // The recorded process is gone.
            let start = scope::proc_info(std::process::id()).unwrap().started_at_us;
            room.db
                .touch_session(&lead.session, Some(2_000_000_000), Some(start), room.now)
                .unwrap();
        }
        room.tick(61.);
        assert_eq!(room.state().lead, peer);
        assert_eq!(room.state().term, term + 1);
        let row = crate::bridge::store_lead::latest(&room.db, &room.key)
            .unwrap()
            .unwrap();
        assert_eq!(row.how, "succession");
    }
}

#[test]
fn the_weekly_quota_gate_still_moves_the_seat() {
    // Codex floor is 10%, margin 5. The companion's cached reading backs the gate when the
    // lead has no local one.
    for cached in [false, true] {
        let room = Room::new();
        join_factory_incumbent(&room, &room.lead);
        let codex = room.peer(Provider::Codex, true);
        let mut state = room.state();
        state.lead = codex.clone();
        state.mode = Some(store::Mode::Interactive);
        state.term = 41;
        save(&room.keep, &room.key, &state).unwrap();
        room.budgets(85., 12., 49.);
        if cached {
            let week = |kind: &str, used: f64| json!({"kind": kind, "at": room.now, "used": used, "resets": room.now + 86400.});
            fs::write(
                room.keep.join("usage-history.jsonl"),
                format!(
                    "{}\n{}",
                    week("seven_day", 15.),
                    week(crate::companion::vendor_meter::CODEX_KIND, 88.)
                ),
            )
            .unwrap();
            fs::write(
                room.keep.join("agy-usage.json"),
                json!({"at": room.now, "groups": []}).to_string(),
            )
            .unwrap();
        }
        room.tick(61.);
        assert_eq!(room.state().lead, room.lead, "cached: {cached}");
        assert_eq!(room.state().term, 42);
        let row = crate::bridge::store_lead::latest(&room.db, &room.key)
            .unwrap()
            .unwrap();
        assert_eq!(row.how, "quota");
    }
}

#[test]
fn an_explicit_take_and_a_forced_take_still_move_the_seat_and_bump_the_term() {
    let now = store::now_secs();
    // Forced: over a live, recently active lead. A plain take is refused.
    let room = Room::new_at(now);
    let (lead, term) = seated(&room);
    let peer = room.peer(Provider::Claude, true);
    let refused = take_seat(&room, &peer, false).unwrap_err().to_string();
    assert!(refused.contains("is leading"), "{refused}");
    assert_eq!(room.state().lead, lead);
    assert_eq!(room.state().term, term);
    take_seat(&room, &peer, true).unwrap();
    assert_eq!(room.state().lead, peer);
    assert_eq!(room.state().term, term + 1);

    // Plain: the lead left the room.
    let room = Room::new_at(now);
    let (lead, term) = seated(&room);
    let peer = room.peer(Provider::Claude, true);
    room.db.mark_session_left(&lead.session, now).unwrap();
    take_seat(&room, &peer, false).unwrap();
    assert_eq!(room.state().lead, peer);
    assert_eq!(room.state().term, term + 1);
}
