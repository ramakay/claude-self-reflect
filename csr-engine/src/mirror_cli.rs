//! The `csr-engine mirror` subcommands, as clap sees them. Lives here so `main.rs` stays small.

#[derive(clap::Subcommand, Debug)]
pub enum MirrorAction {
    /// Internal daemonless transcript copy; requires an inherited reservation.
    #[command(hide = true)]
    CopyWorker {
        #[arg(long)]
        source: Option<String>,
    },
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
}

pub async fn run(
    action: &MirrorAction,
    db_path: &std::path::Path,
    projects_dir: &std::path::Path,
) -> anyhow::Result<()> {
    if let MirrorAction::CopyWorker { source } = action {
        #[cfg(unix)]
        return crate::mirror::run_worker(db_path, projects_dir, source.as_deref());
        #[cfg(not(unix))]
        {
            let _ = source;
            return Ok(());
        }
    }
    let data_dir = db_path
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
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
        let status = match crate::storage::Storage::open_read_only(db_path) {
            Ok(storage) => crate::status::MirrorStatus::for_cli(&storage),
            Err(_) => crate::status::MirrorStatus::default(),
        };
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
        MirrorAction::Agents | MirrorAction::Status | MirrorAction::CopyWorker { .. } => {
            unreachable!("handled above")
        }
    }
    Ok(())
}
