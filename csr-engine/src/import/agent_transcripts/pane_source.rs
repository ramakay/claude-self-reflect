//! A private, process-owned JSONL view for consumers that seek in a transcript.
//! The source stays in the vendor format or in the existing compressed mirror.
use super::{agy, codex_rows, codex_tail::Anchors, emit_codex_row};
use crate::bridge::item::Provider;
use crate::companion::{
    gate::Stamp,
    paths::{vendor_session, Paths},
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

/// The plain Codex source prefix represented in the pane's own temporary file.
/// Like the daemon's cursor, keep the parser and duplicate key across appends.
struct CodexCursor {
    parser: super::super::codex_rollout::RolloutReader,
    previous: Value,
    identity: (u64, u64),
    seen_len: u64,
    offset: u64,
    anchors: Anchors,
    view_len: u64,
}

impl CodexCursor {
    fn intact(&self, file: &NamedTempFile) -> bool {
        intact_view(file, self.view_len)
    }
}

fn intact_view(file: &NamedTempFile, len: u64) -> bool {
    let Ok(open) = file.as_file().metadata() else {
        return false;
    };
    file.path().metadata().is_ok_and(|named| {
        named.dev() == open.dev()
            && named.ino() == open.ino()
            && named.len() == len
            && open.len() == len
    })
}

fn write_pane_row(file: &mut NamedTempFile, row: Value) -> Result<()> {
    file.write_all(&crate::mirror::scrub_line(&serde_json::to_vec(&row)?))?;
    file.write_all(b"\n")?;
    Ok(())
}

/// Consume whole source lines into a staged tail before exposing it to the
/// pane's own JSONL tailer. A reset gets a new file identity; a verified append
/// (including a token-only or incomplete-line update) keeps the existing one.
fn codex_refresh(
    source: &Path,
    expected_id: &str,
    prior: Option<CodexCursor>,
    file: &mut Option<NamedTempFile>,
) -> Result<CodexCursor> {
    let mut input = File::open(source)?;
    let meta = input.metadata()?;
    let identity = (meta.dev(), meta.ino());
    let seen_len = meta.len();
    let resume = prior.filter(|prior| {
        prior.identity == identity
            && seen_len > prior.seen_len
            && file.as_ref().is_some_and(|f| prior.intact(f))
            && Anchors::read(&input, prior.offset).is_ok_and(|a| a == prior.anchors)
    });
    let (mut parser, mut previous, offset, prior_anchors, old_view_len) = match resume {
        Some(prior) => (
            prior.parser,
            prior.previous,
            prior.offset,
            Some(prior.anchors),
            prior.view_len,
        ),
        None => (
            super::super::codex_rollout::RolloutReader::new(),
            Value::Null,
            0,
            None,
            0,
        ),
    };
    input.seek(SeekFrom::Start(offset))?;
    let mut staged = NamedTempFile::new()?;
    let (id, end) = parser.read_mirror_tail(
        source,
        &mut BufReader::new((&mut input).take(seen_len - offset)),
        offset,
        |row| {
            emit_codex_row(&mut previous, row, &mut |row| {
                write_pane_row(&mut staged, row)
            })
        },
    )?;
    ensure!(id == expected_id, "wrong Codex session");
    let named = source.metadata()?;
    ensure!(
        (named.dev(), named.ino()) == identity && named.len() >= seen_len,
        "Codex source changed while reading"
    );
    ensure!(
        named.len() > seen_len
            || (named.mtime(), named.mtime_nsec()) == (meta.mtime(), meta.mtime_nsec()),
        "Codex source rewritten while reading"
    );
    if let Some(prior_anchors) = &prior_anchors {
        ensure!(
            Anchors::read(&input, offset)? == *prior_anchors,
            "Codex source prefix changed while reading"
        );
    }
    let anchors = Anchors::read(&input, end)?;
    let delta_len = staged.as_file().metadata()?.len();
    let view_len = old_view_len + delta_len;
    if prior_anchors.is_some() {
        if !file
            .as_ref()
            .is_some_and(|current| intact_view(current, old_view_len))
        {
            *file = None;
            anyhow::bail!("Codex view changed while reading");
        }
        let current = file.as_mut().context("missing Codex view")?;
        let append = (|| -> Result<()> {
            staged.as_file_mut().seek(SeekFrom::Start(0))?;
            current.as_file_mut().seek(SeekFrom::End(0))?;
            ensure!(
                io::copy(staged.as_file_mut(), current.as_file_mut())? == delta_len,
                "short Codex view append"
            );
            Ok(())
        })();
        if let Err(error) = append {
            // Do not leave a half-written row visible on a short write, nor
            // keep using an output whose rollback could not be completed.
            if current.as_file_mut().set_len(old_view_len).is_err() {
                *file = None;
            }
            return Err(error);
        }
    } else {
        *file = Some(staged);
    }
    Ok(CodexCursor {
        parser,
        previous,
        identity,
        seen_len,
        offset: end,
        anchors,
        view_len,
    })
}

#[derive(Default)]
pub(crate) struct View {
    vendor: Option<PathBuf>,
    last_search: Option<std::time::Instant>,
    watched: Vec<PathBuf>,
    stamps: Option<[Option<Stamp>; 3]>,
    file: Option<NamedTempFile>,
    codex: Option<CodexCursor>,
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
                    let suffix = format!("-{id}");
                    super::super::codex_rollout::discover_rollouts(&dir, |_| Ok(None))
                        .ok()
                        .into_iter()
                        .flatten()
                        .map(|r| r.path)
                        .find(|p| {
                            super::super::codex_rollout::rollout_stem(p)
                                .is_some_and(|stem| stem.ends_with(&suffix))
                        })
                }
                Provider::Pi => None,
                Provider::Agy => Some(
                    paths
                        .home
                        .join(".gemini/antigravity-cli/conversations")
                        .join(format!("{id}.db")),
                ),
                Provider::Claude => return None,
            };
        }
        let vendor_path = self.vendor.clone();
        let vendor = vendor_path.as_deref();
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
        let plain_codex = provider == Provider::Codex
            && stamps[1].is_some()
            && vendor.is_some_and(|p| p.extension().is_some_and(|ext| ext == "jsonl"));
        let intact_codex = self
            .codex
            .as_ref()
            .zip(self.file.as_ref())
            .is_some_and(|(cursor, file)| cursor.intact(file));
        if self.stamps.as_ref() != Some(&stamps) || (self.codex.is_some() && !intact_codex) {
            if plain_codex {
                // A daemon mirror refresh alone does not change an already
                // consumed live source. Prefer the live plain rollout while
                // it can still be read; a mirror can be briefly newer while
                // carrying the same (or an older) complete source prefix.
                if intact_codex && self.stamps.as_ref().is_some_and(|old| old[1] == stamps[1]) {
                    self.stamps = Some(stamps);
                    return self.file.as_ref().map(|f| f.path());
                }
                if let Ok(cursor) =
                    codex_refresh(vendor.unwrap(), id, self.codex.take(), &mut self.file)
                {
                    self.codex = Some(cursor);
                    self.stamps = Some(stamps);
                    return self.file.as_ref().map(|f| f.path());
                }
            }
            self.codex = None;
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
            let file = if plain_codex {
                // If reading the live cursor failed, fall back to a valid
                // mirror rather than re-reading an unbounded raw tail on
                // this frame. A changed source stamp will retry the cursor.
                copy_mirror()
            } else if modified(&mirror) >= vendor_time && stamps[0].is_some() {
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
    let mut write = |row: Value| write_pane_row(&mut file, row);
    match provider {
        Provider::Codex => ensure!(
            codex_rows(source, &mut write)?.as_deref() == Some(id),
            "wrong Codex session"
        ),
        Provider::Pi => anyhow::bail!("Pi transcript import is unavailable"),
        Provider::Agy => {
            for row in agy::pane_rows(source, &paths.keep)? {
                write(row)?;
            }
        }
        Provider::Claude => anyhow::bail!("expected vendor transcript"),
    }
    Ok(file)
}
