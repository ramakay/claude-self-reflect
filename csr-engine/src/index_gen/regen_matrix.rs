//! Keep the same shuffled access to every float while making large matrices
//! reclaimable by the OS. The temporary file has no directory entry.
use super::DIMS;
use anyhow::{ensure, Context, Result};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::os::fd::AsRawFd;
use std::path::Path;

const ROW: usize = DIMS * size_of::<f32>();
const HEAP_LIMIT: usize = 64 << 20;

pub(super) enum Writer {
    Heap(Vec<f32>),
    Disk(BufWriter<File>),
}

impl Writer {
    pub(super) fn new(dir: &Path, rows: usize) -> Result<Self> {
        let bytes = rows.checked_mul(ROW).context("matrix length overflow")?;
        if bytes <= HEAP_LIMIT || cfg!(target_endian = "big") {
            return Ok(Self::Heap(Vec::with_capacity(bytes / 4)));
        }
        // Leave at least another matrix for publication. If there is not
        // room for scratch, use the original in-memory path.
        if fs2::available_space(dir)? < (bytes as u64).saturating_mul(2) {
            return Ok(Self::Heap(Vec::with_capacity(bytes / 4)));
        }
        Ok(Self::Disk(BufWriter::with_capacity(
            1 << 20,
            tempfile::tempfile_in(dir)?,
        )))
    }

    pub(super) fn push(&mut self, blob: &[u8]) -> Result<()> {
        ensure!(blob.len() == ROW, "wrong matrix row width");
        match self {
            Self::Heap(values) => values.extend(crate::index_gen::decode_f32(blob)),
            Self::Disk(file) => file.write_all(blob)?,
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<Matrix> {
        let mut file = match self {
            Self::Heap(values) => return Ok(Matrix::Heap(values)),
            Self::Disk(file) => file,
        };
        file.flush()?;
        let file = file.get_ref();
        let len = usize::try_from(file.metadata()?.len())?;
        ensure!(
            len > 0 && len <= isize::MAX as usize && len.is_multiple_of(ROW),
            "invalid matrix size"
        );
        // Surface delayed write errors before reading the mapping.
        file.sync_data()?;
        // SAFETY: A private, unlinked regular file holds exactly len initialized
        // bytes. This is the only descriptor. It closes on return and the
        // read-only mapping keeps the inode alive until Drop.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error().into());
        }
        let map = Mapping { ptr, len };
        ensure!(
            !ptr.is_null() && ptr.cast::<f32>().is_aligned(),
            "unaligned matrix"
        );
        Ok(Matrix::Disk(map))
    }
}

pub(super) enum Matrix {
    Heap(Vec<f32>),
    Disk(Mapping),
}

impl Matrix {
    pub(super) fn values(&self) -> &[f32] {
        match self {
            Self::Heap(values) => values,
            // SAFETY: Only little-endian builds use this path. All f32 bit
            // patterns are valid. Alignment, byte length and bounds were
            // checked before construction. The slice borrows its sole owner.
            Self::Disk(map) => unsafe { std::slice::from_raw_parts(map.ptr.cast(), map.len / 4) },
        }
    }
}

pub(super) struct Mapping {
    ptr: *mut libc::c_void,
    len: usize,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: One owner, exact address and length from mmap.
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

#[cfg(all(test, target_endian = "little"))]
mod tests {
    use super::*;

    #[test]
    fn scratch_is_anonymous_and_preserves_each_float_bit_in_shuffle_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut disk = Writer::Disk(BufWriter::new(tempfile::tempfile_in(dir.path()).unwrap()));
        let mut heap = Writer::new(dir.path(), 9).unwrap();
        assert!(disk.push(&[0; 13]).is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        for row in 0..9u32 {
            let blob: Vec<_> = (0..DIMS as u32)
                .flat_map(|i| i.wrapping_mul(0x9e3779b9).wrapping_add(row).to_le_bytes())
                .collect();
            heap.push(&blob).unwrap();
            disk.push(&blob).unwrap();
        }
        let (heap, disk) = (heap.finish().unwrap(), disk.finish().unwrap());
        for i in crate::index_gen::insertion_order(9) {
            let bits = |m: &Matrix| {
                m.values()[i * DIMS..(i + 1) * DIMS]
                    .iter()
                    .map(|x| x.to_bits())
                    .collect::<Vec<_>>()
            };
            assert_eq!(bits(&heap), bits(&disk));
        }
        drop(disk);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
}
