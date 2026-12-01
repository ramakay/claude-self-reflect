//! Every file here lives under a throwaway directory; nothing reads the real HOME or env.
use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::bridge::scope::{self, KillSwitchForTest};

struct Rig {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    targets: Targets,
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let keep = base.join("keep");
    fs::create_dir_all(&keep).unwrap();
    let gemini = base.join("home/.gemini");
    let targets = Targets {
        claude: vec![base.join("home/.claude/CLAUDE.md")],
        codex: vec![base.join("home/.codex/AGENTS.md")],
        agy: vec![
            gemini.join("GEMINI.md"),
            gemini.join("AGENTS.md"),
            gemini.join("config/GEMINI.md"),
            gemini.join("config/AGENTS.md"),
        ],
    };
    Rig {
        _tmp: tmp,
        keep,
        targets,
    }
}

fn consent(rig: &Rig, on: bool, vendors: &[Provider]) {
    scope::set_enabled(&rig.keep, on, "test", vendors).unwrap();
}

fn sync_notices(rig: &Rig) -> Vec<String> {
    let mut notices = Vec::new();
    sync_in(&rig.keep, &rig.targets, |n| notices.push(n.to_owned()));
    notices
}

fn backups(path: &Path) -> usize {
    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
    fs::read_dir(path.parent().unwrap())
        .map(|dir| {
            dir.flatten()
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|n| n.starts_with(&format!("{name}.csr-backup-")))
                })
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn block_text_names_the_status_command_the_pane_and_the_off_switch() {
    let text = block();
    assert!(text.starts_with(START) && text.ends_with(END));
    for needle in [
        "csr-engine companion bridge status",
        "Companion pane",
        "you are here",
        "Do not search the codebase, skills or history",
        "Turn it off: csr-engine companion bridge off",
    ] {
        assert!(text.contains(needle), "missing: {needle}");
    }
    assert!(text.len() < 1500, "the block must stay small");
}

#[test]
fn upsert_appends_once_then_replaces_in_place_keeping_outside_text() {
    let original = "# Mine\nkeep this\n";
    let once = upsert(original).unwrap();
    assert!(once.starts_with(original));
    assert_eq!(once.matches(START).count(), 1);
    assert_eq!(upsert(&once).unwrap(), once, "a re-run is a no-op");

    let edited = once.replace("Do not search", "SOMEONE EDITED THIS\nDo not search");
    let after = format!("{edited}\n## Footer\nbelow the block\n");
    let fixed = upsert(&after).unwrap();
    assert!(!fixed.contains("SOMEONE EDITED THIS"));
    assert!(fixed.starts_with(original));
    assert!(fixed.ends_with("\n## Footer\nbelow the block\n"));
    assert_eq!(fixed.matches(START).count(), 1);
}

#[test]
fn upsert_drops_a_duplicate_copy() {
    let twice = format!("a\n\n{}\n\nmiddle\n\n{}\nz\n", block(), block());
    let fixed = upsert(&twice).unwrap();
    assert_eq!(fixed.matches(START).count(), 1);
    assert!(fixed.contains("middle"));
    assert!(fixed.ends_with("z\n"));
}

#[test]
fn strip_after_upsert_returns_the_original_bytes() {
    for original in [
        "",
        "x\n",
        "x\n\n",
        "line one\nline two\n",
        "text\n\n## H\nbody\n",
    ] {
        let with = upsert(original).unwrap();
        assert_eq!(strip(&with).unwrap(), original, "original {original:?}");
    }
    let mid = format!("top\n{}\nbottom\n", block());
    assert_eq!(strip(&mid).unwrap(), "top\nbottom\n");
}

#[test]
fn a_start_marker_without_an_end_marker_is_left_alone_with_a_warning() {
    let r = rig();
    let path = &r.targets.codex[0];
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let broken = format!("mine\n{START}\nhalf a block\n");
    fs::write(path, &broken).unwrap();
    let error = write_block_in(&r.targets.codex).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("no end marker"));
    assert_eq!(fs::read_to_string(path).unwrap(), broken);
    assert!(remove_block_in(&r.targets.codex).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), broken);
    assert_eq!(backups(path), 0);

    consent(&r, true, &[Provider::Codex]);
    let notices = sync_notices(&r);
    assert!(notices
        .iter()
        .any(|n| n.starts_with("Warning:") && n.contains("codex")));
    assert_eq!(fs::read_to_string(path).unwrap(), broken);
}

