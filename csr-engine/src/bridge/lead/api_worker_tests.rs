//! An API worker is a managed headless Claude run: the election never counts it as a candidate.
use super::*;

fn api_run(conversation: &str) -> Run {
    serde_json::from_value(serde_json::json!({
        "id": "api1", "lane": "api-sonnet", "worktree": "/tmp/wt", "directory": "/tmp/wt/.csr/r",
        "label": "api-sonnet (API)", "room": "room",
        "lead": {"provider": "claude", "session": "lead", "worktree": "/tmp/wt"},
        "task_key": "k", "conversation": conversation, "provider": "claude",
        "model": "claude-sonnet-5-5", "created": 1.0, "pid": 4242, "start": 7, "argv": "",
        "state": "running", "detail": "", "last_item": "", "grants": [],
        "before": [], "after": [], "attempt": 1
    }))
    .unwrap()
}

#[test]
fn an_api_worker_is_not_an_election_candidate() {
    let runs = [api_run("api-session")];
    // Its session is a managed worker run, so `candidates` marks it "session is a managed worker
    // run" and the election drops it; any other session is not.
    assert!(worker_session(&runs, "api-session", &[]));
    assert!(!worker_session(&runs, "an-interactive-session", &[]));
    // So is its process, when the session id is not captured yet.
    let proc_chain = [scope::ProcInfo {
        pid: 4242,
        ppid: 1,
        started_at_us: 7,
        comm: "claude".into(),
    }];
    assert!(worker_session(&[api_run("")], "unknown", &proc_chain));
}

#[test]
fn a_lane_that_asks_an_api_worker_to_lead_is_refused() {
    let lane: crate::bridge::schema::Lane = toml::from_str(
        "provider = \"claude\"\nbinary = \"/bin/sh\"\ngates = []\nkit = \"k\"\nmax_live = 1\n\
         billing = \"api\"\ncap_usd = 1\njob = \"lead\"\n",
    )
    .unwrap();
    assert_eq!(
        crate::bridge::api_lane::problem(&lane).map(|p| p.0),
        Some("job")
    );
}
