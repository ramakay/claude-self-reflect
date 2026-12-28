//! Real setup and uninstall in isolated homes. External CLIs are absent.
use csr_engine::bridge::setup_agy::{AGY_BRIDGE_ALLOW_RULES, AGY_MCP_NAME};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

struct Home {
    dir: tempfile::TempDir,
    binary: PathBuf,
}

const SETTINGS: &str = ".gemini/antigravity-cli/settings.json";
const HOOKS: &str = ".gemini/config/hooks.json";
const MCP: &str = ".gemini/config/mcp_config.json";
const RECEIPT: &str = ".claude-self-reflect/csr-companion/agy-allow-rules.json";
const WRITER_LOCK: &str = ".claude-self-reflect/agy-allow-rules.lock";

fn tree_entries(root: &Path) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    let entries = match fs::read_dir(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return paths,
        result => result.unwrap(),
    };
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            paths.extend(tree_entries(&path));
        }
        paths.insert(path);
    }
    paths
}

#[cfg(target_os = "macos")]
struct ImmutableFile(std::ffi::CString);

#[cfg(target_os = "macos")]
impl ImmutableFile {
    fn new(path: &Path) -> Self {
        use std::os::unix::ffi::OsStrExt;

        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            unsafe { libc::chflags(path.as_ptr(), libc::UF_IMMUTABLE) },
            0
        );
        Self(path)
    }
}

#[cfg(target_os = "macos")]
impl Drop for ImmutableFile {
    fn drop(&mut self) {
        assert_eq!(unsafe { libc::chflags(self.0.as_ptr(), 0) }, 0);
    }
}

impl Home {
    fn new() -> Self {
        Self::with_binary("My Tools/csr-engine")
    }

    fn with_binary(relative: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join(relative);
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        let source = Path::new(env!("CARGO_BIN_EXE_csr-engine"));
        // macOS can SIGKILL a process started through a hard link while another test deletes its
        // own link to the same file. An APFS copy is a clone, so it takes no extra space.
        if cfg!(target_os = "macos") || fs::hard_link(source, &binary).is_err() {
            fs::copy(source, &binary).unwrap();
        }
        fs::create_dir_all(dir.path().join(".gemini/config")).unwrap();
        fs::create_dir_all(dir.path().join(".gemini/antigravity-cli")).unwrap();
        Self { dir, binary }
    }

    fn invoke(&self, args: &[&str]) -> (ExitStatus, String) {
        let home = self.dir.path();
        let output = Command::new(&self.binary)
            .args(args)
            .env_clear()
            .env("HOME", home)
            .env("PATH", home.join("empty-path"))
            .env("CODEX_HOME", home.join(".codex"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("CSR_NO_PANE", "1")
            .env("CSR_NO_AGY", "1")
            .current_dir(home)
            .output()
            .unwrap();
        let log = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status, log)
    }

    fn run(&self, args: &[&str]) -> String {
        let (status, log) = self.invoke(args);
        if args == ["uninstall", "--yes"] {
            // With PATH empty the global uninstall cannot verify the Claude plugin.
            assert_eq!(status.code(), Some(1), "{log}");
            assert!(
                log.contains("could not confirm the plugin is gone (could not run claude"),
                "{log}"
            );
            assert!(log.contains("could not confirm marketplace"), "{log}");
            assert!(!log.contains("agy uninstall:"), "{log}");
        } else {
            assert!(status.success(), "{log}");
        }
        log
    }

    fn setup(&self) -> String {
        self.run(&["companion", "bridge", "on"])
    }
    fn uninstall(&self) {
        self.run(&["uninstall", "--yes"]);
    }
    fn purge(&self, external: Option<&Path>) -> (ExitStatus, String) {
        let data = self.file(".claude-self-reflect");
        let roots = || std::iter::once(data.as_path()).chain(external);
        let before: BTreeSet<_> = roots().flat_map(tree_entries).collect();
        let (status, log) = self.invoke(&["uninstall", "--yes", "--purge"]);
        let after: BTreeSet<_> = roots().flat_map(tree_entries).collect();
        let added: Vec<_> = after.difference(&before).collect();
        assert!(added.is_empty(), "purge left new entries: {added:?}\n{log}");
        (status, log)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    fn create_database(&self) -> PathBuf {
        let db = self.file(".claude-self-reflect/csr-engine.db");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE chunks (id INTEGER PRIMARY KEY)")
            .unwrap();
        db
    }
    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.file(name)).unwrap()).unwrap()
    }
    fn write(&self, name: &str, value: Value) {
        fs::write(self.file(name), value.to_string()).unwrap();
    }
    fn register(&self, command: &str) {
        self.write(MCP, json!({"mcpServers":{AGY_MCP_NAME:{"command":command,"args":[],"env":{"CSR_NO_MIRROR":"1"}}}}));
    }
    fn upgrade(&self) {
        self.register(self.binary.to_str().unwrap());
        self.write(
            SETTINGS,
            json!({"permissions":{"allow":&AGY_BRIDGE_ALLOW_RULES[..3]}}),
        );
        self.setup();
    }

    fn relocated_legacy(&self) -> PathBuf {
        let old = fs::canonicalize(self.dir.path())
            .unwrap()
            .join("opt/old/csr-engine");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        // The old path resolves, but this stand-in cannot run.
        fs::write(&old, b"old executable").unwrap();
        self.register(old.to_str().unwrap());
        let hook = |event| {
            json!({
                "type": "command",
                "command": format!("{} companion bridge hook agy {event}", old.display()),
                "timeout": 5
            })
        };
        self.write(
            HOOKS,
            json!({"csr-bridge":{
                "SessionStart": [hook("session-start")],
                "PreInvocation": [hook("pre-invocation")],
                "PostToolUse": [{
                    "matcher": "edit_file|write_file|run_command",
                    "hooks": [hook("post-tool-use")]
                }],
                "Stop": [hook("stop")]
            }}),
        );
        self.write(
            SETTINGS,
            json!({"permissions":{"allow":&AGY_BRIDGE_ALLOW_RULES[..3]}}),
        );
        old
    }
}

