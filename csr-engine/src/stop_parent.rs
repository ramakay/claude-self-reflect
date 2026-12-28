//! Stop's parent needs no async runtime unless it must finish the work itself.
use anyhow::Result;
use csr_engine::hooks::{self, stop_work::Handoff, HookInput};
use std::path::Path;
use std::time::{Duration, Instant};

pub enum StopContinuation {
    Drain(String),
    Inline(Box<HookInput>, Duration),
}

pub fn begin_stop(db_path: &Path, projects_dir: &Path) -> Result<Option<StopContinuation>> {
    if std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() == Ok("1") {
        return Ok(None);
    }
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let started = Instant::now();
    let input = hooks::read_stdin_json();
    let elapsed = started.elapsed();
    if hooks::store_open::is_late() {
        return Ok(Some(StopContinuation::Inline(Box::new(input), elapsed)));
    }
    Ok(
        match hooks::stop_work::detach_stop(db_path, projects_dir, &input, elapsed) {
            Handoff::Detached => None,
            Handoff::DrainHere(key) => Some(StopContinuation::Drain(key)),
            Handoff::Inline => Some(StopContinuation::Inline(Box::new(input), elapsed)),
        },
    )
}
