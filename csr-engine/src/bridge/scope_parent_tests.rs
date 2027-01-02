use super::*;
use std::process::Command;

#[test]
fn s4_review3_enrolled_room_requires_matching_pid_and_same_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let mut init = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            init.env_remove(&k);
        }
    }
    assert!(init
        .args(["init", "-q"])
        .arg(&repo_a)
        .status()
        .unwrap()
        .success());

    let me = proc_info(std::process::id()).unwrap();
    let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let (room_a, worktree_a) =
        resolve_room_in(&keep, &repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let outside_canon = outside
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let deadline = Instant::now() + Duration::from_secs(5);

    // Live PID row bound to repo-a.
    store
        .upsert_session(
            &SessionRecord {
                session: "codex-repo-a".into(),
                provider: Provider::Codex,
                room: room_a.clone(),
                worktree: worktree_a.clone(),
                agent_pid: Some(me.pid),
                agent_started_at: Some(me.started_at_us),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    // PID-less row bound to outside.
    let pidless = Origin {
        session: "codex-pidless".into(),
        provider: Provider::Codex,
        worktree: outside_canon.clone(),
    };
    assert!(super::super::store::ensure_enrolled_in(
        &store,
        &room_a,
        &pidless,
        None,
        100.0,
        Some(&worktree_a),
    )
    .unwrap());
    // Live PID row bound to outside (inherited worker).
    let inherited = Origin {
        session: "codex-outside-live".into(),
        provider: Provider::Codex,
        worktree: outside_canon.clone(),
    };
    assert!(super::super::store::ensure_enrolled_in(
        &store,
        &room_a,
        &inherited,
        Some((me.pid, me.started_at_us)),
        100.0,
        Some(&worktree_a),
    )
    .unwrap());

    // 1. PID-less row must not reuse room even for the same cwd.
    assert_eq!(
        enrolled_room_for_session(
            &keep,
            &store,
            "codex-pidless",
            Provider::Codex,
            Some((me.pid, me.started_at_us)),
            &outside,
            deadline,
        ),
        None,
        "pid-less row must not reuse enrolled room"
    );
    // 2. Caller without PID binding must not reuse room.
    assert_eq!(
        enrolled_room_for_session(
            &keep,
            &store,
            "codex-outside-live",
            Provider::Codex,
            None,
            &outside,
            deadline,
        ),
        None,
        "pid-less caller must not reuse enrolled room"
    );
    // 3. Matching live PID whose cwd moved to an unnamed folder must not reuse repo-a.
    assert_eq!(
        enrolled_room_for_session(
            &keep,
            &store,
            "codex-repo-a",
            Provider::Codex,
            Some((me.pid, me.started_at_us)),
            &outside,
            deadline,
        ),
        None,
        "cwd change away from enrolled worktree must not reuse enrolled room"
    );
    // 4. Tailer lookup: declines PID-less row and declined cwd change; accepts matching outside worktree.
    assert_eq!(
        verified_tail_room_for_session(&keep, &store, "codex-pidless", &outside, deadline),
        None,
        "tailer must decline PID-less row"
    );
    assert_eq!(
        verified_tail_room_for_session(&keep, &store, "codex-repo-a", &outside, deadline),
        None,
        "tailer must decline cwd change away from enrolled worktree"
    );
    assert_eq!(
        verified_tail_room_for_session(&keep, &store, "codex-outside-live", &outside, deadline)
            .map(RoomBinding::into_location),
        Some((room_a, outside_canon)),
        "tailer accepts live PID on matching canonical outside worktree"
    );
}
