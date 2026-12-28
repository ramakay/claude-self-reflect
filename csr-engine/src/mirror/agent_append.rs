//! Append a staged, complete vendor frame without copying its installed prefix.
//! The rollback marker is durable before any bytes are appended and is removed
//! only after the new file is durable. Readers open a bounded snapshot under the
//! inode lock, so even a killed writer's partial frame is invisible.
use super::*;
use std::os::unix::fs::{FileExt as UnixFileExt, MetadataExt, OpenOptionsExt, PermissionsExt};

const TEMP_PREFIX: &str = ".agent-mirror-";

pub(crate) fn agent_temp(data: &Path) -> io::Result<tempfile::NamedTempFile> {
    // Unlike a generic .tmp file, these can be recognized and removed safely
    // after their process died without running the NamedTempFile destructor.
    for entry in fs::read_dir(data)?.flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(TEMP_PREFIX))
            .and_then(|n| n.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<i32>().ok());
        if let Some(pid) = pid.filter(|&pid| pid > 0) {
            if unsafe { libc::kill(pid, 0) } == -1
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    tempfile::Builder::new()
        .prefix(&format!("{TEMP_PREFIX}{}-", std::process::id()))
        .tempfile_in(data)
}

/// A prefix already checked against a mirror row and opened by the tail writer.
pub(crate) struct AgentPrefix<'a> {
    pub file: &'a File,
    pub compressed: u64,
    pub uncompressed: u64,
    pub hash: &'a str,
    pub append: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Pending {
    dev: u64,
    ino: u64,
    len: u64,
    anchor: [u8; 32],
}

impl Pending {
    fn new(file: &File, meta: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            anchor: Self::anchor(file, meta.len())?,
        })
    }

    fn anchor(file: &File, len: u64) -> io::Result<[u8; 32]> {
        let start = len.saturating_sub(4096);
        let mut tail = vec![0; (len - start) as usize];
        file.read_exact_at(&mut tail, start)?;
        Ok(*blake3::hash(&tail).as_bytes())
    }

    fn of(&self, file: &File, meta: &fs::Metadata) -> io::Result<bool> {
        if (self.dev, self.ino) == (meta.dev(), meta.ino()) {
            return Ok(true);
        }
        // A backup can restore the mirror and its marker under a new inode.
        // Recognize the committed frame boundary without reading its prefix.
        Ok(meta.len() >= self.len && Self::anchor(file, self.len)? == self.anchor)
    }
}

fn marker(path: &Path) -> PathBuf {
    append_name(path, ".pending")
}

