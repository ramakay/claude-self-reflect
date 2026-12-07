use super::super::{BATCH_MAX_BYTES, WINDOW_LOG};
use crate::mirror_images::{detect_format, MIN_BASE64_LEN};
use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::Path,
};

const FORMATS: [&str; 4] = ["png", "jpeg", "gif", "webp"];
const MARKER: &[u8] = b"[image omitted by Self-Reflect: ";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Counts {
    pub(super) images: [u64; 4],
    pub(super) base64_bytes: u64,
    pub(super) long_base64: u64,
}

impl Counts {
    fn image(&mut self, format: &str, len: u64) {
        let index = FORMATS.iter().position(|item| *item == format).unwrap();
        self.images[index] += 1;
        self.base64_bytes += len;
    }

    pub(super) fn add(&mut self, other: Self) {
        for (count, increment) in self.images.iter_mut().zip(other.images) {
            *count += increment;
        }
        self.base64_bytes += other.base64_bytes;
        self.long_base64 += other.long_base64;
    }

    pub(super) fn by_format(self) -> impl Iterator<Item = (&'static str, u64)> {
        FORMATS.into_iter().zip(self.images)
    }
}

fn base64(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')
}

#[derive(Default)]
struct Run {
    header: [u8; 32],
    len: u64,
    padding: u8,
    escaped: bool,
}

impl Run {
    fn flush(&mut self, counts: &mut Counts) {
        if self.len >= MIN_BASE64_LEN as u64 {
            match (!self.escaped)
                .then(|| detect_format(&self.header))
                .flatten()
            {
                Some(format) => counts.image(format, self.len),
                None => counts.long_base64 += 1,
            }
        }
        self.len = 0;
        self.padding = 0;
    }
}

#[derive(Default)]
pub(super) struct Scan {
    pub(super) counts: Counts,
    pub(super) over_cap: bool,
    pub(super) decode_error: Option<io::Error>,
}

/// Read through EOF without allocating for a long base64 run or a long line.
/// Retain the completed-run counts when a decoder stops before EOF.
pub(super) fn scan(path: &Path) -> io::Result<Scan> {
    let mut reader = decoder(File::open(path)?)?;
    let mut scan = Scan::default();
    let mut bytes = [0; 64 * 1024];
    let mut run = Run::default();
    let mut prev = 0;
    let mut line_len = 0;
    loop {
        let count = match reader.read(&mut bytes) {
            Ok(0) => {
                run.flush(&mut scan.counts);
                break;
            }
            Ok(count) => count,
            Err(error) => {
                scan.decode_error = Some(error);
                break;
            }
        };
        for &byte in &bytes[..count] {
            line_len += 1;
            scan.over_cap |= line_len > BATCH_MAX_BYTES;
            if byte == b'\n' {
                line_len = 0;
            }
            if base64(byte) {
                if run.padding != 0 {
                    run.flush(&mut scan.counts);
                }
                if run.len == 0 {
                    run.escaped = prev == b'\\';
                }
                if run.len < run.header.len() as u64 {
                    run.header[run.len as usize] = byte;
                }
                run.len += 1;
            } else if byte == b'=' && run.len > 0 && run.padding < 2 {
                run.len += 1;
                run.padding += 1;
            } else {
                run.flush(&mut scan.counts);
            }
            prev = byte;
        }
    }
    Ok(scan)
}

pub(super) fn decoder(file: File) -> io::Result<impl BufRead> {
    let mut reader = zstd::stream::read::Decoder::new(file)?;
    reader.window_log_max(WINDOW_LOG)?;
    Ok(BufReader::new(reader))
}

pub(super) fn read_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Result<usize> {
    buf.clear();
    let len = reader
        .take(BATCH_MAX_BYTES as u64 + 1)
        .read_until(b'\n', buf)?;
    ensure!(len <= BATCH_MAX_BYTES, "line exceeds the mirror line cap");
    Ok(len)
}

fn line_ending(bytes: &[u8]) -> (&[u8], &[u8]) {
    let end = if bytes.ends_with(b"\r\n") {
        2
    } else {
        usize::from(bytes.ends_with(b"\n"))
    };
    bytes.split_at(bytes.len() - end)
}

/// Check the edit at its first differing byte. Unchanged marker-looking text
/// is ordinary text. A new marker must replace one entire eligible run.
fn verify_line(old: &[u8], new: &[u8], counts: &mut Counts) -> Result<()> {
    let (old, old_ending) = line_ending(old);
    let (mut new, new_ending) = line_ending(new);
    ensure!(old_ending == new_ending, "line ending changed");
    let mut offset = 0;
    while offset < old.len() || !new.is_empty() {
        let same = old[offset..]
            .iter()
            .zip(new)
            .take_while(|(a, b)| a == b)
            .count();
        offset += same;
        new = &new[same..];
        if offset == old.len() && new.is_empty() {
            break;
        }
        if offset > 0 {
            ensure!(
                !base64(old[offset - 1]) && old[offset - 1] != b'\\',
                "marker is inside an escaped or larger run"
            );
        }
        let body = old[offset..].iter().take_while(|&&b| base64(b)).count();
        let pad = old[offset + body..]
            .iter()
            .take(2)
            .take_while(|&&b| b == b'=')
            .count();
        let len = body + pad;
        ensure!(
            body > 0 && len >= MIN_BASE64_LEN,
            "text changed outside an image"
        );
        let payload = &old[offset..offset + len];
        let format =
            detect_format(payload).ok_or_else(|| anyhow::anyhow!("unrecognized image header"))?;
        let body = new
            .strip_prefix(MARKER)
            .ok_or_else(|| anyhow::anyhow!("missing image marker"))?;
        let end = body
            .iter()
            .position(|&b| b == b']')
            .ok_or_else(|| anyhow::anyhow!("unterminated image marker"))?;
        let digest = Sha256::digest(payload);
        let short_digest: String = digest[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let expected = format!("{format} {len} base64 chars sha256 {short_digest}");
        ensure!(
            &body[..end] == expected.as_bytes(),
            "image marker metadata differs"
        );
        counts.image(format, len as u64);
        offset += len;
        new = &body[end + 1..];
    }
    Ok(())
}

pub(super) struct Verified {
    pub(super) counts: Counts,
    pub(super) decoded_len: u64,
    pub(super) decoded_hash: blake3::Hash,
}

/// Independently decode the original and the staged file from disk. Neither
/// the output of the transform nor a checksum supplied by it is trusted.
pub(super) fn verify(old: &Path, new: &Path) -> Result<Verified> {
    let mut old = decoder(File::open(old)?)?;
    let mut new = decoder(File::open(new)?)?;
    let mut old_line = Vec::new();
    let mut new_line = Vec::new();
    let mut counts = Counts::default();
    let mut decoded_len = 0;
    let mut hash = blake3::Hasher::new();
    let mut line = 0;
    loop {
        let old_len = read_line(&mut old, &mut old_line)?;
        let new_len = read_line(&mut new, &mut new_line)?;
        ensure!((old_len == 0) == (new_len == 0), "line count changed");
        if old_len == 0 {
            break;
        }
        line += 1;
        verify_line(&old_line, &new_line, &mut counts)
            .map_err(|error| anyhow::anyhow!("line {line}: {error:#}"))?;
        hash.update(&new_line);
        decoded_len += new_len as u64;
    }
    Ok(Verified {
        counts,
        decoded_len,
        decoded_hash: hash.finalize(),
    })
}
