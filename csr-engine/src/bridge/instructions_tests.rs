//! Every file here lives under a throwaway directory; nothing reads the real HOME or env.
use std::fs;

use super::*;

struct Rig {
    _tmp: tempfile::TempDir,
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
    Rig { _tmp: tmp, targets }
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
