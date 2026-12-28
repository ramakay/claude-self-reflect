//! Where the engine's data and Claude Code's transcripts are when no flag says otherwise. Lives
//! here so `main.rs` stays small.
use std::path::PathBuf;

pub(crate) fn default_db_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude-self-reflect")
        .join("csr-engine.db")
}

pub(crate) fn default_projects_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude")
        .join("projects")
}
