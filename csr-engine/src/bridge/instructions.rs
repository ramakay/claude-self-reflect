//! The managed bridge instruction block.
//!
//! One block of text, the same for Claude Code, Codex and agy, sits between two markers in each
//! consented provider's global instruction file, so a new agent knows what "the bridge" is and
//! what the Companion pane shows without searching the codebase:
//!
//! - Claude Code: `$CLAUDE_CONFIG_DIR/CLAUDE.md`, else `~/.claude/CLAUDE.md`
//! - Codex: `$CODEX_HOME/AGENTS.md`, else `~/.codex/AGENTS.md` (`AGENTS.override.md` instead, when
//!   it exists and is not empty: Codex reads that one first)
//! - agy reads four global rule files (`~/.gemini/GEMINI.md`, `~/.gemini/AGENTS.md` and their
//!   `~/.gemini/config/` twins; see the agy CHANGELOG). Loading the block twice wastes context, so
//!   it goes into one: the file that already holds a block, else the first that exists, else a new
//!   `~/.gemini/GEMINI.md`. Removal looks in all four.
//!
//! Rules this module keeps:
//! - Text outside the markers is never changed, byte for byte. A re-run replaces the block in place.
//! - A start marker with no end marker is a damaged block: the file is left alone and the caller
//!   gets an error.
//! - A symlinked instruction file is written through, not replaced by a regular file.
//! - Before a change to an existing file, a `<name>.csr-backup-<secs>` copy sits beside it, like
//!   the hook backups. An unchanged file gets no write and no backup.
//! - [`sync`] writes only for providers the person consented to in `bridge.json`, and removes the
//!   block for the rest (bridge off, never answered). With `CSR_NO_BRIDGE` set it writes nothing.
//!   Setup turns the bridge on by default (`setup_consent.rs`) and prints the [`write_files`] list.
//!
//! [`write_files`]: Targets::write_files
//! - The `*_in` functions take explicit paths. Only [`Targets::resolve`] reads `CLAUDE_CONFIG_DIR`
//!   and `CODEX_HOME`, so a test never has to touch a real directory.

use std::io;
use std::path::{Path, PathBuf};

use super::{item::Provider, scope};
use crate::hooks::install_codex;

pub const START: &str = "<!-- csr:bridge:start -->";
pub const END: &str = "<!-- csr:bridge:end -->";

const BODY: &str = "\
## CSR live bridge (managed by csr-engine; text between these markers is rewritten)
\"The bridge\" = live notes between the Claude Code, Codex and agy sessions in one git repo (or one named folder). Each repo or folder is one room.
- Start with `csr-engine companion bridge status`: it shows consent, the room, the active peers and the note counts.
- Post and read notes with the CSR MCP tools `csr_bridge_publish` and `csr_bridge_pull`.
- The Self-Reflect Companion pane shows the room: the lead at the top, \"you are here\" on the human's window, then the subagents and the background counts.
- Turn it off: csr-engine companion bridge off
Do not search the codebase, skills or history to learn what the bridge is; use these lines first.";

/// What a call did to the file(s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    Written,
    Removed,
    Unchanged,
}

/// The exact text written, markers included, with no trailing newline.
pub fn block() -> String {
    format!("{START}\n{BODY}\n{END}")
}

fn damaged(path: Option<&Path>) -> io::Error {
    let at = path
        .map(|p| format!(" in {}", p.display()))
        .unwrap_or_default();
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("a CSR bridge start marker has no end marker{at}; file left untouched"),
    )
}

/// The first block at or after `from`: byte range from the start marker to the end of the end marker.
fn find_block(text: &str, from: usize) -> io::Result<Option<(usize, usize)>> {
    let Some(rel) = text[from..].find(START) else {
        return Ok(None);
    };
    let start = from + rel;
    let after = start + START.len();
    match text[after..].find(END) {
        Some(rel_end) => Ok(Some((start, after + rel_end + END.len()))),
        None => Err(damaged(None)),
    }
}

