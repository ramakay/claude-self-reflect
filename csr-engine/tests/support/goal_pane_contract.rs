use super::*;

/// Exercise both real exporters on the Studio and retain the four release review pictures.
#[test]
#[ignore = "writes the requested Studio review artifacts"]
fn export_derived_goals_at_35x30() {
    let (home, paths) = owner_home();
    let repo = tempfile::tempdir().unwrap();
    let mut git = std::process::Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            git.env_remove(k);
        }
    }
    assert!(git
        .args(["init", "-q"])
        .arg(repo.path())
        .status()
        .unwrap()
        .success());
    assert!(seed_bridge_in_home(&paths, repo.path()));
    let engine = || {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.env("HOME", home.path())
            .current_dir(repo.path())
            .env("CSR_COMPANION_CELL", "26x58");
        cmd
    };
    assert!(engine()
        .args(["companion", "goals", "declare", "Improve default retrieval"])
        .status()
        .unwrap()
        .success());
    let db_path = paths.keep.join("bridge.db");
    let before = fs::read(&db_path).unwrap();
    let journal = db_path.with_file_name("bridge.db-wal");
    let wal_bytes = || match fs::read(&journal) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => panic!("reading fixture WAL: {e}"),
    };
    assert!(wal_bytes().is_empty(), "expected a checkpointed fixture");
    let frame = |page: &str| {
        let output = engine()
            .args([
                "companion",
                "pane",
                "--sid",
                "sess-now",
                "--cols",
                "35",
                "--rows",
                "30",
                "--page",
                page,
                "--frame",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        String::from_utf8(output.stdout).unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(&paths.keep).unwrap().permissions();
        let db_mode = fs::metadata(&db_path).unwrap().permissions();
        fs::set_permissions(&db_path, fs::Permissions::from_mode(0o400)).unwrap();
        fs::set_permissions(&paths.keep, fs::Permissions::from_mode(0o500)).unwrap();
        let read_only = frame("goals");
        fs::set_permissions(&paths.keep, dir_mode).unwrap();
        fs::set_permissions(&db_path, db_mode).unwrap();
        assert!(
            read_only.contains("Improve default retrieval"),
            "{read_only}"
        );
        assert_eq!(fs::read(&db_path).unwrap(), before);
        assert!(wal_bytes().is_empty());
    }
    for page in ["main", "goals"] {
        let dir = std::path::Path::new("/tmp/w2-derived-goals-shots").join(page);
        assert!(engine()
            .args([
                "companion",
                "pane",
                "--sid",
                "sess-now",
                "--cols",
                "35",
                "--rows",
                "30",
                "--page",
                page,
                "--png"
            ])
            .arg(&dir)
            .status()
            .unwrap()
            .success());
        for theme in ["light", "dark"] {
            let path = dir.join(format!("instrument-{theme}.png"));
            assert!(fs::metadata(&path).unwrap().len() > 1024);
            println!("{}", path.display());
        }
        let frame = frame(page);
        assert!(
            frame.contains(if page == "goals" {
                "Derived goals"
            } else {
                "G Goals"
            }),
            "{frame}"
        );
        assert_eq!(
            fs::read(&db_path).unwrap(),
            before,
            "export changed the database"
        );
        assert!(wal_bytes().is_empty(), "export added WAL frames");
    }
}
