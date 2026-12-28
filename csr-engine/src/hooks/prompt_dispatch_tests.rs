use super::*;
use crate::bridge::{item::Provider, scope, team};

#[test]
fn slash_prompt_outside_a_room_reads_zero_transcript_bytes() {
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join(".claude-self-reflect/csr-engine.db");
    let keep = crate::bridge::claude::keep_for_db(&db);
    scope::set_enabled(&keep, true, "fixture", &[Provider::Claude]).unwrap();
    let project = home.path().join(".claude/projects/solo");
    std::fs::create_dir_all(&project).unwrap();
    let path = project.join("session.jsonl");
    std::fs::write(&path, vec![b' '; 300 * 1024]).unwrap();
    let input = HookInput {
        prompt: Some("/help".into()),
        session_id: Some("session".into()),
        cwd: Some(home.path().display().to_string()),
        transcript_path: Some(path.display().to_string()),
        ..Default::default()
    };
    team::reset_transcript_counters();
    assert!(dispatched_names(&db, &keep, &input).is_none());
    assert_eq!(team::transcript_counters(), (0, 0, 0));
    // The same fixture counts the bounded read when the viewer's name is requested.
    crate::bridge::claude::prompt_names(&keep, &input).claude("session", Default::default());
    assert!(team::transcript_counters().2 >= 256 * 1024);
}
