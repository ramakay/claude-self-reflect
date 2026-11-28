//! A private, process-owned JSONL view for consumers that seek in a transcript.
//! The source stays in the vendor format or in the existing compressed mirror.
use super::{agy, codex_rows};
use crate::bridge::item::Provider;
use crate::companion::{
    gate::Stamp,
    paths::{vendor_session, Paths},
};
use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Default)]
pub(crate) struct View {
    vendor: Option<PathBuf>,
    last_search: Option<std::time::Instant>,
    watched: Vec<PathBuf>,
    stamps: Option<[Option<Stamp>; 3]>,
    file: Option<NamedTempFile>,
}

impl View {
    /// Keep only paths and identities over exec. The normalized transcript is
    /// process-private and must be unlinked before the process image changes.
    pub(crate) fn release(&mut self) -> Option<String> {
        let old = std::mem::take(self);
        if old.watched.is_empty() {
            return None;
        }
        let sources: Vec<_> = old
            .watched
            .iter()
            .zip(old.stamps.unwrap_or_default())
            .collect();
        serde_json::to_string(&sources).ok()
    }
    pub(crate) fn sources(&self) -> &[PathBuf] {
        &self.watched
    }

    pub(crate) fn refresh(&mut self, paths: &Paths, sid: &str) -> Option<&Path> {
        let (provider, id) = vendor_session(sid)?;
        let mirror = crate::mirror::transcripts_dir(paths.db.parent()?)
            .join(format!("agent-{}/{id}.jsonl.zst", provider.as_str()));
        if self.vendor.as_ref().is_none_or(|path| !path.is_file())
            && self
                .last_search
                .is_none_or(|at| at.elapsed().as_secs() >= 30)
        {
            self.last_search = Some(std::time::Instant::now());
            self.vendor = match provider {
                Provider::Codex => {
                    let dir =
                        if std::env::var_os("HOME").as_deref() == Some(paths.home.as_os_str()) {
                            crate::hooks::install_codex::codex_home(&paths.home)
                        } else {
                            paths.home.join(".codex")
                        }
                        .join("sessions");
                    let suffix = format!("-{id}.jsonl");
                    super::super::codex_rollout::discover_rollouts(&dir, |_| Ok(None))
                        .ok()
                        .into_iter()
                        .flatten()
                        .map(|r| r.path)
                        .find(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.ends_with(&suffix))
                        })
                }
                Provider::Agy => Some(
                    paths
                        .home
                        .join(".gemini/antigravity-cli/conversations")
                        .join(format!("{id}.db")),
                ),
                Provider::Claude => return None,
            };
        }
        let vendor = self.vendor.as_deref();
        let wal = vendor
            .filter(|_| provider == Provider::Agy)
            .map(|p| p.with_extension("db-wal"));
        let stamps = [
            Stamp::of(&mirror),
            vendor.and_then(Stamp::of),
            wal.as_deref().and_then(Stamp::of),
        ];
        self.watched = std::iter::once(mirror.clone())
            .chain(self.vendor.iter().cloned())
            .chain(wal.iter().cloned())
            .collect();
        if self.stamps.as_ref() != Some(&stamps) {
            let modified = |p: &Path| p.metadata().ok()?.modified().ok();
            let vendor_time = vendor
                .and_then(modified)
                .max(wal.as_deref().and_then(modified));
            let copy_mirror = || -> Result<NamedTempFile> {
                let mut file = NamedTempFile::new()?;
                zstd::stream::copy_decode(File::open(&mirror)?, file.as_file_mut())?;
                Ok(file)
            };
            let copy_vendor =
                || snapshot(paths, vendor.context("missing vendor file")?, provider, id);
            let file = if modified(&mirror) >= vendor_time && stamps[0].is_some() {
                copy_mirror().or_else(|_| copy_vendor())
            } else {
                copy_vendor().or_else(|_| copy_mirror())
            };
            if let Ok(file) = file {
                self.file = Some(file);
                self.stamps = Some(stamps);
            } else if stamps.iter().all(Option::is_none) {
                self.file = None;
                self.stamps = None;
            }
        }
        self.file.as_ref().map(|f| f.path())
    }
}

fn snapshot(paths: &Paths, source: &Path, provider: Provider, id: &str) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new()?;
    let mut write = |row: serde_json::Value| -> Result<()> {
        file.write_all(&crate::mirror::scrub_line(&serde_json::to_vec(&row)?))?;
        file.write_all(b"\n")?;
        Ok(())
    };
    match provider {
        Provider::Codex => ensure!(
            codex_rows(source, &mut write)?.as_deref() == Some(id),
            "wrong Codex session"
        ),
        Provider::Agy => {
            for row in agy::pane_rows(source, &paths.keep)? {
                write(row)?;
            }
        }
        Provider::Claude => anyhow::bail!("expected vendor transcript"),
    }
    Ok(file)
}