#[test]
fn clean_spaced_install_records_all_19_and_uninstall_removes_all_three_entries() {
    let h = Home::new();
    h.setup();
    let receipt = h.read(RECEIPT);
    assert_eq!(
        receipt["owned"]["binary"],
        json!(fs::canonicalize(&h.binary).unwrap())
    );
    assert_eq!(receipt["owned"]["grants"], json!(AGY_BRIDGE_ALLOW_RULES));
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
    h.uninstall();
    assert!(h.read(HOOKS).get("csr-bridge").is_none());
    assert!(h.read(MCP)["mcpServers"].get(AGY_MCP_NAME).is_none());
    assert!(h.read(SETTINGS).pointer("/permissions/allow").is_none());
}

#[test]
fn setup_writes_agy_grants_when_data_root_is_read_only() {
    use std::os::unix::fs::PermissionsExt;

    // Root can create the lock regardless of the directory's mode bits.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let h = Home::new();
    let data = h.file(".claude-self-reflect");
    fs::create_dir_all(h.file(RECEIPT).parent().unwrap()).unwrap();
    let original = fs::metadata(&data).unwrap().permissions();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o555)).unwrap();

    let (status, log) = h.invoke(&["companion", "bridge", "on"]);
    fs::set_permissions(&data, original).unwrap();

    assert!(status.success(), "{log}");
    let warning = "Warning: agy setup could not create the data-root lock. Continuing without it.";
    assert_eq!(
        log.lines().filter(|line| *line == warning).count(),
        1,
        "{log}"
    );
    assert!(!h.file(WRITER_LOCK).exists(), "{log}");
    assert_eq!(
        h.read(RECEIPT)["owned"]["grants"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
}

#[test]
fn upgrade_adopts_three_legacy_grants() {
    let h = Home::new();
    h.upgrade();
    assert_eq!(
        h.read(RECEIPT)["owned"]["grants"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
}

#[test]
fn upgrade_uninstall_keeps_user_rule_and_registration() {
    let h = Home::new();
    h.upgrade();
    let mut settings = h.read(SETTINGS);
    settings["permissions"]["allow"]
        .as_array_mut()
        .unwrap()
        .push(json!("command(git)"));
    h.write(SETTINGS, settings);
    h.uninstall();
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!(["command(git)"])
    );
    assert_eq!(
        h.read(MCP)["mcpServers"][AGY_MCP_NAME]["env"]["CSR_NO_MIRROR"],
        "1"
    );
}

#[test]
fn preexisting_spaced_registration_preserves_env_for_each_quoting() {
    for quote in ["", "'", "\""] {
        let h = Home::new();
        h.register(&format!("{quote}{}{quote}", h.binary.display()));
        let before = fs::read(h.file(MCP)).unwrap();
        h.setup();
        assert_eq!(
            h.read(SETTINGS)["permissions"]["allow"],
            json!(AGY_BRIDGE_ALLOW_RULES)
        );
        assert_eq!(fs::read(h.file(MCP)).unwrap(), before);
    }
}

#[test]
fn failed_hooks_backup_keeps_registration_environment_and_all_configs() {
    let h = Home::new();
    h.register(h.binary.to_str().unwrap());
    let before = fs::read(h.file(MCP)).unwrap();
    let target = h.file(&"a".repeat(250));
    fs::write(&target, "{}").unwrap();
    std::os::unix::fs::symlink(&target, h.file(HOOKS)).unwrap();
    assert!(h.setup().contains("could not back up"));
    assert_eq!(fs::read(h.file(MCP)).unwrap(), before);
    assert_eq!(fs::read(target).unwrap(), b"{}");
    assert!(!h.file(RECEIPT).exists());
    assert!(!h.file(SETTINGS).exists());
}

#[test]
fn foreign_same_basename_receives_no_hooks_or_grants() {
    let h = Home::new();
    let foreign = h.file("csr-engine");
    fs::write(&foreign, "").unwrap();
    h.register(foreign.to_str().unwrap());
    assert!(h.setup().contains("foreign"));
    assert!(!h.file(HOOKS).exists());
    assert!(!h.file(SETTINGS).exists());
}

#[test]
fn foreign_registration_keeps_legacy_grants_on_uninstall() {
    let h = Home::new();
    h.register("/opt/foreign/csr-engine");
    h.write(
        SETTINGS,
        json!({"permissions":{"allow":&AGY_BRIDGE_ALLOW_RULES[..3]}}),
    );
    let before = fs::read(h.file(SETTINGS)).unwrap();
    h.uninstall();
    assert_eq!(fs::read(h.file(SETTINGS)).unwrap(), before);
}

#[test]
fn never_installed_home_keeps_all_matching_rules() {
    let h = Home::new();
    h.write(
        SETTINGS,
        json!({"permissions":{"allow":AGY_BRIDGE_ALLOW_RULES}}),
    );
    let before = fs::read(h.file(SETTINGS)).unwrap();
    h.uninstall();
    assert_eq!(fs::read(h.file(SETTINGS)).unwrap(), before);
}

#[test]
fn user_grant_and_changed_hook_and_server_are_preserved() {
    let h = Home::new();
    let rule = AGY_BRIDGE_ALLOW_RULES[12];
    h.write(SETTINGS, json!({"permissions":{"allow":[rule]}}));
    h.setup();
    let hooks = h.read(HOOKS);
    h.write(HOOKS, hooks);
    let reformatted = fs::read(h.file(HOOKS)).unwrap();
    h.register(h.binary.to_str().unwrap());
    h.uninstall();
    assert_eq!(fs::read(h.file(HOOKS)).unwrap(), reformatted);
    assert_eq!(
        h.read(MCP)["mcpServers"][AGY_MCP_NAME]["env"]["CSR_NO_MIRROR"],
        "1"
    );
    assert_eq!(h.read(SETTINGS)["permissions"]["allow"], json!([rule]));
}

#[test]
fn retry_after_settings_rename_preserves_readded_legacy_and_read_grants() {
    let h = Home::new();
    h.upgrade();
    let mut receipt = h.read(RECEIPT);
    let mut removed = receipt["owned"].clone();
    removed["grants"] = json!([]);
    // Durable state between renaming the staged settings and finalizing the receipt.
    receipt["pending"] = json!({"staged":h.file("consumed-temp-file"),"after":removed});
    h.write(RECEIPT, receipt);
    let readded =
        json!({"permissions":{"allow":[AGY_BRIDGE_ALLOW_RULES[0],AGY_BRIDGE_ALLOW_RULES[5]]}});
    h.write(SETTINGS, readded.clone());
    h.uninstall();
    h.uninstall();
    assert_eq!(h.read(SETTINGS), readded);
}

#[test]
fn legacy_uninstall_only_removes_three_grants_for_the_running_engine() {
    let h = Home::new();
    h.register(h.binary.to_str().unwrap());
    h.write(
        SETTINGS,
        json!({"permissions":{"allow":&AGY_BRIDGE_ALLOW_RULES[..4]}}),
    );
    h.uninstall();
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!([AGY_BRIDGE_ALLOW_RULES[3]])
    );
    h.write(
        SETTINGS,
        json!({"permissions":{"allow":[AGY_BRIDGE_ALLOW_RULES[0]]}}),
    );
    h.uninstall();
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!([AGY_BRIDGE_ALLOW_RULES[0]])
    );
}

