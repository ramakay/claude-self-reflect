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
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn s4_review4_shared_app_server_root_does_not_inherit_launcher_room() {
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
            .args(["-c", "read line", "app-server"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let argv = crate::bridge::agy::process_argv(child.0.id()).expect("app-server argv readable");
    assert_eq!(is_app_server(argv.iter().map(String::as_str)), Some(true));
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
    assert!(store.session_by_id("host-scratch-root").unwrap().is_none());
}
