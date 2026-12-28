use super::super::store::{propose, Proposal};
use crate::bridge::{item::room_id, store::BridgeStore};
use crate::companion::private;
use crate::extraction::repo_root::git_place;
use anyhow::{ensure, Context, Result};
use rusqlite::TransactionBehavior;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const RETRIEVAL_CHECK: &str =
    "Default paraphrase recall at five exceeds the 10.1.5 control on the same dev bank";
pub const SIZE_CHECK: &str = "Release arm64 binary is under 150000000 bytes";

fn selection(keep: &Path, room: &str) -> PathBuf {
    keep.join("goal-releases")
        .join(blake3::hash(room.as_bytes()).to_hex().as_str())
}

fn valid_release(version: &str) -> bool {
    version.len() <= 40
        && version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

pub fn selected_scope(keep: &Path, room: &str) -> String {
    fs::read_to_string(selection(keep, room))
        .ok()
        .filter(|v| valid_release(v))
        .map_or_else(|| "project".into(), |v| format!("release-{v}"))
}

/// Only the explicitly selected charter in this checkout or the verified main checkout.
fn read(keep_room: &str, root: &Path, relative: &Path) -> Result<Option<String>> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let Some(place) = git_place(root, deadline) else {
        return Ok(None);
    };
    ensure!(
        room_id(&place.common_dir) == keep_room,
        "checkout changed room"
    );
    let primary = Path::new(&place.common_dir)
        .parent()
        .context("missing primary checkout")?;
    for base in [&place.toplevel, &primary.to_path_buf()] {
        let path = base.join(relative);
        if !path.try_exists()? {
            continue;
        }
        let resolved = path.canonicalize()?;
        ensure!(
            resolved == path
                && git_place(base, deadline)
                    .is_some_and(|p| p.common_dir == place.common_dir && p.toplevel == *base),
            "charter is outside the selected checkout"
        );
        let file = fs::File::open(resolved)?;
        ensure!(file.metadata()?.is_file(), "charter must be a regular file");
        let mut buf = Vec::new();
        file.take(128 * 1024 + 1).read_to_end(&mut buf)?;
        ensure!(buf.len() <= 128 * 1024, "charter exceeds 128 KiB");
        return Ok(Some(String::from_utf8(buf)?));
    }
    Ok(None)
}

fn pillars(text: &str) -> Vec<(String, String, &'static str)> {
    let mut result = Vec::new();
    let mut heading = "";
    let mut retrieval = false;
    for line in text.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            heading = title;
            retrieval = false;
        }
        if !heading.to_ascii_lowercase().contains("pillar") {
            continue;
        }
        if let Some((n, bold)) = line.split_once(". **") {
            if let (Ok(n), Some(title)) = (n.parse::<u32>(), bold.strip_suffix("**")) {
                retrieval = title.to_ascii_lowercase().contains("retrieval");
                result.push((
                    format!("pillar:{n}"),
                    title.to_owned(),
                    if retrieval { RETRIEVAL_CHECK } else { "" },
                ));
            }
        } else if retrieval
            && line.trim_start().starts_with("- **Binary size cap:**")
            && line.contains("150 MB")
        {
            result.push((
                "binary-size".into(),
                "Release binary size cap".into(),
                SIZE_CHECK,
            ));
        }
    }
    result
}

pub fn select(
    store: &BridgeStore,
    keep: &Path,
    room: &str,
    root: &Path,
    version: &str,
) -> Result<()> {
    ensure!(
        valid_release(version),
        "select a release as major.minor.patch"
    );
    let scope = format!("release-{version}");
    let relative = PathBuf::from(".plans").join(&scope).join("CHARTER.md");
    if let Some(text) = read(room, root, &relative)? {
        let rows = pillars(&text);
        store.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (key, title, criterion) in &rows {
                let alias = format!("charter:{key}");
                let origin = format!("From the release charter · {} · {key}", relative.display());
                let proposal = Proposal {
                    scope: &scope,
                    title,
                    actor: "Charter",
                    origin: &origin,
                    alias: &alias,
                    shared: false,
                    candidate: true,
                    criterion,
                };
                propose(&tx, room, &proposal)?;
            }
            tx.commit()?;
            Ok(())
        })?;
    }
    private::write_atomic(&selection(keep, room), version, keep)?;
    Ok(())
}
