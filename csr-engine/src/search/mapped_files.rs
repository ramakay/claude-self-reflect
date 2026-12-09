use std::path::Path;

use crate::index_gen::keepwarm::{Activity, Source};

use super::SearchEngine;

impl SearchEngine {
    pub(crate) fn attach_keepwarm(&mut self, activity: Activity) {
        activity.activate(self.serving_sources());
        self.keepwarm = Some(activity);
    }

    pub(crate) fn serving_sources(&self) -> Vec<Source> {
        let mut files = self.mapped_sources.clone();
        if let Some(source) = self
            .chunk_gen
            .as_ref()
            .and_then(|serve| serve.gen.source.as_ref())
        {
            files.push(source.clone());
        }
        files
    }

    /// Called under the same write guard that makes the replacement visible.
    pub(crate) fn replace_serving(&mut self, mut fresh: Self) -> Self {
        if let Some(activity) = self.keepwarm.take() {
            fresh.attach_keepwarm(activity);
        }
        std::mem::replace(self, fresh)
    }
}

pub(super) fn mapped_source(dir: &Path, basename: &str, mapped: bool) -> Option<Source> {
    let (family, suffix) = basename.split_once('-')?;
    let (pid, generation) = suffix.split_once('-')?;
    if !mapped
        || !matches!(family, "chunks" | "reflections")
        || pid.parse::<u32>().is_err()
        || generation.parse::<u64>().is_err()
    {
        return None;
    }
    Source::loaded(dir.join(format!("{basename}.hnsw.data")))
}

/// Decide whether a HNSW generation is safe to mmap rather than heap-load.
///
/// Two conditions, both required:
///
/// 1. **Not the legacy canonical basename.** A dump from a pre-9.5.4 process
///    (before numbered generations) writes the canonical `chunks.hnsw.data` /
///    `reflections.hnsw.data` in place with `overwrite=true`, truncating it. If
///    this process had that file mapped, the truncation would SIGBUS it. Numbered
///    generations (`chunks-<pid>-<n>`) are written once to a unique name and never
///    overwritten or truncated, so only they are safe to map while other processes
///    (possibly older builds) share the directory. A canonical generation is loaded
///    heap-backed; the mmap win arrives once any dump migrates the index to a
///    numbered generation (every post-9.5.4 dump does).
///
/// 2. **The files are actually mappable.** `hnsw_rs`'s `from_hnswdump` calls
///    `std::process::exit(1)` — not a recoverable error — if the graph file cannot
///    be opened, the data file cannot be stat'd/opened, or the data file cannot be
///    mapped. Turning mmap on would therefore let a transient mapping failure kill
///    the MCP server or a hook instead of falling back to a heap rebuild. Probing
///    the exact operations here (open the graph, map the data, unmap) means a
///    failure returns `false` and the caller heap-loads, preserving the pre-mmap
///    fallback behaviour.
pub(super) fn should_mmap_generation(
    dir: &Path,
    basename: &str,
    default_basename: &str,
    lock_held: bool,
) -> bool {
    // Only map with the shared load lock held. Without it, a concurrent dump could
    // publish a new generation and unlink these files between hnsw_rs's `init()` and
    // `from_hnswdump` reopening them, reaching a `process::exit(1)` path. The lock is
    // present in normal operation (dump/startup create `index.lock`); a copied cache
    // that lacks it is loaded heap-backed, which is always safe.
    if !lock_held {
        return false;
    }
    // Only map a NUMBERED generation (`<prefix>-...`), never the legacy canonical
    // `<prefix>.hnsw.data`: a pre-9.5.4 process can truncate the canonical file in
    // place, which would SIGBUS a process mapping it. Engine-written manifests only
    // ever name `<prefix>` or `<prefix>-<pid>-<n>`, so this prefix check is exact for
    // real inputs; it is not a general alias validator (a hand-crafted `<prefix>-x`
    // pointing elsewhere would pass), which real manifests never produce.
    let numbered_prefix = format!("{default_basename}-");
    if !basename.starts_with(&numbered_prefix) {
        return false;
    }
    // The graph file must open (from_hnswdump exits if it cannot) and the data file
    // must be mappable (else from_hnswdump exits). Probing up front lets a failure
    // fall back to a heap rebuild instead of killing the process. This narrows but
    // cannot fully close the exit window: hnsw_rs reopens the files during the real
    // load, so a resource failure that appears only then (e.g. EMFILE) can still hit
    // its exit path — `raise_fd_limit` removes that specific trigger at startup.
    if std::fs::File::open(dir.join(format!("{basename}.hnsw.graph"))).is_err() {
        return false;
    }
    data_file_is_mmappable(&dir.join(format!("{basename}.hnsw.data")))
}

/// Probe that a file can be memory-mapped read-only, then unmap it. Returns false
/// on any failure (missing, empty, unmappable filesystem, resource limit) so the
/// caller can heap-load instead of handing an un-mappable file to `hnsw_rs`, which
/// would `process::exit(1)`.
#[cfg(unix)]
fn data_file_is_mmappable(path: &Path) -> bool {
    use std::os::unix::io::AsRawFd;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let len = meta.len();
    if len == 0 {
        return false;
    }
    let Ok(len) = usize::try_from(len) else {
        return false;
    };
    // SAFETY: a read-only probe map of an open regular file at offset 0. We never
    // dereference the returned pointer and unmap it immediately; on failure `mmap`
    // returns MAP_FAILED, which we check before calling `munmap`.
    unsafe {
        let addr = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        );
        if addr == libc::MAP_FAILED {
            return false;
        }
        libc::munmap(addr, len);
    }
    true
}

/// Non-unix has no reliable unlink-under-mmap guarantee (Windows can deny or defer
/// deletion of a mapped file), so never mmap there — heap-load is always correct.
#[cfg(not(unix))]
fn data_file_is_mmappable(_path: &Path) -> bool {
    false
}
