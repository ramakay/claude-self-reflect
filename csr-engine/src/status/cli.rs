use super::*;

/// Run status check with cached integrity and provenance counts unless deeply requested.
pub fn handle(
    db_path: &Path,
    projects_dir: &Path,
    compact: bool,
    swiftbar: bool,
    deep: bool,
) -> Result<()> {
    let report = gather_status_with(
        db_path,
        projects_dir,
        deep,
        scope_for(compact, swiftbar),
        crate::binary_identity::default_run_dir().as_deref(),
        crate::hooks::install::default_settings_path().as_deref(),
        dirs::home_dir().as_deref(),
    )?;

    if swiftbar {
        print_swiftbar(&report);
    } else if compact {
        print_compact(&report);
    } else {
        let note = report.provenance_coverage.basis.note();
        crate::companion::ysk::eprint_status(db_path, projects_dir, note);
        let (json, line) = crate::telemetry::prompt_delivery::status_with_line(&report)?;
        message_parts::eprint_lines(
            &line,
            report.message_parts.as_ref(),
            report.offline_ready.as_deref(),
        );
        crate::tail_heal::eprint_status(db_path);
        println!("{json}");
    }
    Ok(())
}

/// Only the plain compact statusline can omit the full gather's blocks.
pub(super) fn scope_for(compact: bool, swiftbar: bool) -> Scope {
    if compact && !swiftbar {
        Scope::Compact
    } else {
        Scope::Full
    }
}

#[cfg(test)]
#[test]
fn plain_compact_status_omits_offline_readiness() {
    let _guard = crate::daemon::dream_cadence::env_test_guard();
    let (_dir, db_path, projects_dir) = super::compact_tests::seeded_db();
    let report = super::compact_tests::gather(&db_path, &projects_dir, false, Scope::Compact);
    assert!(report.offline_ready.is_none());
}