#[test]
fn relocated_legacy_install_refreshes_both_paths_and_keeps_its_grants() {
    let h = Home::with_binary("opt/new/csr-engine");
    let old = h.relocated_legacy();
    let before = fs::read_to_string(h.file(MCP)).unwrap();
    let current = fs::canonicalize(&h.binary).unwrap();
    assert!(!h.setup().contains("foreign"));
    assert_eq!(
        fs::read_to_string(h.file(MCP)).unwrap(),
        before.replace(old.to_str().unwrap(), current.to_str().unwrap())
    );
    let hooks = fs::read_to_string(h.file(HOOKS)).unwrap();
    assert_eq!(hooks.matches(current.to_str().unwrap()).count(), 4);
    assert!(!hooks.contains(old.to_str().unwrap()));
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
    assert_eq!(
        h.read(RECEIPT)["owned"]["grants"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
    h.uninstall();
    assert!(h.read(SETTINGS).pointer("/permissions/allow").is_none());
    assert!(h.read(HOOKS).get("csr-bridge").is_none());
    assert!(h.read(MCP)["mcpServers"].get(AGY_MCP_NAME).is_none());
}

#[cfg(target_os = "macos")]
fn assert_relocation_retries_after_failed_rename(blocked: &str, before_retry: impl FnOnce(&Home)) {
    let h = Home::with_binary("opt/new/csr-engine");
    let old = h.relocated_legacy();
    let current = fs::canonicalize(&h.binary).unwrap();
    let before = fs::read(h.file(blocked)).unwrap();
    let immutable = ImmutableFile::new(&h.file(blocked));
    let (_, log) = h.invoke(&["companion", "bridge", "on"]);
    drop(immutable);
    assert!(log.contains("bridge vendor setup failed"), "{log}");
    assert!(log.contains("Operation not permitted"), "{log}");
    assert_eq!(fs::read(h.file(blocked)).unwrap(), before);
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!(&AGY_BRIDGE_ALLOW_RULES[..3])
    );
    let owned = h.read(RECEIPT)["owned"].clone();
    assert_eq!(owned["relocation_from"], json!(old));
    assert!(owned["hooks"].is_string() && owned["mcp"].is_string());
    let registered = if blocked == HOOKS { &current } else { &old };
    assert_eq!(
        h.read(MCP)["mcpServers"][AGY_MCP_NAME]["command"],
        json!(registered)
    );

    before_retry(&h);
    let log = h.setup();
    assert!(!log.contains("foreign") && !log.contains("failed"), "{log}");
    assert_eq!(
        h.read(MCP)["mcpServers"][AGY_MCP_NAME]["command"],
        json!(current)
    );
    let hooks = fs::read_to_string(h.file(HOOKS)).unwrap();
    assert_eq!(hooks.matches(current.to_str().unwrap()).count(), 4);
    assert!(!hooks.contains(old.to_str().unwrap()));
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
    let receipt = h.read(RECEIPT);
    assert_eq!(receipt["owned"]["binary"], json!(current));
    assert_eq!(receipt["owned"]["grants"], json!(AGY_BRIDGE_ALLOW_RULES));
    assert!(receipt["pending"].is_null());
    assert!(receipt["owned"]["relocation_from"].is_null());
}

#[cfg(target_os = "macos")]
#[test]
fn relocated_legacy_install_retries_after_failed_hooks_rename() {
    assert_relocation_retries_after_failed_rename(HOOKS, |_| {});
}

#[cfg(target_os = "macos")]
#[test]
fn relocated_legacy_install_recreates_deleted_hooks_on_retry() {
    assert_relocation_retries_after_failed_rename(HOOKS, |h| {
        let mut hooks = h.read(HOOKS);
        hooks.as_object_mut().unwrap().remove("csr-bridge").unwrap();
        h.write(HOOKS, hooks);
    });
}

#[cfg(target_os = "macos")]
#[test]
fn relocated_legacy_install_retries_after_failed_mcp_rename() {
    assert_relocation_retries_after_failed_rename(MCP, |_| {});
}

#[test]
fn relocated_legacy_uninstall_recognizes_the_whole_signature() {
    let h = Home::with_binary("opt/new/csr-engine");
    fs::remove_file(h.relocated_legacy()).unwrap();
    h.write(
        SETTINGS,
        json!({"permissions":{"allow":&AGY_BRIDGE_ALLOW_RULES[..4]}}),
    );
    h.uninstall();
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!([AGY_BRIDGE_ALLOW_RULES[3]])
    );
    assert!(h.read(HOOKS).get("csr-bridge").is_none());
    assert!(h.read(MCP)["mcpServers"].get(AGY_MCP_NAME).is_none());
}

