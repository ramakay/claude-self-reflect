//! The `csr-engine mirror` subcommands, as clap sees them. Lives here so `main.rs` stays small.

#[derive(clap::Subcommand, Debug)]
pub enum MirrorAction {
    /// One full pass: mirror new transcript bytes, seal quiet transcripts, flag
    /// mirrors whose source is gone. Prints files, bytes and errors.
    Sync,
    /// Mirror transcripts from the local Codex and agy session folders.
    Agents,
    /// Totals from the state table (no directory walk).
    Status,
    /// Delete the compressed transcripts and their state rows. Prints what it
    /// would delete unless --yes is given.
    Purge {
        /// Actually delete.
        #[arg(long)]
        yes: bool,
    },
    /// Scan old mirrors for removable images. The default is a read-only scan.
    ///
    /// Do not run uninstall or restore the data folder while strip-images --apply runs.
    /// Use one database per mirror root. Point all launchers at this build before applying
    /// or recovering. Keep other engine executables stopped throughout maintenance and while
    /// PENDING exists. Use a private single-account store without elevated or hidden access.
    /// Sessions, panes and the daemon of this build with matching run records may stay up.
    /// An engine with neither an open handle
    /// on this database or WAL nor a run record here is invisible to the check. If it changes
    /// a planned archive, recovery keeps ambiguous text for manual inspection.
    StripImages {
        /// Replace verified transcripts and keep hard-linked copies of the originals.
        #[arg(long, conflicts_with = "purge_old")]
        apply: bool,
        /// Report retained originals. Pass --yes to delete them.
        #[arg(long)]
        purge_old: bool,
        /// Delete the retained originals listed by --purge-old.
        #[arg(long, requires = "purge_old")]
        yes: bool,
    },
}

pub fn default_db_path() -> std::path::PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(".claude-self-reflect")
        .join("csr-engine.db")
}

pub fn report_strip_pause(db_path: &std::path::Path) -> Option<String> {
    let data = db_path.parent().unwrap_or(std::path::Path::new("."));
    let root = crate::mirror::mirror_root(data);
    let notice = crate::mirror::strip::status_notice(&root);
    if let Some(message) = &notice {
        eprintln!("{message}");
    }
    notice
}

pub async fn run(
    action: &MirrorAction,
    db_path: &std::path::Path,
    projects_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let data_dir = db_path
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    if let MirrorAction::StripImages {
        apply,
        purge_old,
        yes,
    } = *action
    {
        let exit = crate::mirror::strip::run(&data_dir, db_path, apply, purge_old, yes)?;
        if exit != 0 {
            std::process::exit(exit);
        }
        return Ok(());
    }
    if let MirrorAction::Agents = action {
        let (db, projects) = (db_path.to_path_buf(), projects_dir.to_path_buf());
        let count = tokio::task::spawn_blocking(move || {
            crate::import::agent_transcripts::backfill(&db, &projects)
        })
        .await??;
        println!("Captured {count} agent transcripts");
        return Ok(());
    }
    if let MirrorAction::Status = action {
        // Read-only: never create a database just to report on it.
        let mut status = match crate::storage::Storage::open_read_only(db_path) {
            Ok(storage) => crate::status::MirrorStatus::for_cli(&storage),
            Err(_) => crate::status::MirrorStatus::default(),
        };
        status.strip_pause = report_strip_pause(db_path);
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    std::fs::create_dir_all(&data_dir)?;
    let storage = crate::storage::Storage::open(db_path)?;
    let mirror = crate::mirror::Mirror::new(&storage, &data_dir, projects_dir);
    match action {
        MirrorAction::Sync => {
            if mirror.disabled {
                println!("transcript mirror is off (CSR_NO_MIRROR is set); nothing to do");
                return Ok(());
            }
            let stats = mirror.sync_pass(None);
            println!(
                "files {}  synced {}  source_bytes {}  sealed {}  sources_gone {}  errors {}",
                stats.files,
                stats.synced,
                stats.source_bytes,
                stats.sealed,
                stats.sources_gone,
                stats.errors
            );
            if stats.errors > 0 {
                std::process::exit(1);
            }
        }
        MirrorAction::Purge { yes } => {
            let report = mirror.purge(*yes)?;
            if report.deleted {
                println!(
                    "deleted {} mirrored transcripts ({} compressed bytes) and their state rows",
                    report.files, report.zst_bytes
                );
            } else {
                println!(
                        "dry run: would delete {} mirrored transcripts ({} compressed bytes) under {} and clear their state rows; pass --yes to do it",
                        report.files,
                        report.zst_bytes,
                        crate::mirror::transcripts_dir(&data_dir).display()
                    );
            }
        }
        MirrorAction::Agents | MirrorAction::Status | MirrorAction::StripImages { .. } => {
            unreachable!("handled above")
        }
    }
    Ok(())
}
