use super::*;

/// Run the full setup flow.
pub async fn handle(
    db_path: &Path,
    projects_dir: &Path,
    anthropic_key: Option<String>,
    companion: bool,
) -> Result<()> {
    eprintln!("\n=== Self-Reflect Setup ===\n");

    // Step 1: Open the engine and warm the chunk embedding model. A missing
    // model defers the embedding-dependent import steps until a later run.
    let csr_dir = db_path.parent().unwrap_or(Path::new("."));
    install::backup(&crate::companion::private::default_root())?;
    crate::private_files::create_data_dir(csr_dir)?;
    eprintln!("[1/8] Database directory ready: {}", csr_dir.display());
    crate::parts::notice::say_download(csr_dir);
    // Before the engine writes its first index or model file, so the skip is already in place.
    eprint!("{}", time_machine_step(csr_dir));
    let eng = Engine::new(db_path, projects_dir)?;
    let chunk_model_ready = match eng.embeddings().warm() {
        Ok(()) => {
            eprintln!("  Embedding model ready");
            true
        }
        Err(error) => {
            eprintln!("  MiniLM could not load: {error}");
            false
        }
    };

    // Step 2: Register as MCP server
    eprintln!("[2/8] Registering MCP server...");
    let mut hosts = hosts::SetupHosts::register();

    // Step 3: Install hooks
    eprintln!("[3/8] Installing hooks...");
    hosts.install_hooks();

    // Step 4: Import conversations
    eprintln!("[4/8] Importing conversations...");

    // A lock another process holds warns and continues; the daemon imports too.
    if chunk_model_ready {
        busy::import_conversations_step(&eng, projects_dir).await?;
    } else {
        eprintln!("  Conversation import deferred. Run csr-engine setup when online.");
    }

    let daemon_opted_out = daemon_opted_out();
    // The daemon starts in step 8, after the foreground imports finish.
    if !chunk_model_ready {
        eprintln!("  Codex import deferred until MiniLM is ready.");
    } else if crate::daemon::codex_import_disabled() {
        eprintln!("  Codex rollout import skipped (CSR_NO_CODEX_IMPORT is set)");
    } else if let Some(codex_root) =
        dirs::home_dir().map(|home| crate::hooks::install_codex::codex_home(&home).join("sessions"))
    {
        codex_import::run(
            &eng,
            &codex_root,
            cfg!(target_os = "macos") && !daemon_opted_out,
        )
        .await?;
    }

    // Memory registry spine: one initial scan so setup doesn't leave the table empty
    // until the daemon's first 30-min tick. Kill switch matches the daemon loop.
    if !crate::daemon::memory_registry_disabled() {
        let storage = eng.storage().clone();
        let projects_root = projects_dir.to_path_buf();
        match tokio::task::spawn_blocking(move || {
            crate::import::memory_registry::scan_memory_dirs(&storage, &projects_root)
        })
        .await
        {
            Ok(Ok(stats)) => {
                eprintln!(
                    "  Memory registry: {} files scanned, {} upserted, {} schema misses",
                    stats.files_seen, stats.upserted, stats.schema_misses
                );
            }
            Ok(Err(e)) => {
                eprintln!("  Warning: memory registry scan failed: {e}");
            }
            Err(e) => {
                eprintln!("  Warning: memory registry scan failed: {e}");
            }
        }
    }

    // File history for the files Bash calls wrote (`sed -i`, heredocs, short
    // scripts), replayed once from the transcripts just imported; the daemon
    // does the same for an install that never reruns setup. Meta-guarded, and
    // gated on the same hook check as the daemon: step 3 just installed the
    // hooks, but if that failed the replay waits rather than mark itself done
    // while the live hook still skips Bash.
    if hosts.has_claude() {
        use crate::import::coedit_backfill::BashReplay;
        let storage = eng.storage().clone();
        let projects_root = projects_dir.to_path_buf();
        let settings = crate::hooks::install::default_settings_path().unwrap_or_default();
        match tokio::task::spawn_blocking(move || {
            crate::import::coedit_backfill::backfill_coedit_once(
                &storage,
                &projects_root,
                &settings,
            )
        })
        .await
        {
            Ok(Ok(BashReplay::Ran(stats))) => {
                let (_, inserted, _) = stats.totals();
                eprintln!(
                    "  File history: {} edits recorded from {} transcripts ({} already live)",
                    inserted,
                    stats.files_scanned,
                    stats.already_live_total()
                );
                if !stats.complete() {
                    eprintln!(
                        "  File history: incomplete ({} unread, {} failed inserts); \
                         the daemon runs it again at its next start",
                        stats.read_errors, stats.insert_errors
                    );
                }
            }
            Ok(Ok(BashReplay::WaitingOnHook)) => eprintln!(
                "  File history: waiting for the Bash hook (run: csr-engine hook install --apply)"
            ),
            Ok(Ok(BashReplay::Done)) => {}
            Ok(Err(e)) => eprintln!("  Warning: file-history backfill failed: {e}"),
            Err(e) => eprintln!("  Warning: file-history backfill failed: {e}"),
        }
    }

    // Step 5: Run enrichment
    eprintln!("[5/8] Running heuristic enrichment...");
    if chunk_model_ready {
        busy::enrichment_step(&eng).await?;
    } else {
        eprintln!("  Enrichment deferred until MiniLM is ready.");
    }

    // Step 6: Save Anthropic API key if provided
    if let Some(key) = &anthropic_key {
        eprintln!("[6/8] Saving Anthropic API key...");
        save_anthropic_key(csr_dir, key)?;
        eprintln!("  Saved to {}", csr_dir.join(".env").display());
    } else {
        crate::companion::api_setup::no_key_note();
    }
    if hosts.has_claude() {
        eprintln!("{CLAUDE_P_NOTICE}");
    }

    // Step 7: Dreaming consent (Journal v4 P5, locked decision 15). Presented
    // ON by default, with a per-night token estimate computed from the corpus
    // that was just imported — i.e. from real numbers, shown BEFORE the
    // question is asked.
    busy::consent_step(&eng)?;

    // Fetch message search and any enabled additional embedding model before
    // the daemon starts building their indexes.
    if let Err(error) = crate::parts::offline::fetch(csr_dir).await {
        eprintln!("  Offline model download failed: {error:#}");
    }
    // Step 8: the background daemon. Last, so it never races the import above
    // for the database. Dreams are on by default and only the daemon runs them.
    eprintln!("[8/8] Starting the background daemon...");
    let (daemon_text, daemon_failed) = {
        let (db, projects) = (db_path.to_path_buf(), projects_dir.to_path_buf());
        tokio::task::spawn_blocking(move || daemon_step_live(&db, &projects, daemon_opted_out))
            .await
            .unwrap_or_else(|e| (format!("  The daemon step did not finish: {e}\n"), true))
    };
    eprint!("{daemon_text}");
    let daemon_up = dirs::home_dir().is_some_and(|home| daemon_lock_holder(&home).is_some());
    eprintln!(
        "Offline ready: {}",
        crate::parts::offline::status(csr_dir, daemon_up)
    );

    // Summary
    let conversations = eng.storage().count_conversations().unwrap_or(0);
    let reflections = eng.storage().count_reflection_embeddings().unwrap_or(0);
    let projects = eng.storage().count_projects().unwrap_or(0);

    if let Err(error) = hosts.complete() {
        eprintln!("\n=== Setup Incomplete ===\n");
        eprintln!("  Conversations: {}", conversations);
        eprintln!("  Reflections:   {}", reflections);
        eprintln!("  Projects:      {}", projects);
        eprintln!("  MCP hosts confirmed: {}", hosts.verified_count());
        eprintln!();
        eprint!("{}", hosts.incomplete_details());
        eprintln!();
        // Short on purpose: the detail above is the only copy the user reads.
        return Err(error);
    }

    // The engine steps all succeeded: now the companion. Not part of the numbered
    // steps above because it is the one that can fail without failing setup.
    let report = hosts.install_companion(companion).await;

    let done = hosts.completion_headline(daemon_failed);
    eprintln!("\n=== {done} ===\n");
    eprintln!("  Conversations: {}", conversations);
    eprintln!("  Reflections:   {}", reflections);
    eprintln!("  Projects:      {}", projects);
    eprintln!("  MCP hosts confirmed: {}", hosts.verified_count());
    eprint!("\n{}", crate::stale_report::section().trim_start());
    hosts.print_next_steps(report.as_ref());
    // The installers print "Done" on exit 0; a daemon that is not running is not done.
    anyhow::ensure!(
        !daemon_failed,
        "the daemon did not start; retry with: csr-engine setup"
    );
    Ok(())
}