#[test]
fn relocated_legacy_requires_exact_mcp_and_hook_arguments() {
    for edit_mcp in [true, false] {
        let h = Home::with_binary("opt/new/csr-engine");
        h.relocated_legacy();
        if edit_mcp {
            let mut mcp = h.read(MCP);
            mcp["mcpServers"][AGY_MCP_NAME]["args"] = json!(["other"]);
            h.write(MCP, mcp);
        } else {
            let mut hooks = h.read(HOOKS);
            let command = &mut hooks["csr-bridge"]["Stop"][0]["command"];
            *command = json!(format!("{} extra", command.as_str().unwrap()));
            h.write(HOOKS, hooks);
        }
        let before = [SETTINGS, MCP, HOOKS].map(|name| fs::read(h.file(name)).unwrap());
        assert!(h.setup().contains("foreign"));
        h.uninstall();
        assert!(!h.file(RECEIPT).exists());
        assert_eq!(
            [SETTINGS, MCP, HOOKS].map(|name| fs::read(h.file(name)).unwrap()),
            before
        );
    }
}

#[test]
fn manually_repointed_receipted_registration_keeps_all_grant_ownership() {
    let mut h = Home::with_binary("opt/old/csr-engine");
    h.setup();
    let new = h.file("opt/new/csr-engine");
    fs::create_dir(new.parent().unwrap()).unwrap();
    fs::rename(&h.binary, &new).unwrap();
    h.binary = new;
    h.register(h.binary.to_str().unwrap());
    let before = fs::read(h.file(MCP)).unwrap();
    h.setup();
    let receipt = h.read(RECEIPT);
    let current = fs::canonicalize(&h.binary).unwrap();
    assert_eq!(receipt["owned"]["binary"], json!(current));
    assert_eq!(receipt["owned"]["grants"], json!(AGY_BRIDGE_ALLOW_RULES));
    assert_eq!(fs::read(h.file(MCP)).unwrap(), before);
    let hooks = fs::read_to_string(h.file(HOOKS)).unwrap();
    assert_eq!(hooks.matches(current.to_str().unwrap()).count(), 4);
    h.uninstall();
    assert!(h.read(SETTINGS).pointer("/permissions/allow").is_none());
    assert_eq!(fs::read(h.file(MCP)).unwrap(), before);
}

