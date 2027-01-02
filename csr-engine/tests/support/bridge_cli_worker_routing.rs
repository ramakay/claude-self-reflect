use super::{ok, Fixture};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn start(f: &Fixture, lane: Option<&str>, extra: &[&str]) -> Output {
    start_in(f, &f.repo, lane, extra).output().unwrap()
}

fn start_in(f: &Fixture, worktree: &Path, lane: Option<&str>, extra: &[&str]) -> Command {
    let mut cmd = f.cli();
    cmd.arg("run")
        .args(lane)
        .arg("--brief")
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(worktree)
        .args(["--lead", "agy:test-lead"])
        .args(extra);
    cmd
}

fn run_id(output: Output) -> String {
    serde_json::from_str::<Value>(&ok(output)).unwrap()["run"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn refused(output: Output, reason: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{output:?}"
    );
}

#[test]
fn marked_resume_counts_and_invalid_rework_anchors_are_refused() {
    let f = Fixture::new();
    let id = f.id("sol", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    for attempt in 2..=3 {
        assert_eq!(
            run_id(f.cli().args(["resume", &id, "--rework"]).output().unwrap()),
            id
        );
        assert_eq!(f.wait(&id)["attempt"], attempt);
    }
    refused(
        start(&f, Some("sol"), &["--rework-of", &id]),
        "Rework cap reached (2/2)",
    );
    let log = f
        .repo
        .join(".csr/bridge-runs")
        .join(&id)
        .join("log/supervisor.log");
    let old_log = "old supervisor entry\n".repeat(512);
    fs::write(&log, &old_log).unwrap();
    refused(
        f.cli().args(["resume", &id, "--rework"]).output().unwrap(),
        "Rework cap reached (2/2)",
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), old_log);

    let missing = "00000000-0000-4000-8000-000000000001";
    refused(
        start(&f, Some("sol"), &["--rework-of", missing]),
        "missing managed run for rework",
    );
    let id_in_other_room = "00000000-0000-4000-8000-000000000002";
    let other_control = f.keep.join("bridge-control").join(id_in_other_room);
    fs::create_dir(&other_control).unwrap();
    let mut in_other_room = f.wait(&id);
    in_other_room["room"] = Value::from("r_f00000000000");
    in_other_room["id"] = Value::from(id_in_other_room);
    fs::write(
        other_control.join("state.json"),
        serde_json::to_vec(&in_other_room).unwrap(),
    )
    .unwrap();
    refused(
        start(&f, Some("sol"), &["--rework-of", id_in_other_room]),
        "same-room managed worker run",
    );
}
