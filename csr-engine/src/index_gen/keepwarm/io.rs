//! Query residency without ever dereferencing an index mapping.
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, Ordering};

const CHUNK: usize = 4 << 20;

pub(super) struct Mapping {
    addr: *mut libc::c_void,
    len: usize,
}

impl Mapping {
    pub(super) fn new(file: &File, len: usize) -> io::Result<Self> {
        // SAFETY: zero offset, valid fd, checked nonzero length. This private
        // address range is used only by mincore, even if the file is truncated.
        let addr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_NONE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if addr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { addr, len })
    }

    pub(super) fn resident(&self, offset: usize, len: usize, flags: &mut [u8]) -> io::Result<()> {
        if offset.checked_add(len).is_none_or(|end| end > self.len)
            || len > CHUNK
            || flags.len() < CHUNK / 4096
            || !offset.is_multiple_of(CHUNK)
        {
            return Err(io::Error::other("invalid residency window"));
        }
        // SAFETY: offset is page aligned and the window is in our mapping.
        // XNU rounds its end to a user page before reporting at kernel page
        // granularity. The full window's buffer covers that padding too.
        let rc = unsafe {
            libc::mincore(
                self.addr.wrapping_byte_add(offset).cast(),
                len,
                flags.as_mut_ptr().cast(),
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: this owner releases exactly the mapping created by new.
        unsafe { libc::munmap(self.addr, self.len) };
    }
}

fn buffer(size: usize) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(size).map_err(io::Error::other)?;
    buf.resize(size, 0);
    Ok(buf)
}

pub(super) fn warm(file: &File, stop: &AtomicBool) -> io::Result<u64> {
    scan(file, stop, true)
}

/// With reads disabled the benchmark records the cold bytes at its starting line.
pub(super) fn scan(file: &File, stop: &AtomicBool, read: bool) -> io::Result<u64> {
    let len = usize::try_from(file.metadata()?.len()).map_err(io::Error::other)?;
    if len == 0 {
        return Ok(0);
    }
    if len > isize::MAX as usize {
        return Err(io::Error::other("index exceeds addressable range"));
    }
    // SAFETY: sysconf takes no pointers and has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if !matches!(page, 4096 | 16384) {
        return Err(io::Error::other("unsupported page size"));
    }
    let map = Mapping::new(file, len)?;
    visit_ranges(
        len,
        page as usize,
        stop,
        read,
        |off, size, flags| map.resident(off, size, flags),
        |buf, offset| file.read_at(buf, offset),
    )
}

#[cfg(test)]
pub(super) fn ranges(
    file: &File,
    len: usize,
    page: usize,
    stop: &AtomicBool,
    query: impl FnMut(usize, usize, &mut [u8]) -> io::Result<()>,
) -> io::Result<u64> {
    visit_ranges(len, page, stop, true, query, |buf, offset| {
        file.read_at(buf, offset)
    })
}

fn visit_ranges(
    len: usize,
    page: usize,
    stop: &AtomicBool,
    read: bool,
    mut query: impl FnMut(usize, usize, &mut [u8]) -> io::Result<()>,
    mut read_at: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
) -> io::Result<u64> {
    let mut flags = buffer(CHUNK / 4096)?;
    let mut buf = Vec::new();
    let mut bytes = 0;
    for off in (0..len).step_by(CHUNK) {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let size = CHUNK.min(len - off);
        // Darwin may report at 4 KiB granularity for a larger VM page.
        // Sentinel 0x80 is never assumed to mean resident. Infer the stride
        // only when extra entries were written; a one-entry tail is identical.
        flags.fill(0x80);
        query(off, size, &mut flags)?;
        let native = size.div_ceil(page);
        let stride = if flags.get(native).is_some_and(|&v| v != 0x80) {
            4096
        } else {
            page
        };
        let flags = &flags[..size.div_ceil(stride)];
        let mut i = 0;
        while i < flags.len() {
            if flags[i] & 1 != 0 {
                i += 1;
                continue;
            }
            let start = i * stride;
            while i < flags.len() && flags[i] & 1 == 0 {
                i += 1;
            }
            let count = (i * stride).min(size) - start;
            if stop.load(Ordering::Acquire) {
                return Ok(bytes);
            }
            bytes += count as u64;
            if !read {
                continue;
            }
            if buf.len() < count {
                buf = buffer(count)?;
            }
            let mut remaining = &mut buf[..count];
            let mut offset = (off + start) as u64;
            while !remaining.is_empty() {
                match read_at(remaining, offset) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "short index read",
                        ));
                    }
                    Ok(n) => {
                        offset += n as u64;
                        remaining = &mut remaining[n..];
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
            std::thread::yield_now();
        }
        std::thread::yield_now();
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_range_retries_an_interrupted_read() {
        check_cold_range(Err(io::ErrorKind::Interrupted.into()));
    }

    #[test]
    fn cold_range_reads_the_rest_after_a_short_read() {
        check_cold_range(Ok(19));
    }

    fn check_cold_range(first_read: io::Result<usize>) {
        let contents: Vec<u8> = (0..4107).map(|i| (i % 251) as u8).collect();
        let mut first_read = Some(first_read);
        let mut loaded = Vec::new();
        let bytes = visit_ranges(
            contents.len(),
            4096,
            &AtomicBool::new(false),
            true,
            |_, _, flags| {
                flags.fill(0);
                Ok(())
            },
            |buf, offset| {
                assert_eq!(offset as usize, loaded.len());
                let count = first_read.take().unwrap_or(Ok(buf.len()))?;
                let start = offset as usize;
                buf[..count].copy_from_slice(&contents[start..start + count]);
                loaded.extend_from_slice(&buf[..count]);
                Ok(count)
            },
        )
        .unwrap();
        assert_eq!(bytes, contents.len() as u64);
        assert_eq!(loaded, contents);
    }
}