#[cfg(target_os = "macos")]
#[test]
fn retry_after_zero_grant_removals_keeps_readded_grants() {
    let h = Home::new();
    h.setup();
    h.write(SETTINGS, json!({"permissions":{"allow":[]}}));
    let mcp = fs::read(h.file(MCP)).unwrap();
    // A backup can read this file, but rename cannot replace it. This stops
    // the real uninstall between the hook and MCP removals.
    let immutable = ImmutableFile::new(&h.file(MCP));
    let (status, log) = h.invoke(&["uninstall", "--yes"]);
    drop(immutable);
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(log.contains("agy uninstall:"), "{log}");
    assert!(h.read(HOOKS).get("csr-bridge").is_none(), "{log}");
    assert_eq!(fs::read(h.file(MCP)).unwrap(), mcp);
    let owned = &h.read(RECEIPT)["owned"];
    assert_eq!(owned["grants"], json!([]));
    assert!(owned["mcp"].is_string());

    let readded =
        json!({"permissions":{"allow":[AGY_BRIDGE_ALLOW_RULES[0],AGY_BRIDGE_ALLOW_RULES[5]]}});
    h.write(SETTINGS, readded.clone());
    h.uninstall();
    assert_eq!(h.read(SETTINGS), readded);
    assert!(h.read(MCP)["mcpServers"].get(AGY_MCP_NAME).is_none());
}

#[test]
fn uninstall_cleans_receipted_grants_after_the_mcp_entry_is_removed() {
    let h = Home::new();
    h.setup();
    h.write(
        MCP,
        json!({"mcpServers":{"other":{"command":"/opt/other"}}}),
    );
    let mcp = fs::read(h.file(MCP)).unwrap();
    h.uninstall();
    assert!(h.read(SETTINGS).pointer("/permissions/allow").is_none());
    assert!(h.read(HOOKS).get("csr-bridge").is_none());
    assert_eq!(fs::read(h.file(MCP)).unwrap(), mcp);
    assert_eq!(h.read(RECEIPT)["owned"]["grants"], json!([]));
}

