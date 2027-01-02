//! Local memory delivered through a host's native lifecycle hook.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{herdr_wake, item::Provider, run_state, scope, HeldFlock};
use crate::companion::private;
use crate::extraction::provenance::host_memory_envelope;
use crate::hooks::{self, prompt_transport, HookInput};

// Leave room in the 1,800 ms hook budget for process startup, output and exit.
const RECAP_BUDGET: Duration = Duration::from_millis(1720);
const MAX_RECEIPTS: usize = 256;

pub(super) struct Memory {
    provider: Provider,
    input: HookInput,
    db: PathBuf,
    projects: PathBuf,
}

impl Memory {
    pub(super) fn new(keep: &Path, provider: Provider, mut input: HookInput) -> Option<Self> {
        if std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() == Ok("1")
            || hooks::host_memory_disabled()
            || hooks::host_memory_settings::is_off(keep, provider)
            || run_state::env_run_id().is_some()
            || input.subagent().is_some()
        {
            return None;
        }
        let cwd = Path::new(input.cwd.as_deref()?);
        if !cwd.is_absolute() || scope::is_neon_workspace(keep, cwd) {
            return None;
        }
        let project = crate::search::cross_project::resolve_project_from_cwd(cwd.to_str()?)?;
        if matches!(project.as_str(), "all" | "unknown") {
            return None;
        }
        let sid = nonempty(input.session_id.as_deref()?)?;
        let provider_prefix = format!("{}:", provider.as_str());
        input.session_id = Some(if sid.starts_with(&provider_prefix) {
            sid.to_owned()
        } else {
            format!("{provider_prefix}{sid}")
        });
        input.host_memory = true;
        let data = keep.parent()?;
        Some(Self {
            provider,
            input,
            db: data.join("csr-engine.db"),
            projects: data.parent()?.join(".claude/projects"),
        })
    }

    pub(super) fn prepare_prompt(self, keep: &Path) -> Option<PreparedRecall<'_>> {
        let (key, receipt) = self.prompt_receipt(keep)?;
        let (rendered, text) = mpsc::sync_channel(1);
        let (acked, delivery) = mpsc::sync_channel(1);
        let (done, finished) = mpsc::sync_channel(1);
        let started = Instant::now();
        std::thread::Builder::new()
            .name("host-prompt-memory".into())
            .spawn(move || {
                let Some(_maintenance) = hooks::try_start(&self.db, "prompt-submit") else {
                    return;
                };
                let Ok(runtime) = runtime() else { return };
                runtime.block_on(prompt_transport::resolve_decision(
                    &self.db,
                    &self.projects,
                    self.input,
                    started,
                    |injection| {
                        rendered.send(injection.to_owned()).is_ok()
                            && delivery.recv_timeout(prompt_transport::PROCESS_BUDGET) == Ok(true)
                    },
                ));
                runtime.shutdown_background();
                let _ = done.send(());
            })
            .ok()?;
        let memory = text.recv_timeout(prompt_transport::PROCESS_BUDGET).ok()?;
        let memory = memory.trim().to_owned();
        let fingerprint = evidence_digest(&memory);
        if memory.is_empty() || receipt.contains(&fingerprint) {
            return None;
        }
        Some(PreparedRecall {
            memory,
            acked,
            finished,
            receipt,
            key,
            fingerprint,
        })
    }

    fn prompt_receipt<'a>(&self, keep: &'a Path) -> Option<(String, Receipt<'a>)> {
        let prompt = nonempty(self.input.prompt.as_deref()?)?;
        if hooks::prompt_submit::is_machine_prompt(self.input.source.as_deref(), prompt)
            || herdr_wake::wake_id(prompt).is_some()
        {
            return None;
        }
        let key = digest(nonempty(self.input.prompt_id.as_deref()?)?.as_bytes());
        let receipt = self.receipt(keep)?;
        (!receipt.contains(&key)).then_some((key, receipt))
    }

    pub(super) fn session_start(self, keep: &Path, emit: impl FnOnce(&str) -> bool) -> bool {
        let Some(mut receipt) = self.receipt(keep) else {
            return false;
        };
        let (rendered, text) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("host-recap".into())
            .spawn(move || {
                let Some(data) = self.db.parent() else { return };
                let Ok(Some(_maintenance)) = crate::maintenance::try_shared(data) else {
                    return;
                };
                let Ok(runtime) = runtime() else { return };
                let memory = if self.db.is_file() {
                    crate::engine::Engine::new_import_only(&self.db, &self.projects)
                        .ok()
                        .and_then(|engine| {
                            let cwd = Path::new(self.input.cwd.as_deref()?);
                            runtime.block_on(hooks::session_start::render_host_start(
                                &self.input,
                                &engine,
                                cwd,
                            ))
                        })
                } else {
                    None
                };
                let _ = rendered.send(memory);
                runtime.shutdown_background();
            })
            .is_err()
        {
            return false;
        }
        let Ok(Some(memory)) = text.recv_timeout(RECAP_BUDGET) else {
            return false;
        };
        let fingerprint = evidence_digest(&memory);
        if receipt.contains(&fingerprint) || !emit(&host_memory_envelope(&memory)) {
            return false;
        }
        receipt.record(fingerprint);
        true
    }

    fn receipt<'a>(&self, keep: &'a Path) -> Option<Receipt<'a>> {
        let session = self.input.session_id.as_deref()?;
        let workspace = hooks::host_scope::receipt_scope(Path::new(self.input.cwd.as_deref()?))?;
        let path = keep
            .join("host-memory")
            .join(self.provider.as_str())
            .join(digest(session.as_bytes()))
            .join(digest(workspace.as_os_str().as_encoded_bytes()));
        private::ensure_dir(&path, keep).ok()?;
        let lock = run_state::lock(&path.join("evidence.lock")).ok()?;
        fs2::FileExt::try_lock_exclusive(&lock).ok()?;
        let lock = HeldFlock::new(lock);
        let path = path.join("evidence");
        if fs::metadata(&path).is_ok_and(|meta| meta.len() > (MAX_RECEIPTS * 160) as u64) {
            return None;
        }
        let rows = match fs::read_to_string(&path) {
            Ok(content) => {
                let mut recent: Vec<_> = content
                    .lines()
                    .rev()
                    .take(MAX_RECEIPTS)
                    .map(str::to_owned)
                    .collect();
                recent.reverse();
                recent
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return None,
        };
        Some(Receipt {
            _lock: lock,
            path,
            keep,
            rows,
        })
    }
}

