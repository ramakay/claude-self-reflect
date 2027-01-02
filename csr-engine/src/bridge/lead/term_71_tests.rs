use super::*;

#[test]
fn better_candidate_without_typing_does_not_replace_a_live_lead_after_the_term() {
    let room = Room::new();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    room.budgets(40., 99., 49.);
    let codex = room.peer(Provider::Codex, true);
    room.db
        .with_conn(|conn| {
            conn.execute(
                "UPDATE bridge_presence SET human_at=NULL WHERE session=?1",
                [&codex.session],
            )?;
            conn.execute(
                "DELETE FROM bridge_verified_human WHERE session=?1",
                [&codex.session],
            )?;
            Ok(())
        })
        .unwrap();
    room.tick(600.);
    assert_eq!(room.state().lead, room.lead);
    room.db
        .touch_session(&codex.session, None, None, room.now + 600.)
        .unwrap();
    room.tick(901.);
    assert_eq!(room.state().lead, room.lead);
}

#[test]
fn term_71_program_prompt_cannot_claim_owner_and_closed_lead_returns_to_previous() {
    let room = Room::new();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    room.budgets(60., 99., 80.);
    let agy = room.peer(Provider::Agy, true);
    let _codex = room.peer(Provider::Codex, true);
    // A vendor prompt hook sees the same text/mode after 'herdr pane run' as
    // after a person's Enter. It must not manufacture owner evidence.
    room.db
        .with_conn(|conn| {
            conn.execute(
                "UPDATE bridge_presence SET human_at=NULL WHERE session=?1",
                [&agy.session],
            )?;
            conn.execute(
                "DELETE FROM bridge_verified_human WHERE session=?1",
                [&agy.session],
            )?;
            Ok(())
        })
        .unwrap();
    crate::bridge::brief::deliver_prompt(
        &room.keep,
        &room.db,
        &room.key,
        &agy,
        (store::Mode::Interactive, true),
        room.now + 1.,
        |_| true,
    );
    assert_ne!(
        room.db
            .verified_human_window(&room.key)
            .unwrap()
            .map(|(sid, _)| sid),
        Some(agy.session.clone())
    );
    assert_eq!(
        room.db.human_window(&room.key).unwrap().map(|(sid, _)| sid),
        Some(agy.session.clone())
    );

    recover_bad_term(&room, agy);
}

#[test]
fn program_prompt_does_not_challenge_a_healthy_better_incumbent() {
    let room = Room::new();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    room.budgets(95., 30., 35.);
    let agy = room.peer(Provider::Agy, true);
    room.db
        .with_conn(|conn| {
            conn.execute(
                "DELETE FROM bridge_verified_human WHERE session=?1",
                [&agy.session],
            )?;
            Ok(())
        })
        .unwrap();
    crate::bridge::brief::deliver_prompt(
        &room.keep,
        &room.db,
        &room.key,
        &agy,
        (store::Mode::Interactive, true),
        room.now + 900.,
        |_| true,
    );
    assert_eq!(room.state().lead, room.lead);
    // Keep both quota snapshots and the incumbent's model evidence fresh at the election.
    // Otherwise the test would also exercise the separate stale-reading/capability gates.
    room.budgets_at(95., 30., 35., room.now + 900.);
    fs::write(
        room.keep
            .join("usage")
            .join(format!("{}.json", room.lead.session)),
        serde_json::json!({"at":room.now+900., "model":{"id":"claude-opus-5-5"}}).to_string(),
    )
    .unwrap();
    room.db
        .touch_session(&room.lead.session, None, None, room.now + 900.)
        .unwrap();
    room.db
        .touch_session(&agy.session, None, None, room.now + 900.)
        .unwrap();
    room.tick(901.);
    assert_eq!(
        room.state().lead,
        room.lead,
        "{}",
        crate::bridge::store_lead::latest(&room.db, &room.key)
            .unwrap()
            .map_or_else(|| "no transfer".into(), |term| term.reason)
    );
}

fn recover_bad_term(room: &Room, agy: Origin) {
    // Recover an already-bad term, even when nothing is waiting and another
    // candidate has more remaining quota than the original live lead.
    let mut bad = new_record(agy.clone(), room.now);
    bad.room.clone_from(&room.key);
    bad.mode = Some(store::Mode::Interactive);
    bad.term = 71;
    bad.previous.push(room.lead.session.clone());
    save(&room.keep, &room.key, &bad).unwrap();
    room.db
        .mark_session_left(&agy.session, room.now + 1.)
        .unwrap();
    room.tick(60.);
    assert_eq!(room.state().lead, room.lead);
    assert_eq!(room.state().term, 72);
}

#[test]
fn closed_lead_returns_to_previous_even_with_no_waiting_tasks() {
    let room = Room::new();
    let process = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &room.db,
        &room.key,
        &room.lead,
        Some((process.pid, process.started_at_us)),
        room.now,
    )
    .unwrap();
    room.budgets(60., 99., 80.);
    let agy = room.peer(Provider::Agy, true);
    let _codex = room.peer(Provider::Codex, true);
    recover_bad_term(&room, agy);
}
