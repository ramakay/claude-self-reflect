use super::*;

#[test]
fn associatehandoff_exact_request_first_turn_the_run_that_ends_nothing_by_likeness() {
    let spawn = |requests: &[&str], tool_use_id: &str, nested| HandoffEvent::Spawn {
        requests: requests.iter().map(|r| r.to_string()).collect(),
        tool_use_id: tool_use_id.into(),
        nested,
    };
    let spawned = |tool_use_id: &str, agent_id: Option<&str>| HandoffEvent::Spawned {
        tool_use_id: tool_use_id.into(),
        agent_id: agent_id.map(str::to_string),
        turn: None,
    };
    let (sent, _) = assoc(&[], submitted(1, "r1", THREAD));
    // sent once
    assert!(!assoc(&sent, submitted(2, "r1", THREAD)).1);
    // a nested call's envelope binds nothing; a request nobody sent binds nothing
    assert!(!assoc(&sent, spawn(&["r1"], "u1", true)).1);
    assert!(!assoc(&sent, spawn(&["r9"], "u1", false)).1);
    let (carried, _) = assoc(&sent, spawn(&["r1"], "u1", false));
    assert_eq!(carried[0].spawn_tool_use_id.as_deref(), Some("u1"));
    assert_eq!(carried[0].outcome, "submitted");
    // a second call is not it
    assert!(!assoc(&carried, spawn(&["r1"], "u2", false)).1);
    // another call's result
    assert!(!assoc(&carried, spawned("u2", Some("a2"))).1);
    let (denied, _) = assoc(&carried, spawned("u1", None));
    assert_eq!(denied[0].outcome, "submitted"); // not handed off
    assert_eq!(denied[0].agent_id, None);
    assert_eq!(denied[0].reason.as_deref(), Some("spawn denied"));
    let (bound, _) = assoc(&carried, spawned("u1", Some("a1")));
    assert_eq!(bound[0].outcome, "bound");
    assert_eq!(bound[0].agent_id.as_deref(), Some("a1"));
    assert_eq!(bound[0].turn_id, None);
    let turn_of = |agent: &str, turn: &str| HandoffEvent::Turn {
        agent_id: agent.into(),
        turn_id: turn.into(),
    };
    let (turn, _) = assoc(&bound, turn_of("a1", "t1"));
    assert_eq!(turn[0].turn_id.as_deref(), Some("t1"));
    assert!(!assoc(&turn, turn_of("a1", "t2")).1); // the first turn only
    let ended = |at, agent: &str, turn: &str, reason: &str, empty| HandoffEvent::Ended {
        at,
        agent_id: agent.into(),
        turn_id: Some(turn.into()),
        reason: reason.into(),
        empty,
    };
    assert!(!assoc(&turn, ended(8, "a1", "t2", "error", false)).1); // another run's end
    assert!(!assoc(&turn, ended(8, "a2", "t1", "error", false)).1); // another agent's
    let table = [
        ("answer", false, "succeeded", None),
        ("answer", true, "failed", Some("no report")),
        ("error", false, "failed", Some("error")),
        ("refusal", false, "failed", Some("refusal")),
        ("aborted", false, "failed", Some("aborted")),
        ("killed", false, "failed", Some("killed")),
    ];
    for (reason, empty, outcome, why) in table {
        let (end, _) = assoc(&turn, ended(8, "a1", "t1", reason, empty));
        assert_eq!(end[0].outcome, outcome, "{reason}");
        assert_eq!(end[0].reason.as_deref(), why, "{reason}");
        assert_eq!(end[0].ended_at, Some(8), "{reason}");
    }
    // two requests in one prompt: which agent is whose cannot be told
    let (one, _) = assoc(&[], submitted(1, "r1", THREAD));
    let (two, _) = assoc(&one, submitted(1, "r2", "ba9876543210"));
    let (both, _) = assoc(&two, spawn(&["r1", "r2"], "u1", false));
    let seen: Vec<(&str, Option<&str>, Option<&str>)> = both
        .iter()
        .map(|h| {
            (
                h.outcome.as_str(),
                h.reason.as_deref(),
                h.spawn_tool_use_id.as_deref(),
            )
        })
        .collect();
    assert_eq!(seen, [("submitted", Some("ambiguous"), None); 2]);
}
