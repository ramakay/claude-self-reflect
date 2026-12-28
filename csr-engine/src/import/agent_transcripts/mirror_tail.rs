use super::write_mirror_row;
use crate::{engine::Engine, mirror, storage::Storage};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
use tempfile::NamedTempFile;

/// A complete zstd frame boundary. The hash covers the same normalized bytes
/// as a full mirror snapshot, including any frames before this boundary.
#[derive(Clone, Default)]
pub(super) struct Boundary {
    compressed: u64,
    uncompressed: u64,
    hash: blake3::Hasher,
}

impl Boundary {
    pub(super) fn same_text(&self, other: &Self) -> bool {
        self.uncompressed == other.uncompressed && self.hash.finalize() == other.hash.finalize()
    }
}

#[derive(Clone)]
pub(super) struct Saved {
    pub(super) end: Boundary,
    file_id: (u64, u64),
}

impl Saved {
    pub(super) fn open(&self, db: &Storage, data: &Path, rel: &str) -> Result<Option<File>> {
        let digest = self.end.hash.finalize().to_hex();
        if !db.mirror_row(rel)?.is_some_and(|row| {
            row.tail_hash == digest.as_str()
                && row.zst_bytes == self.end.compressed
                && row.source_bytes == self.end.uncompressed
        }) {
            return Ok(None);
        }
        let Ok(file) = File::open(mirror::transcripts_dir(data).join(format!("{rel}.zst"))) else {
            return Ok(None);
        };
        let meta = file.metadata()?;
        Ok(
            (meta.len() == self.end.compressed && (meta.dev(), meta.ino()) == self.file_id)
                .then_some(file),
        )
    }
}

pub(super) struct Writer {
    frame: NamedTempFile,
    end: Boundary,
    resume: Option<(File, Boundary, bool)>,
}

impl Writer {
    pub(super) fn new(data: &Path, prefix: Option<(File, &Boundary, &Boundary)>) -> Result<Self> {
        let mut frame = mirror::agent_temp(data)?;
        let mut end = Boundary::default();
        let mut resume = None;
        if let Some((old, boundary, installed)) = prefix {
            ensure!(
                old.metadata()?.len() == installed.compressed,
                "vendor mirror changed"
            );
            let append = boundary.compressed == installed.compressed;
            if !append {
                // Agy amended an already mirrored step. Keep the stable
                // prefix and replace the changed suffix atomically.
                let copied = io::copy(&mut (&old).take(boundary.compressed), frame.as_file_mut())?;
                ensure!(copied == boundary.compressed, "short vendor mirror prefix");
            }
            // Recheck this exact inode and row under the writer locks at commit.
            resume = Some((old, installed.clone(), append));
            end = boundary.clone();
        }
        Ok(Self { frame, end, resume })
    }

    pub(super) fn encode(
        &mut self,
        feed: impl FnOnce(&mut dyn FnMut(Value) -> Result<()>) -> Result<()>,
    ) -> Result<Boundary> {
        let mut encoder = zstd::stream::Encoder::new(self.frame.as_file_mut(), 3)?;
        encoder.include_checksum(true)?;
        let start = self.end.uncompressed;
        let base = self
            .resume
            .as_ref()
            .filter(|(_, _, append)| *append)
            .map_or(0, |(_, b, _)| b.compressed);
        feed(&mut |row| {
            write_mirror_row(row, |part| {
                encoder.write_all(part)?;
                self.end.hash.update(part);
                self.end.uncompressed += part.len() as u64;
                Ok(())
            })
        })?;
        if start == self.end.uncompressed && self.end.compressed > 0 {
            // An empty tail adds no data and does not need its own frame.
            drop(encoder);
            self.frame
                .as_file_mut()
                .set_len(self.end.compressed - base)?;
            self.frame
                .as_file_mut()
                .seek(SeekFrom::Start(self.end.compressed - base))?;
        } else {
            encoder.finish()?;
            self.end.compressed = base + self.frame.as_file().metadata()?.len();
        }
        Ok(self.end.clone())
    }

    pub(super) fn matches_installed(&self, engine: &Engine, rel: &str) -> Result<bool> {
        let Some(row) = engine.storage().mirror_row(rel)? else {
            return Ok(false);
        };
        let digest = self.end.hash.finalize();
        if row.source_bytes != self.end.uncompressed || row.tail_hash != digest.to_hex().as_str() {
            return Ok(false);
        }
        let path = mirror::transcripts_dir(engine.data_dir()).join(format!("{rel}.zst"));
        if !path
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() == row.zst_bytes)
        {
            return Ok(false);
        }
        // A restart can see the file from a rename that happened before the
        // matching database row was saved. Verify the file as well as the row.
        let Ok(reader) = mirror::open_transcript(&path) else {
            return Ok(false);
        };
        let mut installed = blake3::Hasher::new();
        Ok(installed
            .update_reader(reader.take(self.end.uncompressed.saturating_add(1)))
            .is_ok()
            && installed.finalize() == digest)
    }

    pub(super) fn install(self, engine: &Engine, rel: &str) -> Result<Saved> {
        let digest = self.end.hash.finalize().to_hex().to_string();
        let mirror =
            mirror::Mirror::new(engine.storage(), engine.data_dir(), engine.projects_dir());
        let meta = if let Some((file, boundary, append)) = &self.resume {
            let meta = if *append {
                file.metadata()?
            } else {
                self.frame.as_file().metadata()?
            };
            let prior_hash = boundary.hash.finalize().to_hex();
            mirror.install_agent_update(
                rel,
                self.frame,
                self.end.uncompressed,
                digest,
                Some(mirror::AgentPrefix {
                    file,
                    compressed: boundary.compressed,
                    uncompressed: boundary.uncompressed,
                    hash: prior_hash.as_str(),
                    append: *append,
                }),
            )?;
            meta
        } else {
            let meta = self.frame.as_file().metadata()?;
            mirror.install_agent(rel, self.frame, self.end.uncompressed, digest)?;
            meta
        };
        Ok(Saved {
            end: self.end,
            file_id: (meta.dev(), meta.ino()),
        })
    }
}