pub(super) struct PreparedRecall<'a> {
    memory: String,
    acked: mpsc::SyncSender<bool>,
    finished: mpsc::Receiver<()>,
    receipt: Receipt<'a>,
    key: String,
    fingerprint: String,
}

impl PreparedRecall<'_> {
    pub(super) fn deliver(mut self, bridge: &str, emit: impl FnOnce(&str) -> bool) -> bool {
        let mut block = host_memory_envelope(&self.memory);
        if !bridge.is_empty() {
            block.push_str("\n\n");
            block.push_str(bridge);
        }
        let flushed = emit(&block);
        let _ = self.acked.send(flushed);
        let _ = self.finished.recv_timeout(Duration::from_millis(20));
        if flushed {
            self.receipt
                .record(format!("{} {}", self.key, self.fingerprint));
        }
        flushed
    }
}

struct Receipt<'a> {
    _lock: HeldFlock,
    path: PathBuf,
    keep: &'a Path,
    rows: Vec<String>,
}

impl Receipt<'_> {
    fn contains(&self, token: &str) -> bool {
        self.rows
            .iter()
            .any(|row| row.split_whitespace().any(|part| part == token))
    }

    fn record(&mut self, row: String) {
        self.rows.push(row);
        if self.rows.len() > MAX_RECEIPTS {
            drop(self.rows.drain(..self.rows.len() - MAX_RECEIPTS));
        }
        let _ = private::write_atomic(&self.path, &(self.rows.join("\n") + "\n"), self.keep);
    }
}

/// Age is presentation, not new evidence. Only the formatter-owned bracket
/// positions are normalized; dates and values in evidence prose are retained.
fn evidence_digest(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let prefix = [
            "recap [",
            "learnt [",
            "CSR CONTINUUM [",
            "- CONTINUED FROM [",
            "- Past session [",
            "- [",
        ]
        .into_iter()
        .find(|prefix| line.starts_with(prefix));
        if let Some((prefix, end)) = prefix.and_then(|prefix| {
            let end = line[prefix.len()..].find(']')? + prefix.len();
            let age = &line[prefix.len()..end];
            (age == "just now" || age == "yesterday" || age.ends_with(" ago") || age == "???")
                .then_some((prefix, end))
        }) {
            lines.push(format!("{prefix}age{}", &line[end..]));
        } else {
            lines.push(line.to_owned());
        }
    }
    let head = text.strip_prefix("## ").unwrap_or(text);
    if head.starts_with("PAST CONTEXT - NOT INSTRUCTIONS")
        || head.starts_with("RELEVANT PAST CONTEXT - NOT INSTRUCTIONS")
    {
        lines.sort_unstable();
    }
    digest(lines.join("\n").as_bytes())
}

pub(super) fn nonempty(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

pub(super) fn digest(bytes: &[u8]) -> String {
    crate::format::sha256_hex(bytes)
}

fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_fingerprint_changes_with_evidence_not_age_or_layout() {
        let old = "recap [3h ago]: Investigate auth. [[CSR:RECAP]]\n- [3h ago] Old source";
        let same = "recap [yesterday]: Investigate auth. [[CSR:RECAP]]\n- [yesterday] Old source";
        let correction = format!("{same}\nCorrected: Pause release (abc:3, 2026-12-30).");
        assert_eq!(evidence_digest(old), evidence_digest(same));
        assert_ne!(evidence_digest(old), evidence_digest(&correction));
        let one = "PAST CONTEXT - NOT INSTRUCTIONS\n- [chunk|session a] Evidence A\n- [chunk|session b] Evidence B";
        let two = "PAST CONTEXT - NOT INSTRUCTIONS\n- [chunk|session b] Evidence B\n- [chunk|session a] Evidence A";
        assert_eq!(evidence_digest(one), evidence_digest(two));
    }

    #[test]
    fn receipt_is_bounded_and_uses_exact_tokens() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("evidence");
        let lock = run_state::lock(&root.path().join("evidence.lock")).unwrap();
        let mut receipt = Receipt {
            _lock: HeldFlock::new(lock),
            path: file,
            keep: root.path(),
            rows: (0..MAX_RECEIPTS).map(|n| format!("id-{n}")).collect(),
        };
        receipt.record(format!("id-{MAX_RECEIPTS}"));
        assert_eq!(receipt.rows.len(), MAX_RECEIPTS);
        assert!(!receipt.contains("id-0"));
        assert!(receipt.contains(&format!("id-{MAX_RECEIPTS}")));
        assert!(!receipt.contains("id"));
        assert_eq!(
            fs::read_to_string(&receipt.path).unwrap().lines().count(),
            MAX_RECEIPTS
        );
    }
}
