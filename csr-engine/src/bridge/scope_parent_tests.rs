use super::{tests::init_git_repo, *};
use std::process::Command;

#[test]
fn parent_room_fallback_joins_matching_ancestor_and_keeps_worker_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    init_git_repo(&repo);
    let (room, wt) = resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(5))
        .expect("git repo room");
    let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    store
        .upsert_session(
            &SessionRecord {
                session: "claude-parent".into(),
                provider: Provider::Claude,
                room: room.clone(),
                worktree: wt,
                agent_pid: Some(24793),
                agent_started_at: Some(1_000_000),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();

    let chain = vec![
        ProcInfo {
            pid: 72734,
            ppid: 72668,
            started_at_us: 3_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 72668,
            ppid: 24793,
            started_at_us: 2_000_000,
            comm: "zsh".into(),
        },
        ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 1_000_000,
            comm: "claude".into(),
        },
    ];
    let got = resolve_room_or_parent_with_chain(
        &keep,
        &store,
        &outside,
        ancestors_above_pid(&chain, 72734),
        Instant::now() + Duration::from_secs(5),
    );
    assert_eq!(
        got,
        Some((
            room,
            outside
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        ))
    );
}

#[test]
fn parent_room_fallback_returns_none_without_enrolled_ancestor_or_on_pid_reuse_or_left() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let outside = tmp.path().join("outside");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&outside).unwrap();
    init_git_repo(&repo);
    let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let (room, worktree) =
        resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(5)).unwrap();

    let no_ancestor_chain = vec![
        ProcInfo {
            pid: 72734,
            ppid: 72668,
            started_at_us: 3_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 72668,
            ppid: 1,
            started_at_us: 2_000_000,
            comm: "zsh".into(),
        },
    ];
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            &no_ancestor_chain,
            Instant::now() + Duration::from_secs(5),
        ),
        None
    );

    store
        .upsert_session(
            &SessionRecord {
                session: "claude-parent".into(),
                provider: Provider::Claude,
                room: room.clone(),
                worktree,
                agent_pid: Some(24793),
                agent_started_at: Some(1_000_000),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    let reused_pid_chain = vec![ProcInfo {
        pid: 24793,
        ppid: 1,
        started_at_us: 2_000_000,
        comm: "claude".into(),
    }];
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            &reused_pid_chain,
            Instant::now() + Duration::from_secs(5),
        ),
        None
    );

    store.mark_session_left("claude-parent", 110.0).unwrap();
    let matching_chain = vec![ProcInfo {
        pid: 24793,
        ppid: 1,
        started_at_us: 1_000_000,
        comm: "claude".into(),
    }];
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            &matching_chain,
            Instant::now() + Duration::from_secs(5),
        ),
        None
    );
}

#[test]
fn parent_room_fallback_never_overrides_other_git_repo_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    let (room_a, wt_a) = resolve_room_in(&keep, &repo_a, Instant::now() + Duration::from_secs(5))
        .expect("repo_a room");
    let (room_b, wt_b) = resolve_room_in(&keep, &repo_b, Instant::now() + Duration::from_secs(5))
        .expect("repo_b room");
    assert_ne!(room_a, room_b);

    let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    store
        .upsert_session(
            &SessionRecord {
                session: "claude-parent".into(),
                provider: Provider::Claude,
                room: room_a,
                worktree: wt_a,
                agent_pid: Some(24793),
                agent_started_at: Some(1_000_000),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    let chain = vec![ProcInfo {
        pid: 24793,
        ppid: 1,
        started_at_us: 1_000_000,
        comm: "claude".into(),
    }];
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &repo_b,
            &chain,
            Instant::now() + Duration::from_secs(5),
        ),
        Some((room_b, wt_b))
    );
    // Even if git room resolution misses a tight deadline inside repo_b, it never joins room_a.
    let repo_b_sub = repo_b.join("sub");
    std::fs::create_dir_all(&repo_b_sub).unwrap();
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &repo_b_sub,
            &chain,
            Instant::now() - Duration::from_secs(1),
        ),
        None
    );
}

