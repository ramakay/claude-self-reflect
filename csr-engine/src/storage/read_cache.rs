// SQLite's small default cache throttles background prompt reads. Replaying
// 104 prompts on an 8.3 GB copy gave p50/p95 of 155/354 ms with defaults,
// 96/257 ms at 64 MiB and 92/236 ms with mmap. Mapped pages are shared
// file-backed RSS. SQLite caps the mapping at 0x7fff0000 bytes.
/// Page cache ceiling for processes that render prompts or serve search from
/// their own connections (hooks, a non-proxied server; the daemon sets less).
pub const DEFAULT_READ_CACHE_KIB: i64 = 65_536;
/// Page cache ceiling for a daemon-proxied MCP server. Its reads are a few FTS
/// and chunk lookups per tool call, and the 64 MiB ceiling fills on a 12 GB
/// database past the 2 GiB map: measured 2026-11-09 on the live database, 20
/// audit queries through the daemon, 2 runs each, footprint after the queries
/// 209/280 MB at 64 MiB, 147/187 at 16 MiB, 89/88 at 2 MiB; p50 735/717 vs
/// 765/784 ms, p95 1042/965 vs 930/1106 ms. With one server per session the
/// cache was the largest share of the fleet.
pub const MCP_READ_CACHE_KIB: i64 = 2_048;
static READ_CACHE_KIB: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(DEFAULT_READ_CACHE_KIB);

/// Set the page cache ceiling for connections this process opens from now on.
/// `CSR_SQLITE_CACHE_KIB` (a positive KiB count) still wins over it.
pub fn set_read_cache_kib(kib: i64) {
    READ_CACHE_KIB.store(kib.max(1), std::sync::atomic::Ordering::Relaxed);
}

pub(super) fn read_path_pragmas() -> String {
    let from_env = std::env::var("CSR_SQLITE_CACHE_KIB")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|kib| *kib > 0);
    read_path_pragmas_for(
        from_env.unwrap_or_else(|| READ_CACHE_KIB.load(std::sync::atomic::Ordering::Relaxed)),
    )
}

pub(super) fn read_path_pragmas_for(cache_kib: i64) -> String {
    format!("PRAGMA cache_size=-{cache_kib}; PRAGMA mmap_size=2147418112;")
}
