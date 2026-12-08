use super::super::{BATCH_MAX_BYTES, WINDOW_LOG};
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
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

const MIN_BASE64_LEN: usize = 1024;

#[derive(Default)]
pub(super) struct Scan {
    pub(super) counts: Counts,
    pub(super) decoded: blake3::Hasher,
    pub(super) decoded_len: u64,
    pub(super) over_cap: bool,
    pub(super) decode_error: Option<io::Error>,
}

fn long_runs(line: &[u8]) -> u64 {
    let mut i = 0;
    let mut count = 0;
    while i < line.len() {
        if !base64(line[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < line.len() && base64(line[i]) {
            i += 1;
        }
        i += line[i..].iter().take(2).take_while(|&&b| b == b'=').count();
        count += u64::from(i - start >= MIN_BASE64_LEN);
    }
    count
}

/// Plan with the release writer's complete-line decision. Once a file is
/// ineligible, finish checking its zstd stream with a bounded buffer.
pub(super) fn scan(path: &Path) -> io::Result<Scan> {
    let mut reader = decoder(File::open(path)?)?;
    let mut scan = Scan::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader
            .by_ref()
            .take(BATCH_MAX_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) => break,
            Ok(n) if n > BATCH_MAX_BYTES => {
                scan.over_cap = true;
                scan.counts = Counts::default();
                scan.decode_error = io::copy(&mut reader, &mut io::sink()).err();
                break;
            }
            Err(error) => {
                scan.decode_error = Some(error);
                break;
            }
            Ok(_) => {}
        }
        scan.decoded.update(&line);
        scan.decoded_len += line.len() as u64;
        let mut counts = Counts::default();
        let result = crate::mirror_images::strip_line(&line);
        if let std::borrow::Cow::Owned(new) = result {
            verify_line(&line, &new, &mut counts).map_err(io::Error::other)?;
        }
        counts.long_base64 = long_runs(&line) - counts.images.iter().sum::<u64>();
        scan.counts.add(counts);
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
pub(super) fn verify_line(old: &[u8], new: &[u8], counts: &mut Counts) -> Result<()> {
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
                !base64(old[offset - 1]) && !matches!(old[offset - 1], b'\\' | b'='),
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
        ensure!(
            pad == 0
                || old
                    .get(offset + len)
                    .is_none_or(|&b| b != b'=' && !base64(b)),
            "marker replaces part of a mispadded run"
        );
        let bytes = STANDARD.decode(payload)?;
        let format = super::proof::verify_image(&bytes)?;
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
