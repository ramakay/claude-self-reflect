//! One-time removal of prompt and session-start previews from timing logs.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Duration;

use crate::storage::Storage;

const META_KEY: &str = "timing_query_scrub_v3";

pub(crate) fn query_fields(salt: Option<&[u8]>, query: &str) -> String {
    let Some(salt) = salt else {
        return format!("q_len={}", query.chars().count());
    };
    let mut hasher = blake3::Hasher::new();
    hasher.update(salt);
    hasher.update(query.as_bytes());
    format!(
        "q_len={} q_hash={}",
        query.chars().count(),
        &hasher.finalize().to_hex()[..8]
    )
}

/// Fail closed: if the salt cannot be read or created, omit the detail line.
pub(crate) fn load_salt(log: &Path) -> io::Result<Vec<u8>> {
    let path = log.with_file_name("hook-timing.salt");
    if let Some(salt) = read_salt(&path)? {
        return Ok(salt);
    }
    let temp = path.with_extension(format!("salt-{}", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&temp)?;
        file.write_all(uuid::Uuid::new_v4().as_bytes())?;
        file.sync_all()?;
        match fs::hard_link(&temp, &path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                // Recheck after publication races; never replace a valid salt.
                if let Some(salt) = read_salt(&path)? {
                    return Ok(salt);
                }
                fs::rename(&temp, &path)?;
            }
            Err(e) => return Err(e),
        }
        read_salt(&path)?.ok_or_else(|| io::Error::other("invalid timing salt length"))
    })();
    let _ = fs::remove_file(&temp);
    result
}

