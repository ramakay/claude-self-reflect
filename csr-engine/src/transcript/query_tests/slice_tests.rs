use super::*;

fn echo_fixture(dir: &std::path::Path, value: &str) -> std::path::PathBuf {
    let path = dir.join("tool-echo.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    for n in 1..=4 {
        let row = serde_json::json!({
            "type":"user",
            "message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":format!("call-{n}"),
                 "is_error":n == 3, "content":value}
            ]}
        });
        writeln!(file, "{row}").unwrap();
    }
    writeln!(
        file,
        r#"{{"type":"user","message":{{"role":"user","content":"keep this request"}}}}"#
    )
    .unwrap();
    path
}

#[test]
fn slice_echo_references_only_exact_complete_tool_results_on_this_page() {
    let dir = tempfile::tempdir().unwrap();
    let payload = "local report Δ ".repeat(64);
    let path = echo_fixture(dir.path(), &payload);
    let mut req = slice_req(&path);
    let out = transcript::run(dir.path(), &req);
    assert_eq!(out.matches("[identical tool output to turn 1]").count(), 2);
    assert_eq!(out.matches("local report").count(), 128);
    assert!(out.contains("tool_result: error"));
    assert!(out.contains("[turn 5]"));
    req.turns = Some((2, None));
    let page = transcript::run(dir.path(), &req);
    assert!(!page.contains("output to turn 1"));
    assert!(page.contains("[identical tool output to turn 2]"));
    assert_eq!(page.matches("local report").count(), 128);
}

#[test]
fn slice_echo_preserves_full_json_and_explicit_results_and_never_folds_a_cut() {
    let dir = tempfile::tempdir().unwrap();
    let path = echo_fixture(dir.path(), &"whole result ".repeat(30));
    let mut req = slice_req(&path);
    req.json = true;
    let raw = transcript::run(dir.path(), &req);
    assert!(!raw.contains("identical tool output"));
    assert_eq!(raw.matches("whole result").count(), 120);
    req.json = false;
    req.result_chars = Some(800);
    let explicit = transcript::run(dir.path(), &req);
    assert_eq!(explicit.matches("whole result").count(), 120);
    let path = echo_fixture(dir.path(), &"long result ".repeat(410));
    let cut = transcript::run(dir.path(), &slice_req(&path));
    assert!(cut.contains("[cut:"));
    assert!(!cut.contains("identical tool output"));
}

#[test]
fn slice_echo_releases_space_for_later_turns_under_the_same_budget() {
    let dir = tempfile::tempdir().unwrap();
    let payload = "checked output ".repeat(72);
    let path = echo_fixture(dir.path(), &payload);
    let mut req = slice_req(&path);
    req.budget_chars = 3000;
    let page = transcript::run(dir.path(), &req);
    assert!(page.contains("keep this request"));
    assert!(page.chars().count() <= req.budget_chars);
    req.result_chars = Some(crate::transcript::DEFAULT_RESULT_CHARS);
    let full = transcript::run(dir.path(), &req);
    assert!(!full.contains("keep this request"));
    assert!(full.contains("to continue"));
}