#[test]
fn s4_review_parent_room_declines_ambiguous_shared_host_and_expired_deadline_and_bare_repo() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let outside = tmp.path().join("outside");
    let bare = tmp.path().join("bare.git");
    let parent_repo = tmp.path().join("parent");
    let codex_repo = tmp.path().join("codex");
    init_git_repo(&parent_repo);
    init_git_repo(&codex_repo);
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&bare).unwrap();
    let mut bare_cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            bare_cmd.env_remove(&k);
        }
    }
    assert!(bare_cmd
        .args(["init", "--bare", "-q"])
        .arg(&bare)
        .status()
        .unwrap()
        .success());

    let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (room_parent, parent_worktree) = resolve_room_in(&keep, &parent_repo, deadline).unwrap();
    let (room_codex, codex_worktree) = resolve_room_in(&keep, &codex_repo, deadline).unwrap();
    store
        .upsert_session(
            &SessionRecord {
                session: "claude-grandparent".into(),
                provider: Provider::Claude,
                room: room_parent.clone(),
                worktree: parent_worktree,
                agent_pid: Some(24793),
                agent_started_at: Some(1_000_000),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    // Single live Codex row on synthetic ancestor PID 90002 (unverified/shared host).
    store
        .upsert_session(
            &SessionRecord {
                session: "codex-single".into(),
                provider: Provider::Codex,
                room: room_codex.clone(),
                worktree: codex_worktree.clone(),
                agent_pid: Some(90002),
                agent_started_at: Some(2_000_000),
                last_seen: 101.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    // Two live Codex rows on ancestor PID 90001 (shared app-server host).
    for (sid, seen) in [("codex-a", 102.0), ("codex-b", 103.0)] {
        store
            .upsert_session(
                &SessionRecord {
                    session: sid.into(),
                    provider: Provider::Codex,
                    room: room_codex.clone(),
                    worktree: codex_worktree.clone(),
                    agent_pid: Some(90001),
                    agent_started_at: Some(3_000_000),
                    last_seen: seen,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
    }

    // Ambiguous ancestor (2 live rows) must stop and return None without walking to grandparent.
    let ambiguous_chain = vec![
        ProcInfo {
            pid: 90001,
            ppid: 24793,
            started_at_us: 3_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 1_000_000,
            comm: "claude".into(),
        },
    ];
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            &ambiguous_chain,
            Instant::now() + Duration::from_secs(5),
        ),
        None,
        "ambiguous shared ancestor must block inheritance"
    );

    // Single Codex ancestor whose process argv cannot be verified as non-shared declines inheritance.
    let codex_chain = vec![
        ProcInfo {
            pid: 90002,
            ppid: 24793,
            started_at_us: 2_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 1_000_000,
            comm: "claude".into(),
        },
    ];
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            &codex_chain,
            Instant::now() + Duration::from_secs(5),
        ),
        None,
        "unverified codex ancestor must decline inheritance"
    );

    // Expired deadline must stop before ancestor DB lookup.
    let claude_chain = vec![ProcInfo {
        pid: 24793,
        ppid: 1,
        started_at_us: 1_000_000,
        comm: "claude".into(),
    }];
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            &claude_chain,
            Instant::now() - Duration::from_secs(1),
        ),
        None,
        "expired deadline must decline parent DB lookup"
    );

    // Bare git repository must not fall back to parent room.
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &bare,
            &claude_chain,
            Instant::now() + Duration::from_secs(5),
        ),
        None,
        "bare git repo must not inherit parent room"
    );
}

#[test]
fn s4_review3_zero_row_shared_codex_host_blocks_enrolled_grandparent() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let outside = tmp.path().join("outside");
    let repo = tmp.path().join("grandparent");
    std::fs::create_dir_all(&outside).unwrap();
    init_git_repo(&repo);

    let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let (room_a, worktree) =
        resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(5)).unwrap();
    store
        .upsert_session(
            &SessionRecord {
                session: "claude-grandparent".into(),
                provider: Provider::Claude,
                room: room_a,
                worktree,
                agent_pid: Some(24793),
                agent_started_at: Some(1_000_000),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();

    // Worker -> unenrolled shared Codex host (pid 90003, zero DB rows) -> enrolled grandparent.
    let chain = vec![
        ProcInfo {
            pid: 90010,
            ppid: 90003,
            started_at_us: 5_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 90003,
            ppid: 24793,
            started_at_us: 4_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 1_000_000,
            comm: "claude".into(),
        },
    ];
    let ancestors = ancestors_above_pid(&chain, 90010);
    assert_eq!(
        resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            ancestors,
            Instant::now() + Duration::from_secs(5),
        ),
        None,
        "zero-row shared codex host must stop walk before enrolled grandparent"
    );
}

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
