//! A private single-account store with no elevated or hidden access. A clean
//! lsof no-match means no visible holder. Other engines must stay stopped
//! during maintenance and while PENDING stands.
use anyhow::Result;
use std::{io, path::Path};

const RETRY: &str =
    "restart those sessions, panes or the daemon, then run strip-images --apply again";

pub(super) fn assess(
    records: Result<Vec<(u32, &'static str)>>,
    holders: Result<Vec<u32>>,
) -> Result<()> {
    let mut blocked = Vec::new();
    for (pid, reason) in records? {
        blocked.push(format!("{pid} engine ({reason})"));
    }
    for pid in holders? {
        blocked.push(format!("{pid} (database or WAL open)"));
    }
    if !blocked.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("maintenance refused for {}; {RETRY}", blocked.join(", ")),
        )
        .into());
    }
    Ok(())
}

pub(super) fn check(db: &Path) -> Result<()> {
    let holders = crate::maintenance::other_holders(db)
        .map(|holders| holders.into_iter().map(|holder| holder.pid).collect());
    assess(Ok(Vec::new()), holders).map_err(|error| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("offline writer check: {error:#}; {RETRY}"),
        )
        .into()
    })
}
