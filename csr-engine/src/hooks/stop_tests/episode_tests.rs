use super::*;

#[test]
fn the_task_dir_override_keeps_the_closing_tasks_success_not_the_sessions() {
    let mut ep = extract(&[
        dur_typed(
            "Fix the login validation before the release",
            "2026-10-21T10:00:00Z",
        ),
        dur_timed(
            serde_json::json!({"type": "assistant", "message": {
                "content": [{"type": "text", "text": "Fixed. All tests pass."}],
                "stop_reason": "end_turn"
            }}),
            "2026-10-21T10:02:00Z",
        ),
        dur_typed(
            "Now update the changelog for that fix",
            "2026-10-21T11:00:00Z",
        ),
        dur_result("changelog opened", false, "2026-10-21T11:01:00Z"),
    ]);
    // The session-wide `completed` still holds the early success.
    assert!(crate::extraction::has_success_signal(&ep.completed) || ep.completed.is_empty());
    apply_task_dir_todos(&mut ep, Vec::new());
    assert_ne!(ep.outcome, "success");
    apply_task_dir_todos(
        &mut ep,
        vec![TodoItem {
            content: "write the changelog".into(),
            status: "pending".into(),
        }],
    );
    assert_eq!(ep.next_steps.as_deref(), Some("write the changelog"));
    assert_ne!(ep.outcome, "success");
}
