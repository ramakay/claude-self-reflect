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

    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.file(name)).unwrap()).unwrap()
    }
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