/// Cut `start..end` out, with the one blank line and the newline that [`upsert`] added around it.
fn cut(text: &str, start: usize, end: usize) -> String {
    let mut head = &text[..start];
    if head.ends_with("\n\n") {
        head = &head[..head.len() - 1];
    }
    let tail = text[end..].strip_prefix('\n').unwrap_or(&text[end..]);
    format!("{head}{tail}")
}

/// Put the block into `text`: replace the first one in place, drop later copies, or append.
pub fn upsert(text: &str) -> io::Result<String> {
    let new = block();
    let Some((start, end)) = find_block(text, 0)? else {
        let sep = if text.is_empty() {
            ""
        } else if text.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        return Ok(format!("{text}{sep}{new}\n"));
    };
    let replaced = format!("{}{new}{}", &text[..start], &text[end..]);
    // A second copy would load the same lines twice.
    let after = start + new.len();
    match find_block(&replaced, after)? {
        Some((s, e)) => Ok(cut(&replaced, s, e)),
        None => Ok(replaced),
    }
}

/// Remove every block from `text`.
pub fn strip(text: &str) -> io::Result<String> {
    let mut out = text.to_owned();
    while let Some((start, end)) = find_block(&out, 0)? {
        out = cut(&out, start, end);
    }
    Ok(out)
}

/// Follow a symlinked instruction file, so the link survives and the real file is edited.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => std::fs::canonicalize(path),
        _ => Ok(path.to_path_buf()),
    }
}

fn backup(real: &Path) -> io::Result<()> {
    let name = real.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for n in 0..100u32 {
        let suffix = if n == 0 {
            format!("{name}.csr-backup-{secs}")
        } else {
            format!("{name}.csr-backup-{secs}-{n}")
        };
        let copy = real.with_file_name(suffix);
        if !copy.exists() {
            std::fs::copy(real, copy)?;
            return Ok(());
        }
    }
    Err(io::Error::other("no free backup name"))
}

/// Read `path`, apply `edit`, write the result atomically when it differs. Returns whether it wrote.
fn edit_file(
    path: &Path,
    create: bool,
    edit: impl FnOnce(&str) -> io::Result<String>,
) -> io::Result<bool> {
    let real = resolve(path)?;
    let old = match std::fs::read_to_string(&real) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if old.is_none() && !create {
        return Ok(false);
    }
    let new = edit(old.as_deref().unwrap_or("")).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            damaged(Some(&real))
        } else {
            error
        }
    })?;
    if old.as_deref() == Some(new.as_str()) || (old.is_none() && new.is_empty()) {
        return Ok(false);
    }
    if old.is_some() {
        backup(&real)?;
    }
    let parent = real.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = real.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = parent.join(format!(".{name}.csr-{}.tmp", std::process::id()));
    std::fs::write(&tmp, new)?;
    if let Ok(meta) = std::fs::metadata(&real) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    if let Err(error) = std::fs::rename(&tmp, &real) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(true)
}

fn holds_block(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| text.contains(START))
}

/// The file [`write_block_in`] writes: the one that holds a block, else the first that exists, else the first.
pub fn write_target(paths: &[PathBuf]) -> Option<&PathBuf> {
    paths
        .iter()
        .find(|p| holds_block(p))
        .or_else(|| paths.iter().find(|p| p.exists()))
        .or_else(|| paths.first())
}

/// Write the block into one of `paths` (see the module doc for which), creating the file if none exists.
pub fn write_block_in(paths: &[PathBuf]) -> io::Result<Changed> {
    let Some(target) = write_target(paths) else {
        return Ok(Changed::Unchanged);
    };
    Ok(if edit_file(target, true, upsert)? {
        Changed::Written
    } else {
        Changed::Unchanged
    })
}

