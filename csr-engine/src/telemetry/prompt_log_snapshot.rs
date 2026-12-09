//! Pin the current log before opening its predecessor. Cap each read at
//! the writer's rotation threshold and never follow later appends.
use super::{report_span, DateTime, ObservedDelivery, Utc};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub(super) struct Snapshot {
    text: String,
    partial: bool,
    coverage_from: usize,
}

impl Snapshot {
    pub(super) fn report(
        self,
        now: DateTime<Utc>,
        installed: Option<DateTime<Utc>>,
    ) -> ObservedDelivery {
        let mut report = report_span(&self.text, now, installed, self.coverage_from);
        report.incomplete = self.partial;
        report
    }
}

fn tail(mut file: File, cap: u64) -> std::io::Result<(String, bool)> {
    let md = file.metadata()?;
    if !md.is_file() {
        return Err(std::io::Error::other("not a regular log"));
    }
    let start = md.len().saturating_sub(cap);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    let wanted = md.len() - start;
    file.take(wanted).read_to_end(&mut bytes)?;
    let partial = start > 0 || bytes.len() as u64 != wanted;
    let from = if start == 0 {
        0
    } else {
        bytes
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |i| i + 1)
    };
    Ok((
        String::from_utf8_lossy(&bytes[from..]).into_owned(),
        partial,
    ))
}

fn open(path: &Path) -> std::io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn snapshot(current: &Path, old: &Path, cap: u64, after_pin: impl FnOnce()) -> Snapshot {
    let live = open(current);
    after_pin();
    let previous = open(old);
    let mut partial = live.is_err();
    #[cfg(unix)]
    let rotated = {
        use std::os::unix::fs::MetadataExt;
        let identity = |m: std::fs::Metadata| (m.dev(), m.ino());
        let pinned = live
            .as_ref()
            .ok()
            .and_then(|f| f.metadata().ok())
            .map(identity);
        let old_id = previous
            .as_ref()
            .ok()
            .and_then(|f| f.metadata().ok())
            .map(identity);
        // With two rotations the predecessor can already be newer than our
        // pinned snapshot. This stat opens neither log a second time.
        let current_id = std::fs::symlink_metadata(current).ok().map(identity);
        pinned.is_some() && (old_id == pinned || current_id != pinned)
    };
    #[cfg(not(unix))]
    let rotated = false;
    let mut text = String::new();
    if rotated {
        partial = true;
    } else {
        match previous.and_then(|file| tail(file, cap)) {
            Ok((content, cut)) => {
                text = content;
                partial |= cut;
            }
            Err(e) => partial |= e.kind() != std::io::ErrorKind::NotFound,
        }
    }
    let mut coverage_from = usize::MAX;
    if let Ok(file) = live {
        match tail(file, cap) {
            Ok((content, cut)) => {
                // A missing middle separates the older log from this tail.
                // Report the contiguous retained span ending at the snapshot.
                coverage_from = if cut { text.len() + 1 } else { 0 };
                text.push('\n');
                text.push_str(&content);
                partial |= cut;
            }
            Err(_) => partial = true,
        }
    }
    Snapshot {
        text,
        partial,
        coverage_from,
    }
}

pub(super) fn read() -> Snapshot {
    if let Some(current) = crate::telemetry::default_log_path() {
        let old = current.with_extension("log.1");
        snapshot(
            &current,
            &old,
            crate::telemetry::MAX_TIMING_LOG_BYTES,
            || {},
        )
    } else {
        Snapshot {
            text: String::new(),
            partial: true,
            coverage_from: usize::MAX,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_rotation_never_repeats_a_generation() {
        let dir = tempfile::tempdir().unwrap();
        let (live, old) = (dir.path().join("live"), dir.path().join("old"));
        for rotations in [1, 2] {
            std::fs::write(&live, "pinned\n").unwrap();
            let snap = snapshot(&live, &old, 100, || {
                for _ in 0..rotations {
                    std::fs::rename(&live, &old).unwrap();
                    std::fs::write(&live, "later\n").unwrap();
                }
            });
            assert!(snap.text.trim() == "pinned", "prompt log snapshot");
            assert!(snap.partial);
        }
    }

    #[test]
    fn oversized_current_keeps_a_bounded_complete_tail() {
        let dir = tempfile::tempdir().unwrap();
        let (live, old) = (dir.path().join("live"), dir.path().join("old"));
        std::fs::write(&old, "before gap\n").unwrap();
        std::fs::write(&live, "oversized row\nkept\n").unwrap();
        let snap = snapshot(&live, &old, 8, || {});
        assert!(
            snap.text[snap.coverage_from..].trim() == "kept",
            "prompt log snapshot"
        );
        assert!(snap.partial);
    }
}