#[test]
fn malformed_settings_leaves_receipt_available_after_uninstall_with_or_without_purge() {
    for args in [
        &["uninstall", "--yes"][..],
        &["uninstall", "--yes", "--purge"],
    ] {
        let h = Home::new();
        h.setup();
        let settings = fs::read(h.file(SETTINGS)).unwrap();
        fs::write(h.file(SETTINGS), b"{").unwrap();
        let (status, log) = if args.contains(&"--purge") {
            h.purge(None)
        } else {
            h.invoke(args)
        };
        assert_eq!(status.code(), Some(1), "{log}");
        assert!(
            log.contains("agy uninstall:") && log.contains("settings.json is not valid JSON"),
            "{log}"
        );
        assert!(h.read(HOOKS).get("csr-bridge").is_none());
        assert!(h.read(MCP)["mcpServers"].get(AGY_MCP_NAME).is_none());
        assert_eq!(fs::read(h.file(SETTINGS)).unwrap(), b"{");
        let owned = &h.read(RECEIPT)["owned"];
        assert_eq!(owned["grants"], json!(AGY_BRIDGE_ALLOW_RULES));
        assert!(owned["hooks"].is_null() && owned["mcp"].is_null());
        fs::write(h.file(SETTINGS), settings).unwrap();
        if args.contains(&"--purge") {
            let (_, log) = h.purge(None);
            assert!(!log.contains("agy uninstall:"), "{log}");
            assert!(!h.file(RECEIPT).exists(), "{log}");
        } else {
            h.uninstall();
        }
        assert!(h.read(SETTINGS).pointer("/permissions/allow").is_none());
    }
}

