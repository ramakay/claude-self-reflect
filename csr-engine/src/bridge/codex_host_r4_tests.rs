use super::*;

#[test]
fn s4_review4_non_codex_prompt_is_not_an_app_server() {
    let check = |args: &[&str]| is_app_server(args.iter().copied());
    assert_eq!(check(&["claude", "-p", "app-server"]), Some(false));
    assert_eq!(
        check(&["node", "/bin/codex", "exec", "app-server"]),
        Some(false)
    );
}

#[test]
fn s4_review5_unknown_inline_global_flag_keeps_subcommand_position() {
    let check = |args: &[&str]| is_app_server(args.iter().copied());
    assert_eq!(
        check(&["codex", "--future-flag=value", "exec", "app-server"]),
        Some(false)
    );
    assert_eq!(
        check(&["codex", "--future-flag=value", "app-server"]),
        Some(true)
    );
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn s4_review4_shared_app_server_root_does_not_inherit_launcher_room() {
    assert_codex_root_rooms(&["app-server"], true);
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn s4_review5_unknown_global_flag_allows_exec_worker_inheritance() {
    assert_codex_root_rooms(
        &["--approve-for-me", "exec", "--skip-git-repo-check"],
        false,
    );
    assert_codex_root_rooms(&["--approve-for-me", "app-server"], true);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn assert_codex_root_rooms(args: &[&str], is_host: bool) {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    struct HostProcess(Child);
    impl Drop for HostProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let child = HostProcess(
        Command::new("/bin/sh")
            .arg0("codex")
            .args(["-c", "read line"])
            .args(args)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // On Linux `spawn` can return before the kernel publishes the child's new argv.
    let exec_deadline = Instant::now() + Duration::from_secs(5);
    let argv = loop {
        let argv = crate::bridge::agy::process_argv(child.0.id());
        let done = argv.as_ref().is_some_and(|a| {
            let a: Vec<_> = a.iter().map(String::as_str).collect();
            a.starts_with(&["codex", "-c", "read line"]) && a.ends_with(args)
        });
        if done {
            break argv.expect("Codex argv readable");
        }
        assert!(
            Instant::now() < exec_deadline,
            "Codex argv not ready: {argv:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let argv: Vec<_> = argv.iter().map(String::as_str).collect();
    assert!(argv.ends_with(args), "unexpected Codex argv: {argv:?}");
    let mut host_process = scope::proc_info(child.0.id()).unwrap();
    host_process.comm = "codex".into();
    let mut launcher = scope::proc_info(std::process::id()).unwrap();
    launcher.comm = "claude".into();
    assert_eq!(host_process.ppid, launcher.pid);

    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let named = tmp.path().join("named");
    let scratch = tmp.path().join("scratch");
    std::fs::create_dir_all(&named).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    scope::folder_rooms::add(&keep, &tmp.path().join("home"), &named, deadline).unwrap();
    let (room, worktree) = scope::resolve_room_in(&keep, &named, deadline).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "launcher".into(),
            worktree,
        },
        Some((launcher.pid, launcher.started_at_us)),
        now,
    )
    .unwrap();

    let chain = [host_process, launcher];
    for (sid, cwd) in [("host-named-root", named), ("host-scratch-root", scratch)] {
        let input = CodexHookInput {
            session_id: Some(sid.into()),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            ..Default::default()
        };
        super::super::handle_hook_with_chain(
            &keep,
            "session-start",
            &input,
            &chain,
            &mut Vec::new(),
            now,
        )
        .unwrap();
    }
    assert_eq!(
        store
            .session_by_id("host-named-root")
            .unwrap()
            .unwrap()
            .room,
        room
    );
    let scratch_room = store
        .session_by_id("host-scratch-root")
        .unwrap()
        .map(|row| row.room);
    assert_eq!(scratch_room.as_deref(), (!is_host).then_some(room.as_str()));
    assert_eq!(is_app_server(argv.into_iter()), Some(is_host));
}