#[test]
fn a_missing_file_is_created_with_its_directory() {
    let r = rig();
    let path = &r.targets.claude[0];
    assert!(!path.exists());
    assert_eq!(write_block_in(&r.targets.claude).unwrap(), Changed::Written);
    assert_eq!(fs::read_to_string(path).unwrap(), format!("{}\n", block()));
    assert_eq!(backups(path), 0, "nothing existed to back up");
}

#[test]
fn a_second_write_changes_nothing_and_adds_no_backup() {
    let r = rig();
    let path = &r.targets.codex[0];
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "# codex rules\n").unwrap();
    assert_eq!(write_block_in(&r.targets.codex).unwrap(), Changed::Written);
    assert_eq!(backups(path), 1);
    let first = fs::read(path).unwrap();
    assert_eq!(
        write_block_in(&r.targets.codex).unwrap(),
        Changed::Unchanged
    );
    assert_eq!(fs::read(path).unwrap(), first);
    assert_eq!(backups(path), 1);
}

#[test]
fn removal_keeps_a_backup_and_only_the_block_goes() {
    let r = rig();
    let path = &r.targets.codex[0];
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = "# codex rules\n\nuser text with <!-- a comment -->\n";
    fs::write(path, original).unwrap();
    write_block_in(&r.targets.codex).unwrap();
    assert_eq!(remove_block_in(&r.targets.codex).unwrap(), Changed::Removed);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(
        backups(path),
        2,
        "one before the write, one before the removal"
    );
    assert_eq!(
        remove_block_in(&r.targets.codex).unwrap(),
        Changed::Unchanged
    );
}

#[test]
fn removal_does_not_create_a_missing_file() {
    let r = rig();
    assert_eq!(
        remove_block_in(&r.targets.claude).unwrap(),
        Changed::Unchanged
    );
    assert!(!r.targets.claude[0].exists());
}

#[test]
fn sync_writes_only_for_consented_providers() {
    let r = rig();
    consent(&r, true, &[Provider::Claude, Provider::Agy]);
    let notices = sync_notices(&r);
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(fs::read_to_string(&r.targets.claude[0])
        .unwrap()
        .contains(START));
    assert!(fs::read_to_string(&r.targets.agy[0])
        .unwrap()
        .contains(START));
    assert!(!r.targets.codex[0].exists(), "Codex was not consented");
    assert!(sync_notices(&r).is_empty(), "a re-run changes nothing");
}

#[test]
fn milestone_t1_1_writes_managed_block() {
    let r = rig();
    consent(
        &r,
        true,
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    );
    sync_notices(&r);
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        let text = fs::read_to_string(&r.targets.of(provider)[0]).unwrap();
        assert!(text.contains("<!-- csr:bridge:start -->"), "{provider:?}");
        assert!(text.contains("<!-- csr:bridge:end -->"), "{provider:?}");
        assert!(text.contains("csr-engine companion bridge status"));
    }
}

#[test]
fn sync_writes_nothing_before_the_person_answers() {
    let r = rig();
    assert!(sync_notices(&r).is_empty());
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        for path in r.targets.of(provider) {
            assert!(!path.exists());
        }
    }
}

#[test]
fn bridge_off_strips_the_block_and_nothing_else() {
    let r = rig();
    let path = &r.targets.codex[0];
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "mine\n").unwrap();
    consent(&r, true, &[Provider::Codex]);
    sync_notices(&r);
    assert!(fs::read_to_string(path).unwrap().contains(START));
    consent(&r, false, &[Provider::Codex]);
    let notices = sync_notices(&r);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(fs::read_to_string(path).unwrap(), "mine\n");
}

#[test]
fn bridge_off_without_a_prior_block_writes_nothing() {
    let r = rig();
    consent(
        &r,
        false,
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    );
    assert!(sync_notices(&r).is_empty());
    assert!(!r.targets.claude[0].exists());
    assert!(!r.targets.codex[0].exists());
    assert!(!r.targets.agy[0].exists());
}

#[test]
fn the_kill_switch_stops_writes_but_bridge_off_still_removes() {
    let r = rig();
    consent(&r, true, &[Provider::Claude]);
    {
        let _killed = KillSwitchForTest::set(true);
        assert!(sync_notices(&r).is_empty());
        assert!(
            !r.targets.claude[0].exists(),
            "no write under the kill switch"
        );
    }
    sync_notices(&r);
    assert!(r.targets.claude[0].exists());
    // A person who exports CSR_NO_BRIDGE and then runs `bridge off` still gets the block removed.
    let _killed = KillSwitchForTest::set(true);
    assert!(
        sync_notices(&r).is_empty(),
        "consent still on: left as it is"
    );
    assert!(fs::read_to_string(&r.targets.claude[0])
        .unwrap()
        .contains(START));
    consent(&r, false, &[Provider::Claude]);
    assert_eq!(sync_notices(&r).len(), 1);
    assert!(!fs::read_to_string(&r.targets.claude[0])
        .unwrap()
        .contains(START));
}