#[test]
fn purge_preserves_unfinished_receipt_in_symlinked_companion_directory() {
    let h = Home::new();
    h.setup();
    let receipt = h.file(RECEIPT);
    let companion = receipt.parent().unwrap();
    let real = companion.with_file_name("companion-real");
    fs::rename(companion, &real).unwrap();
    std::os::unix::fs::symlink(&real, companion).unwrap();
    fs::write(h.file(SETTINGS), b"{").unwrap();

    let (status, log) = h.purge(None);
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(log.contains("settings.json is not valid JSON"), "{log}");
    assert!(
        log.contains("agy ownership receipt still lists unfinished work"),
        "{log}"
    );
    assert!(real.join(receipt.file_name().unwrap()).is_file(), "{log}");
    assert_eq!(
        h.read(RECEIPT)["owned"]["grants"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
}

#[test]
fn purge_preserves_unfinished_receipt_when_companion_points_to_data_root() {
    let h = Home::new();
    h.setup();
    let receipt = h.file(RECEIPT);
    let companion = receipt.parent().unwrap();
    let data = companion.parent().unwrap();
    let root_receipt = data.join(receipt.file_name().unwrap());
    fs::rename(&receipt, &root_receipt).unwrap();
    fs::remove_dir_all(companion).unwrap();
    std::os::unix::fs::symlink(".", companion).unwrap();
    fs::write(h.file(SETTINGS), b"{").unwrap();

    let (status, log) = h.purge(None);
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(log.contains("settings.json is not valid JSON"), "{log}");
    assert!(
        log.contains("agy ownership receipt still lists unfinished work"),
        "{log}"
    );
    assert!(root_receipt.is_file(), "{log}");
    assert_eq!(
        h.read(RECEIPT)["owned"]["grants"],
        json!(AGY_BRIDGE_ALLOW_RULES)
    );
}

fn purge_with_external_companion(mode: u32) {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let h = Home::new();
    let receipt = h.file(RECEIPT);
    let companion = receipt.parent().unwrap();
    let db = h.create_database();
    let external = tempfile::tempdir().unwrap();
    fs::set_permissions(external.path(), fs::Permissions::from_mode(mode)).unwrap();
    symlink(external.path(), companion).unwrap();

    let (_, log) = h.purge(Some(external.path()));
    assert!(log.contains("data: deleted"), "{log}");
    assert!(!db.exists(), "{log}");
    assert_eq!(
        fs::symlink_metadata(companion).unwrap_err().kind(),
        std::io::ErrorKind::NotFound,
        "{log}"
    );
    assert!(
        fs::read_dir(external.path()).unwrap().next().is_none(),
        "{log}"
    );
}

#[test]
fn purge_unlinks_read_only_external_companion_directory_and_deletes_database() {
    purge_with_external_companion(0o555);
}

#[test]
fn purge_leaves_writable_external_companion_directory_empty() {
    purge_with_external_companion(0o755);
}

fn unregistered_agy_with_external_companion() -> (Home, tempfile::TempDir) {
    let h = Home::new();
    let external = tempfile::tempdir().unwrap();
    fs::write(external.path().join("user-file"), b"keep").unwrap();
    let receipt = h.file(RECEIPT);
    let companion = receipt.parent().unwrap();
    fs::create_dir_all(companion.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(external.path(), companion).unwrap();
    h.write(MCP, json!({}));
    (h, external)
}

#[test]
fn purge_leaves_external_companion_entries_unchanged_with_unregistered_agy() {
    let (h, external) = unregistered_agy_with_external_companion();
    let db = h.create_database();
    let before = tree_entries(external.path());

    let (_, log) = h.purge(Some(external.path()));
    assert!(log.contains("data: deleted"), "{log}");
    assert!(!db.exists(), "{log}");
    assert_eq!(tree_entries(external.path()), before, "{log}");
    assert!(!h.file(WRITER_LOCK).exists(), "{log}");
}

#[test]
fn plain_uninstall_leaves_external_companion_entries_unchanged_with_unregistered_agy() {
    let (h, external) = unregistered_agy_with_external_companion();
    let before = tree_entries(external.path());

    h.uninstall();
    assert_eq!(tree_entries(external.path()), before);
    assert!(h.file(WRITER_LOCK).is_file());
}

#[test]
fn purge_deletes_database_when_external_receipt_is_a_symlink_loop() {
    use std::os::unix::fs::symlink;

    let h = Home::new();
    let db = h.create_database();
    let external = tempfile::tempdir().unwrap();
    let receipt = h.file(RECEIPT);
    let external_receipt = external.path().join(receipt.file_name().unwrap());
    symlink(external.path(), receipt.parent().unwrap()).unwrap();
    symlink(external_receipt.file_name().unwrap(), &external_receipt).unwrap();

    let (_, log) = h.purge(Some(external.path()));
    assert!(log.contains("data: deleted"), "{log}");
    assert!(!db.exists(), "{log}");
    assert_eq!(
        fs::symlink_metadata(external_receipt.with_extension("lock"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "{log}"
    );
}

fn purge_with_read_only_external_receipt_pointing_to(target_dir: &str) {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let h = Home::new();
    let db = h.create_database();
    let external = tempfile::tempdir().unwrap();
    let receipt = h.file(RECEIPT);
    let external_receipt = external.path().join(receipt.file_name().unwrap());
    let real = db.parent().unwrap().join(target_dir);
    fs::create_dir_all(&real).unwrap();
    let resolved_receipt = real.join(receipt.file_name().unwrap());
    fs::write(
        &resolved_receipt,
        json!({"owned":{"binary":h.binary,"grants":[]},"pending":null}).to_string(),
    )
    .unwrap();
    symlink(&resolved_receipt, &external_receipt).unwrap();
    symlink(external.path(), receipt.parent().unwrap()).unwrap();
    fs::set_permissions(external.path(), fs::Permissions::from_mode(0o555)).unwrap();

    let (_, log) = h.purge(Some(external.path()));
    fs::set_permissions(external.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(log.contains("data: deleted"), "{log}");
    assert!(!db.exists(), "{log}");
    assert!(!resolved_receipt.exists(), "{log}");
    assert_eq!(
        fs::symlink_metadata(external_receipt.with_extension("lock"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "{log}"
    );
}

#[test]
fn purge_deletes_database_when_read_only_external_receipt_points_inside() {
    purge_with_read_only_external_receipt_pointing_to("companion-real");
}

#[test]
fn purge_deletes_database_when_read_only_external_receipt_points_to_data_root() {
    purge_with_read_only_external_receipt_pointing_to(".");
}

#[test]
fn purge_ignores_lock_beside_linked_receipt_target() {
    let h = Home::new();
    let db = h.create_database();
    let receipt = h.file(RECEIPT);
    fs::create_dir_all(receipt.parent().unwrap()).unwrap();
    let snapshot = db.with_file_name("snapshot.json");
    fs::write(
        &snapshot,
        json!({"owned":{"binary":h.binary,"grants":[]},"pending":null}).to_string(),
    )
    .unwrap();
    std::os::unix::fs::symlink(&snapshot, receipt).unwrap();
    let lock = fs::File::create(snapshot.with_extension("lock")).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();

    let (_, log) = h.purge(None);
    assert!(log.contains("data: deleted"), "{log}");
    assert!(!db.exists(), "{log}");
    assert!(!snapshot.exists(), "{log}");
}

#[test]
fn purge_stops_when_csr_writer_holds_lock_before_first_receipt() {
    let h = Home::new();
    let db = h.create_database();
    let receipt = h.file(RECEIPT);
    fs::create_dir_all(receipt.parent().unwrap()).unwrap();
    let lock_path = h.file(WRITER_LOCK);
    let lock = fs::File::create(&lock_path).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();

    let (status, log) = h.purge(None);
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(log.contains("agy ownership receipt lock is held"), "{log}");
    assert!(db.is_file(), "{log}");
    assert!(lock_path.is_file(), "{log}");
    assert!(!receipt.exists(), "{log}");
}

#[test]
fn purge_stops_when_csr_writer_holds_uppercase_lock_before_first_receipt() {
    let h = Home::new();
    let db = h.create_database();
    let receipt = h.file(RECEIPT);
    fs::create_dir_all(receipt.parent().unwrap()).unwrap();
    let lock_path = db.with_file_name("AGY-ALLOW-RULES.LOCK");
    let lock = fs::File::create(&lock_path).unwrap();
    // The two spellings name the same file only on a case-insensitive volume.
    if !h.file(WRITER_LOCK).is_file() {
        return;
    }
    fs2::FileExt::lock_exclusive(&lock).unwrap();

    let (status, log) = h.purge(None);
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(log.contains("agy ownership receipt lock is held"), "{log}");
    assert!(db.is_file(), "{log}");
    assert!(lock_path.is_file(), "{log}");
    assert!(!receipt.exists(), "{log}");
}

#[test]
fn purge_stops_when_csr_writer_holds_lock_before_companion_directory_exists() {
    let h = Home::new();
    let db = h.create_database();
    let receipt = h.file(RECEIPT);
    let companion = receipt.parent().unwrap();
    assert!(!companion.exists());
    let lock_path = h.file(WRITER_LOCK);
    let lock = fs::File::create(&lock_path).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();

    let (status, log) = h.purge(None);
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(log.contains("agy ownership receipt lock is held"), "{log}");
    assert!(db.is_file(), "{log}");
    assert!(lock_path.is_file(), "{log}");
    assert!(!companion.exists(), "{log}");
}

#[test]
fn purge_ignores_held_lock_in_companion_directory() {
    let h = Home::new();
    let db = h.create_database();
    let old_lock = h.file(RECEIPT).with_extension("lock");
    fs::create_dir_all(old_lock.parent().unwrap()).unwrap();
    let lock = fs::File::create(&old_lock).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();

    let (_, log) = h.purge(None);
    assert!(log.contains("data: deleted"), "{log}");
    assert!(!db.exists(), "{log}");
    assert!(!old_lock.exists(), "{log}");
}

#[test]
fn purge_deletes_the_database_despite_unrelated_malformed_agy_mcp() {
    let h = Home::new();
    let db = h.create_database();
    fs::write(h.file(MCP), b"{").unwrap();

    let (status, log) = h.purge(None);
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(
        log.contains("agy uninstall:") && log.contains("mcp_config.json is not valid JSON"),
        "{log}"
    );
    assert!(log.contains("data: deleted"), "{log}");
    assert!(!db.exists());
    assert!(!h.file(RECEIPT).exists());
    assert_eq!(fs::read(h.file(MCP)).unwrap(), b"{");
}

#[test]
fn setup_then_uninstall_preserves_a_grant_with_user_edited_json_spelling() {
    let h = Home::new();
    h.setup();
    let mut settings = h.read(SETTINGS);
    settings["permissions"]["allow"]
        .as_array_mut()
        .unwrap()
        .pop();
    let edited = settings
        .to_string()
        .replace("/csr_transcript", r"/\u0063sr_transcript");
    fs::write(h.file(SETTINGS), edited).unwrap();
    h.setup();
    let owned = h.read(RECEIPT)["owned"]["grants"]
        .as_array()
        .unwrap()
        .clone();
    assert!(!owned.contains(&json!(AGY_BRIDGE_ALLOW_RULES[5])));
    assert!(owned.contains(&json!(AGY_BRIDGE_ALLOW_RULES[18])));
    assert!(fs::read_to_string(h.file(SETTINGS))
        .unwrap()
        .contains(r"/\u0063sr_transcript"));
    h.uninstall();
    assert_eq!(
        h.read(SETTINGS)["permissions"]["allow"],
        json!([AGY_BRIDGE_ALLOW_RULES[5]])
    );
    assert!(fs::read_to_string(h.file(SETTINGS))
        .unwrap()
        .contains(r"/\u0063sr_transcript"));
}