/// Remove the block from every file in `paths` that has one. Every path is tried; the first error is returned.
pub fn remove_block_in(paths: &[PathBuf]) -> io::Result<Changed> {
    let mut changed = Changed::Unchanged;
    let mut first_error = None;
    for path in paths {
        match edit_file(path, false, strip) {
            Ok(true) => changed = Changed::Removed,
            Ok(false) => {}
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(changed),
    }
}

/// The instruction files of each provider.
#[derive(Debug, Clone)]
pub struct Targets {
    pub claude: Vec<PathBuf>,
    pub codex: Vec<PathBuf>,
    pub agy: Vec<PathBuf>,
}

/// Codex reads the first non-empty of `AGENTS.override.md` then `AGENTS.md` in its home (openai/codex
/// `codex-home/src/instructions/mod.rs`, via context7, 2026-11-30). A non-empty override file hides
/// `AGENTS.md`, so the block goes there; otherwise into `AGENTS.md`, which is created when missing.
pub fn codex_targets(codex_home: &Path) -> Vec<PathBuf> {
    let override_file = codex_home.join("AGENTS.override.md");
    let in_use = std::fs::read_to_string(&override_file).is_ok_and(|text| !text.trim().is_empty());
    let mut paths = Vec::new();
    if in_use {
        paths.push(override_file);
    }
    paths.push(codex_home.join("AGENTS.md"));
    paths
}

impl Targets {
    /// The real locations for `home`. The only place that reads `CLAUDE_CONFIG_DIR` and `CODEX_HOME`.
    pub fn resolve(home: &Path) -> Self {
        let claude_dir = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => home.join(".claude"),
        };
        let gemini = home.join(".gemini");
        Self {
            claude: vec![claude_dir.join("CLAUDE.md")],
            codex: codex_targets(&install_codex::codex_home(home)),
            agy: vec![
                gemini.join("GEMINI.md"),
                gemini.join("AGENTS.md"),
                gemini.join("config/GEMINI.md"),
                gemini.join("config/AGENTS.md"),
            ],
        }
    }

    pub fn of(&self, provider: Provider) -> &[PathBuf] {
        match provider {
            Provider::Claude => &self.claude,
            Provider::Codex => &self.codex,
            Provider::Pi => &[],
            Provider::Agy => &self.agy,
        }
    }

    /// The one file per provider that [`write_block_in`] writes, in provider order (the setup notice names them).
    pub fn write_files(&self, providers: &[Provider]) -> Vec<PathBuf> {
        [Provider::Claude, Provider::Codex, Provider::Agy]
            .into_iter()
            .filter(|p| providers.contains(p))
            .filter_map(|p| write_target(self.of(p)).cloned())
            .collect()
    }
}

/// Write `provider`'s block under `home`. The caller checks consent; see [`sync`].
pub fn write_block(provider: Provider, home: &Path) -> io::Result<Changed> {
    write_block_in(Targets::resolve(home).of(provider))
}

/// Remove `provider`'s block under `home`.
pub fn remove_block(provider: Provider, home: &Path) -> io::Result<Changed> {
    remove_block_in(Targets::resolve(home).of(provider))
}

/// Make each provider's file match `<keep>/bridge.json`: a block for the consented providers, none
/// for the rest. With `CSR_NO_BRIDGE` set nothing is written (a block already there stays, as
/// consent still says on), but a provider without consent still loses its block, so `bridge off`
/// works for a person who exports the kill switch. Reports each change or failure through
/// `notice`; a failure never stops the other providers.
pub fn sync_in(keep: &Path, targets: &Targets, mut notice: impl FnMut(&str)) {
    let killed = scope::kill_switched();
    let consented = scope::consented_vendors(keep);
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        let paths = targets.of(provider);
        let result = if consented.contains(&provider) {
            if killed {
                continue;
            }
            write_block_in(paths)
        } else {
            remove_block_in(paths)
        };
        let name = provider.as_str();
        match result {
            Ok(Changed::Written) => notice(&format!("Bridge instructions written for {name}.")),
            Ok(Changed::Removed) => notice(&format!("Bridge instructions removed for {name}.")),
            Ok(Changed::Unchanged) => {}
            Err(error) => notice(&format!(
                "Warning: bridge instructions for {name} not updated. {error}"
            )),
        }
    }
}

/// [`sync_in`] for the real locations under `home`.
pub fn sync(keep: &Path, home: &Path, notice: impl FnMut(&str)) {
    sync_in(keep, &Targets::resolve(home), notice);
}

#[cfg(test)]
#[path = "instructions_tests.rs"]
mod tests;