fn read_salt(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        Ok(_) => return Err(io::Error::other("timing salt is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    let mut salt = Vec::new();
    options.open(path)?.take(17).read_to_end(&mut salt)?;
    if salt.len() != 16 {
        return Ok(None);
    }
    crate::private_files::set_mode(path, 0o600)?;
    Ok(Some(salt))
}

/// A scrub pass that loses a race with a hook appending to the log is retried
/// a few times in-process, then left for the next daemon start.
const SCRUB_ATTEMPTS: u32 = 3;
const SCRUB_RETRY_DELAY: Duration = Duration::from_millis(250);

/// Only mark completion after both files succeed; failures retry in-process,
/// then at next start. Every failed pass is logged as a warning.
pub(crate) fn scrub_once(storage: &Storage) {
    if let Some(log) = super::default_log_path() {
        let rotated = super::rotated_log_path();
        scrub_with_retry(SCRUB_ATTEMPTS, SCRUB_RETRY_DELAY, || {
            scrub_paths_once(storage, &log, rotated.as_deref())
        });
    }
}

/// Run `pass` up to `attempts` times, sleeping `delay * attempt` between tries.
/// Returns whether a pass succeeded. Errors name paths and OS causes only,
/// never log content.
fn scrub_with_retry(
    attempts: u32,
    delay: Duration,
    mut pass: impl FnMut() -> anyhow::Result<()>,
) -> bool {
    for attempt in 1..=attempts {
        match pass() {
            Ok(()) => return true,
            Err(error) if attempt < attempts => {
                tracing::warn!(attempt, attempts, %error, "timing log scrub failed, retrying");
                std::thread::sleep(delay * attempt);
            }
            Err(error) => {
                tracing::warn!(
                    attempt,
                    attempts,
                    %error,
                    "timing log scrub failed, prompt previews may remain until the next daemon start"
                );
            }
        }
    }
    false
}

fn scrub_paths_once(storage: &Storage, log: &Path, rotated: Option<&Path>) -> anyhow::Result<()> {
    if storage.get_meta(META_KEY)?.as_deref() == Some("1") {
        return Ok(());
    }
    let salt = load_salt(log).ok();
    let live_result = scrub_file(log, salt.as_deref());
    let rotated_result = rotated.map_or(Ok(()), |path| scrub_file(path, salt.as_deref()));
    // Evaluate both before propagating either error so rotation cannot retain prompts.
    live_result?;
    rotated_result?;
    storage.set_meta(META_KEY, "1")
}

fn scrub_bytes(input: &[u8], salt: Option<&[u8]>) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut record_start = 0;
    let mut line_start = 0;
    for line in input.split_inclusive(|b| *b == b'\n') {
        if line_start > record_start && starts_record(line) {
            scrub_record(&input[record_start..line_start], salt, &mut output);
            record_start = line_start;
        }
        line_start += line.len();
    }
    scrub_record(&input[record_start..], salt, &mut output);
    output
}

/// A record starts with the writer's exact `<timestamp>Z ` prefix followed by
/// `CSR `, which every producer of `append_timing_line` emits. A pasted
/// timestamp-shaped line inside a prompt preview is not a record start unless
/// it also reads `CSR `.
fn starts_record(line: &[u8]) -> bool {
    starts_timestamp(line) && line[21..].starts_with(b"CSR ")
}

fn starts_timestamp(line: &[u8]) -> bool {
    line.len() >= 21
        && line[4] == b'-'
        && line[7] == b'-'
        && line[10] == b'T'
        && line[13] == b':'
        && line[16] == b':'
        && line[19] == b'Z'
        && line[20] == b' '
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
            .iter()
            .all(|&i| line[i].is_ascii_digit())
}

fn scrub_record(record: &[u8], salt: Option<&[u8]>, output: &mut Vec<u8>) {
    const MARKER: &[u8] = b"inject: query=\"";
    const END: &[u8] = b"\" items=";
    const PREVIEW: &[u8] = b" preview=\"";
    let content_end = record.len() - usize::from(record.ends_with(b"\n"));
    let content = &record[..content_end];
    let inject = if starts_record(content) { 21 } else { 0 };
    if content[inject..].starts_with(b"CSR session-start inject [") {
        if let Some(preview) = content[inject..]
            .windows(PREVIEW.len())
            .position(|w| w == PREVIEW)
        {
            output.extend_from_slice(&content[..inject + preview]);
            output.extend_from_slice(&record[content_end..]);
            return;
        }
    }
    if let Some(marker) = content.windows(MARKER.len()).position(|w| w == MARKER) {
        let start = marker + MARKER.len();
        let end = content[start..]
            .windows(END.len())
            .rposition(|w| w == END)
            .map(|n| start + n);
        let query = String::from_utf8_lossy(&content[start..end.unwrap_or(content_end)]);
        output.extend_from_slice(&content[..start - b"query=\"".len()]);
        // Legacy logs hold only the preview: its full prompt length is unknown.
        output.extend_from_slice(query_fields(salt, &query).as_bytes());
        if let Some(end) = end {
            output.extend_from_slice(&content[end + 1..]);
        }
    } else {
        output.extend_from_slice(content);
    }
    output.extend_from_slice(&record[content_end..]);
}

/// How long to wait before the second look at the old file for lines a hook
/// appended through a descriptor it opened before the rename.
const TAIL_SETTLE: Duration = Duration::from_millis(20);

fn scrub_file(path: &Path, salt: Option<&[u8]>) -> io::Result<()> {
    scrub_file_with(path, salt, || {})
}

/// `before_rename` runs after the scrubbed copy is written and before the swap;
/// tests use it to play the part of a hook writing at that moment.
fn scrub_file_with(
    path: &Path,
    salt: Option<&[u8]>,
    before_rename: impl FnOnce(),
) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        // The writer follows a symlink, so the target would stay the live log.
        // Report it so the completion flag stays unset.
        Ok(_) => {
            return Err(io::Error::other(format!(
                "timing log is not a regular file: {}",
                path.display()
            )))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    let mut old = options.open(path)?;
    let mut input = Vec::new();
    old.read_to_end(&mut input)?;
    let output = scrub_bytes(&input, salt);
    if output == input {
        crate::private_files::set_mode(path, 0o600)?;
        return Ok(());
    }
    let temp = path.with_extension(format!("scrub-{}", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temp)?;
        file.write_all(&output)?;
        file.sync_all()?;
        before_rename();
        // A hook that rotated the log meanwhile owns a new file at this path;
        // renaming over it would drop its lines.
        let current = fs::symlink_metadata(path)?;
        if !current.file_type().is_file() || !same_file(&current, &old.metadata()?) {
            return Err(io::Error::other(format!(
                "timing log was replaced during scrub: {}",
                path.display()
            )));
        }
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        return result;
    }
    recover_tail(&mut old, input.len() as u64, path, salt)
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

/// Lines a hook appended to the old file after it was read, and before or just
/// after the swap, sit past `offset` in the replaced file. Copy them, scrubbed,
/// to the end of the new one. A writer that keeps an old descriptor open past
/// the second look is still lost, and recovered lines may land after newer ones.
fn recover_tail(
    old: &mut fs::File,
    mut offset: u64,
    path: &Path,
    salt: Option<&[u8]>,
) -> io::Result<()> {
    for pass in 0..2 {
        if pass > 0 {
            std::thread::sleep(TAIL_SETTLE);
        }
        old.seek(SeekFrom::Start(offset))?;
        let mut tail = Vec::new();
        old.read_to_end(&mut tail)?;
        if tail.is_empty() {
            continue;
        }
        offset += tail.len() as u64;
        let scrubbed = scrub_bytes(&tail, salt);
        crate::private_files::append_private(path)?.write_all(&scrubbed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_preserves_all_other_bytes_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("hook-timing.log");
        let salt = load_salt(&log).unwrap();
        assert_eq!(salt, load_salt(&log).unwrap());
        let before = b"2026-11-09T23:02:00Z CSR prompt-submit inject: query=\"secret\nsecond \"quote\"\" items=2 anti=0 ancestry=1 stdout=300B top=[0.5/chunk]\n2026-11-09T23:02:01Z CSR hook total=123ms\n";
        let expected = format!(
            "2026-11-09T23:02:00Z CSR prompt-submit inject: {} items=2 anti=0 ancestry=1 stdout=300B top=[0.5/chunk]\n2026-11-09T23:02:01Z CSR hook total=123ms\n",
            query_fields(Some(&salt), "secret\nsecond \"quote\"")
        );
        for path in [&log, &log.with_extension("log.1")] {
            fs::write(path, before).unwrap();
            scrub_file(path, Some(&salt)).unwrap();
            let after = fs::read(path).unwrap();
            assert_eq!(after, expected.as_bytes());
            assert!(!after.windows(6).any(|w| w == b"query="));
            let modified = fs::metadata(path).unwrap().modified().unwrap();
            scrub_file(path, Some(&salt)).unwrap();
            assert_eq!(fs::read(path).unwrap(), after);
            assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                assert_eq!(
                    fs::metadata(log.with_file_name("hook-timing.salt"))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_left_alone_and_malformed_queries_are_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let log = dir.path().join("hook-timing.log");
        let input = b"2026-11-09T23:02:00Z CSR prompt-submit inject: query=\"unfinished\n";
        fs::write(&target, input).unwrap();
        std::os::unix::fs::symlink(&target, &log).unwrap();
        // The writer follows the link, so the scrub reports it instead of
        // claiming success: the completion flag must stay unset.
        assert!(scrub_file(&log, Some(b"salt")).is_err());
        assert_eq!(fs::read(&target).unwrap(), input);
        let storage = Storage::open(&dir.path().join("test.db")).unwrap();
        assert!(scrub_paths_once(&storage, &log, None).is_err());
        assert_eq!(storage.get_meta(META_KEY).unwrap(), None);
        let rotated = log.with_extension("log.1");
        std::os::unix::fs::symlink(&target, &rotated).unwrap();
        fs::remove_file(&log).unwrap();
        assert!(scrub_paths_once(&storage, &log, Some(&rotated)).is_err());
        assert_eq!(storage.get_meta(META_KEY).unwrap(), None);
        assert_eq!(fs::read(&target).unwrap(), input);
        fs::remove_file(&rotated).unwrap();
        fs::remove_file(log.with_file_name("hook-timing.salt")).unwrap();
        scrub_file(&target, Some(b"salt")).unwrap();
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            format!(
                "2026-11-09T23:02:00Z CSR prompt-submit inject: {}\n",
                query_fields(Some(b"salt"), "unfinished")
            )
        );
        std::os::unix::fs::symlink(&target, log.with_file_name("hook-timing.salt")).unwrap();
        assert!(load_salt(&log).is_err());
    }
}
