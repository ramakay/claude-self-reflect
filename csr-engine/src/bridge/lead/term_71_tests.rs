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