fn pending(path: &Path) -> io::Result<Option<Pending>> {
    match fs::read(marker(path)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn clear(path: &Path) -> io::Result<()> {
    fs::remove_file(marker(path))?;
    File::open(path.parent().unwrap())?.sync_all()
}

fn mark(data: &Path, path: &Path, file: &File, meta: &fs::Metadata) -> Result<()> {
    let mut receipt = agent_temp(data)?;
    serde_json::to_writer(receipt.as_file_mut(), &Pending::new(file, meta)?)?;
    receipt.as_file().sync_all()?;
    receipt.persist(marker(path))?;
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

/// A real inode lock covers only opening the snapshot or committing a frame.
/// Once opened, its committed prefix cannot be changed by an append or by a
/// replacement (which renames a new inode). The mirror-wide lock also excludes
/// purge during the open. Read-only backup copies need no new lock files.
pub(super) fn open_snapshot(path: &Path) -> io::Result<(File, u64)> {
    let agent = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            AGENT_MIRROR_DIRS
                .iter()
                .any(|dir| dir.eq_ignore_ascii_case(n))
        });
    if !agent {
        return Ok((File::open(path)?, u64::MAX));
    }
    let root = path.ancestors().nth(3).unwrap_or_else(|| Path::new("."));
    let _mirror = read_lock(&root.join(MIRROR_LOCK_NAME))?;
    let _transcript = read_lock(&append_name(path, ".lock"))?;
    let file = File::open(path)?;
    FileExt::lock_shared(&file)?;
    let length = (|| {
        let meta = file.metadata()?;
        let mut end = meta.len();
        if let Some(p) = pending(path)? {
            if p.of(&file, &meta)? {
                end = p.len;
            }
        }
        if end > meta.len() {
            return Err(io::Error::other("agent mirror lost committed bytes"));
        }
        Ok(end)
    })();
    FileExt::unlock(&file)?;
    Ok((file, length?))
}

fn read_lock(path: &Path) -> io::Result<Option<FileLock>> {
    match File::open(path) {
        Ok(file) => {
            FileExt::lock_shared(&file)?;
            Ok(Some(FileLock(file)))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn open_write(path: &Path) -> io::Result<File> {
    private_file_options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Called with the transcript lock and, if present, the old inode locked.
/// Never trim below the previous committed boundary. Before replacing the
/// inode, finish rollback so a reader that already opened it stays safe.
fn recover(path: &Path, file: Option<&File>) -> Result<()> {
    if let Some(p) = pending(path)? {
        if let Some(file) = file {
            let meta = file.metadata()?;
            if p.of(file, &meta)? {
                anyhow::ensure!(meta.len() >= p.len, "agent mirror lost committed bytes");
                file.set_len(p.len)?;
                file.sync_all()?;
            }
        }
        clear(path)?;
    }
    Ok(())
}

#[cfg(test)]
fn crash(stage: &str) {
    if std::env::var("CSR_TEST_AGENT_APPEND_CRASH").as_deref() == Ok(stage) {
        unsafe { libc::raise(libc::SIGKILL) };
        unreachable!("test process survived SIGKILL");
    }
}

impl Mirror<'_> {
    pub(crate) fn install_agent_update(
        &self,
        rel: &str,
        mut frame: tempfile::NamedTempFile,
        bytes: u64,
        hash: String,
        prefix: Option<AgentPrefix<'_>>,
    ) -> Result<()> {
        let target = self.agent_target(rel)?;
        let dir = target.parent().unwrap();
        let _locks = self
            .lock_transcript(rel, LOCK_WAIT)?
            .ok_or_else(|| anyhow!("agent mirror busy"))?;
        let old = if prefix.is_some() || pending(&target)?.is_some() {
            match open_write(&target) {
                Ok(file) => {
                    FileExt::lock_exclusive(&file)?;
                    Some(FileLock(file))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            }
        } else {
            None
        };
        let mut row = empty_row(rel);
        row.frames = 1;
        row.sealed = true;
        row.source_bytes = bytes;
        row.tail_hash = hash;
        let tail_bytes = frame.as_file().metadata()?.len();
        if let Some(prefix) = &prefix {
            let old = &old.as_ref().context("agent mirror disappeared")?.0;
            let meta = old.metadata()?;
            let checked = prefix.file.metadata()?;
            anyhow::ensure!(
                meta.is_file() && (meta.dev(), meta.ino()) == (checked.dev(), checked.ino()),
                "agent mirror prefix was replaced"
            );
            recover(&target, Some(old))?;
            let meta = old.metadata()?;
            anyhow::ensure!(
                meta.len() == prefix.compressed
                    && self
                        .storage
                        .mirror_row(rel)?
                        .is_some_and(|r| r.zst_bytes == prefix.compressed
                            && r.source_bytes == prefix.uncompressed
                            && r.tail_hash == prefix.hash),
                "agent mirror prefix changed"
            );
            if prefix.append && meta.permissions().mode() & 0o777 != 0o600 {
                old.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            if prefix.append && tail_bytes > 0 {
                mark(&self.data_dir, &target, old, &meta)?;
                #[cfg(test)]
                crash("before-frame");
                let mut old = old;
                old.seek(SeekFrom::End(0))?;
                frame.as_file_mut().seek(SeekFrom::Start(0))?;
                #[cfg(test)]
                if std::env::var("CSR_TEST_AGENT_APPEND_CRASH").as_deref() == Ok("half-frame") {
                    io::copy(&mut frame.as_file_mut().take(tail_bytes / 2), &mut old)?;
                    old.sync_all()?;
                    crash("half-frame");
                }
                anyhow::ensure!(
                    io::copy(frame.as_file_mut(), &mut old)? == tail_bytes,
                    "short agent frame"
                );
                old.sync_all()?;
                #[cfg(test)]
                crash("frame-written");
                clear(&target)?;
                #[cfg(test)]
                crash("append-committed");
            }
            if prefix.append {
                row.zst_bytes = prefix.compressed + tail_bytes;
            }
        }
        if !prefix.is_some_and(|p| p.append) {
            recover(&target, old.as_ref().map(|lock| &lock.0))?;
            row.zst_bytes = tail_bytes;
            frame.as_file().sync_all()?;
            frame.persist(&target)?;
            sync_dir(dir);
            #[cfg(test)]
            crash("renamed");
        }
        drop(old);
        self.storage.mirror_upsert(&row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staged(data: &Path, text: &[u8]) -> tempfile::NamedTempFile {
        let mut frame = agent_temp(data).unwrap();
        frame.write_all(&compress_frame(text).unwrap()).unwrap();
        frame
    }

    #[test]
    fn reader_opened_during_a_partial_append_sees_the_previous_frame() {
        let data = tempfile::tempdir().unwrap();
        let path = transcripts_dir(data.path()).join("agent-codex/test.jsonl.zst");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let before = b"previous complete text\n";
        let packed = compress_frame(before).unwrap();
        fs::write(&path, &packed).unwrap();
        let mut file = open_write(&path).unwrap();
        FileExt::lock_exclusive(&file).unwrap();
        mark(data.path(), &path, &file, &file.metadata().unwrap()).unwrap();
        let next = compress_frame(b"a partial update\n").unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        file.write_all(&next[..next.len() / 2]).unwrap();
        let (started, start) = std::sync::mpsc::channel();
        let (finished, finish) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let path = &path;
            scope.spawn(move || {
                started.send(()).unwrap();
                let mut text = Vec::new();
                open_transcript(path)
                    .unwrap()
                    .read_to_end(&mut text)
                    .unwrap();
                finished.send(text).unwrap();
            });
            start.recv().unwrap();
            assert!(finish.recv_timeout(Duration::from_millis(50)).is_err());
            // As after a killed writer, its inode lock is gone but the marker
            // still hides the incomplete frame from the waiting reader.
            FileExt::unlock(&file).unwrap();
            assert_eq!(finish.recv().unwrap(), before);
        });
        // A Time Machine restore can give the file a new inode while keeping
        // both the interrupted transcript and its marker from the snapshot.
        let mut restored = tempfile::NamedTempFile::new_in(data.path()).unwrap();
        restored.write_all(&fs::read(&path).unwrap()).unwrap();
        restored.persist(&path).unwrap();
        let restored = open_write(&path).unwrap();
        assert_ne!(
            restored.metadata().unwrap().ino(),
            file.metadata().unwrap().ino()
        );
        let mut text = Vec::new();
        open_transcript(&path)
            .unwrap()
            .read_to_end(&mut text)
            .unwrap();
        assert_eq!(text, before);
        recover(&path, Some(&restored)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), packed);
    }

    #[test]
    fn an_open_prefix_cannot_append_to_a_replaced_inode() {
        let data = tempfile::tempdir().unwrap();
        let db = Storage::open(&data.path().join("test.db")).unwrap();
        let mirror = Mirror::new(&db, data.path(), &data.path().join("projects"));
        let rel = "agent-codex/test.jsonl";
        let before = b"before\n";
        let hash = blake3::hash(before).to_hex();
        mirror
            .install_agent(
                rel,
                staged(data.path(), before),
                before.len() as u64,
                hash.to_string(),
            )
            .unwrap();
        let path = mirror.zst_path(rel);
        let old = File::open(&path).unwrap();
        let length = old.metadata().unwrap().len();
        let replacement = b"replacement\n";
        mirror
            .install_agent(
                rel,
                staged(data.path(), replacement),
                replacement.len() as u64,
                blake3::hash(replacement).to_hex().to_string(),
            )
            .unwrap();
        let prefix = AgentPrefix {
            file: &old,
            compressed: length,
            uncompressed: before.len() as u64,
            hash: hash.as_str(),
            append: true,
        };
        assert!(mirror
            .install_agent_update(
                rel,
                staged(data.path(), b"tail\n"),
                0,
                String::new(),
                Some(prefix)
            )
            .is_err());
        let mut text = Vec::new();
        open_transcript(&path)
            .unwrap()
            .read_to_end(&mut text)
            .unwrap();
        assert_eq!(text, replacement);
    }
}
