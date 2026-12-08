#[path = "exec_script.rs"]
mod exec_script;
use std::{fs, sync::Mutex};

/// A herdr that logs every call and reports `argv0` as the foreground process.
/// HERDR_BIN_PATH is process-wide, so the tests that use it take turns.
pub(super) struct FakeHerdr {
    pub(super) dir: tempfile::TempDir,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl FakeHerdr {
    pub(super) fn new(argv0: &str) -> Self {
        static TURNS: Mutex<()> = Mutex::new(());
        let turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (log, who) = (dir.path().join("log"), dir.path().join("argv0"));
        fs::write(&who, argv0).unwrap();
        let session = dir.path().join("session");
        fs::write(&session, "").unwrap();
        let script = dir.path().join("herdr");
        exec_script::write_executable(
            &script,
            format!(
                "#!/bin/sh\necho \"$@\" >> {log}\ncase \"$2\" in\nget) cat {session} ;;\nprocess-info)\n  who=$(cat {who})\n  printf '{{\"result\":{{\"process_info\":{{\"foreground_process_group_id\":7,\"foreground_processes\":[{{\"pid\":7,\"argv0\":\"%s\",\"argv\":[\"%s\"]}}]}}}}}}' \"$who\" \"$who\"\n  ;;\nesac\n",
                log = log.display(),
                who = who.display(),
                session = session.display()
            ),
        );
        std::env::set_var("HERDR_BIN_PATH", &script);
        std::env::remove_var("HERDR_PANE_ID");
        Self { dir, _turn: turn }
    }

    pub(super) fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for FakeHerdr {
    fn drop(&mut self) {
        std::env::remove_var("HERDR_BIN_PATH");
    }
}