#[test]
fn a_symlinked_file_stays_a_symlink_and_the_real_file_is_edited() {
    let r = rig();
    let path = &r.targets.codex[0];
    let real = path.parent().unwrap().join("shared/rules.md");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::write(&real, "shared rules\n").unwrap();
    std::os::unix::fs::symlink(&real, path).unwrap();
    assert_eq!(write_block_in(&r.targets.codex).unwrap(), Changed::Written);
    assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
    assert!(fs::read_to_string(&real).unwrap().contains(START));
    remove_block_in(&r.targets.codex).unwrap();
    assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
    assert_eq!(fs::read_to_string(&real).unwrap(), "shared rules\n");
}

#[test]
fn the_file_mode_survives_a_write() {
    use std::os::unix::fs::PermissionsExt;
    let r = rig();
    let path = &r.targets.claude[0];
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "private\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    write_block_in(&r.targets.claude).unwrap();
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn agy_picks_one_file_and_removal_clears_all_four() {
    let r = rig();
    let [gemini, agents, config_gemini, config_agents] =
        [0, 1, 2, 3].map(|i| r.targets.agy[i].clone());
    // Nothing exists: a new ~/.gemini/GEMINI.md.
    write_block_in(&r.targets.agy).unwrap();
    assert!(gemini.exists() && !agents.exists() && !config_gemini.exists());
    fs::remove_file(&gemini).unwrap();
    // Only a config twin exists: use that one.
    fs::create_dir_all(config_agents.parent().unwrap()).unwrap();
    fs::write(&config_agents, "agy rules\n").unwrap();
    write_block_in(&r.targets.agy).unwrap();
    assert!(!gemini.exists());
    assert!(fs::read_to_string(&config_agents).unwrap().contains(START));
    // A file that already holds a block wins over an earlier file that exists.
    fs::write(&gemini, "").unwrap();
    write_block_in(&r.targets.agy).unwrap();
    assert_eq!(fs::read_to_string(&gemini).unwrap(), "");
    assert_eq!(
        fs::read_to_string(&config_agents)
            .unwrap()
            .matches(START)
            .count(),
        1
    );
    // A stray block in a second file goes too.
    fs::write(&agents, format!("{}\n", block())).unwrap();
    assert_eq!(remove_block_in(&r.targets.agy).unwrap(), Changed::Removed);
    for path in &r.targets.agy {
        assert!(!fs::read_to_string(path).unwrap_or_default().contains(START));
    }
    assert_eq!(fs::read_to_string(&config_agents).unwrap(), "agy rules\n");
}

#[test]
fn codex_block_goes_where_codex_reads_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // No override file: AGENTS.md, created when missing.
    let paths = codex_targets(dir);
    assert_eq!(paths, vec![dir.join("AGENTS.md")]);
    // An empty override file is skipped by Codex, so it is skipped here.
    fs::write(dir.join("AGENTS.override.md"), " \n").unwrap();
    assert_eq!(codex_targets(dir), vec![dir.join("AGENTS.md")]);
    // A non-empty override file hides AGENTS.md: the block must go in it.
    fs::write(dir.join("AGENTS.override.md"), "override rules\n").unwrap();
    let paths = codex_targets(dir);
    assert_eq!(
        paths,
        vec![dir.join("AGENTS.override.md"), dir.join("AGENTS.md")]
    );
    fs::write(dir.join("AGENTS.md"), "plain rules\n").unwrap();
    write_block_in(&paths).unwrap();
    assert!(fs::read_to_string(dir.join("AGENTS.override.md"))
        .unwrap()
        .contains(START));
    assert_eq!(
        fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
        "plain rules\n"
    );
}

#[test]
fn explicit_paths_never_reach_the_real_home() {
    // `Targets::resolve` is the only reader of the environment; tests build `Targets` by hand.
    let r = rig();
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        for path in r.targets.of(provider) {
            assert!(path.starts_with(r._tmp.path().canonicalize().unwrap()));
        }
    }
}
