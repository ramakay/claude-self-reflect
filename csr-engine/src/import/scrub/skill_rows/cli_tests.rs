//! Synthetic fixtures only, as in the parent file. The database of each test
//! is a file that the test makes in a temporary folder.

use clap::Parser;

use super::*;
use crate::import::scrub::skill_rows::cli::{checked, SkillRowsArgs};
use crate::maintenance::{DbHolder, MaintenanceLock};

const COUNT: SkillRowsArgs = SkillRowsArgs {
    apply: false,
    restore: false,
};
const APPLY: SkillRowsArgs = SkillRowsArgs {
    apply: true,
    restore: false,
};
const RESTORE: SkillRowsArgs = SkillRowsArgs {
    apply: false,
    restore: true,
};

const RECORD: &str = "SELECT name FROM sqlite_master WHERE name = 'skill_row_repairs'";

/// The command line, as clap reads the flags.
#[derive(Parser, Debug)]
struct Line {
    #[command(flatten)]
    flags: SkillRowsArgs,
}

/// A database file and a projects root, as the command finds them.
struct Disk {
    _temp: tempfile::TempDir,
    root: PathBuf,
    db: PathBuf,
}

/// Makes a database file in a new folder and lets `fill` store rows in it.
/// The lab that stored them is closed again before the command runs.
fn on_disk(fill: impl FnOnce(&Lab)) -> Disk {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("projects");
    std::fs::create_dir_all(root.join(PROJECT_DIR)).unwrap();
    let db = temp.path().join("data").join("store.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let lab = Lab {
        storage: Storage::open(&db).unwrap(),
        _temp: temp,
        root,
        next_chunk: Cell::new(0),
    };
    fill(&lab);
    let Lab { _temp, root, .. } = lab;
    Disk { _temp, root, db }
}

/// A database file that holds one stored skill body.
fn one_load() -> Disk {
    on_disk(|lab| {
        lab.load(&awkward(OPENING));
    })
}

fn no_others(_: &Path) -> Result<Vec<DbHolder>> {
    Ok(Vec::new())
}

fn one_other(_: &Path) -> Result<Vec<DbHolder>> {
    let other = DbHolder {
        pid: 1,
        executable: "fixture".into(),
    };
    Ok(vec![other])
}

fn unknown_others(_: &Path) -> Result<Vec<DbHolder>> {
    anyhow::bail!("fixture: the processes cannot be listed")
}

/// Runs the command with `holders` as the list of other processes. Then waits
/// for the lock that the command held to come free: a process that another
/// test is starting can hold a copy of it for a moment.
fn command_with(
    disk: &Disk,
    flags: SkillRowsArgs,
    holders: fn(&Path) -> Result<Vec<DbHolder>>,
) -> Result<String> {
    let report = checked(&flags, &disk.db, &disk.root, holders);
    let lock = disk.db.with_file_name(crate::maintenance::LOCK_FILE);
    crate::maintenance::wait_flock_free_for_test(&lock);
    report
}

/// Runs the command with no other process on the database.
fn command(disk: &Disk, flags: SkillRowsArgs) -> Result<String> {
    command_with(disk, flags, no_others)
}

/// Runs the command in each of its three modes: the same checks stand before
/// a count, a lowering and a restore. Each must refuse with `words`.
fn refuses(words: &str, run: impl Fn(SkillRowsArgs) -> Result<String>) {
    for flags in [COUNT, APPLY, RESTORE] {
        let said = run(flags).unwrap_err().to_string();
        assert!(said.contains(words), "{flags:?}: {said}");
    }
}

/// The first column of each row of a query, read from the file as it is.
fn read<T: rusqlite::types::FromSql>(disk: &Disk, sql: &str) -> Vec<T> {
    let query = || -> rusqlite::Result<Vec<T>> {
        let only_read = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        let conn = Connection::open_with_flags(&disk.db, only_read)?;
        let mut statement = conn.prepare(sql)?;
        let rows = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<T>>>()?;
        Ok(rows)
    };
    query().unwrap()
}

/// Every event tier and every chunk floor in the file, each in id order.
fn tiers_on(disk: &Disk) -> (Vec<i64>, Vec<i64>) {
    let events = "SELECT trust_tier FROM provenance_events ORDER BY event_id";
    let floors = "SELECT min_trust FROM chunks ORDER BY id";
    (read(disk, events), read(disk, floors))
}

#[test]
fn a_write_must_be_asked_for_by_name() {
    let flags = |line: &[&str]| Line::try_parse_from(line).map(|line| line.flags);
    let plain = flags(&["skill-rows"]).unwrap();
    assert!(!plain.apply && !plain.restore);
    let apply = flags(&["skill-rows", "--apply"]).unwrap();
    assert!(apply.apply && !apply.restore);
    let restore = flags(&["skill-rows", "--restore"]).unwrap();
    assert!(restore.restore && !restore.apply);

    // The two writes do not go together, and no flag skips a check.
    assert!(flags(&["skill-rows", "--apply", "--restore"]).is_err());
    for unknown in ["--force", "--yes", "--dry-run"] {
        assert!(flags(&["skill-rows", unknown]).is_err(), "{unknown}");
    }

    // The command itself refuses the two, however it was called.
    let both = SkillRowsArgs {
        apply: true,
        restore: true,
    };
    let nowhere = Path::new("unused");
    let said = checked(&both, nowhere, nowhere, no_others).unwrap_err();
    assert!(said.to_string().contains("do not go together"));
}

#[test]
fn the_command_counts_then_lowers_then_puts_back() {
    let disk = one_load();
    let before = tiers_on(&disk);
    assert_eq!(before, (vec![3], vec![3, 3, 3, 3]));

    // No flag: it counts, and the file stays as it was.
    let counted = command(&disk, COUNT).unwrap();
    assert!(counted.starts_with("skill rows lowering (dry run; nothing was written)\n"));
    assert!(counted.contains("events fit to lower: 1\n"));
    assert_eq!(tiers_on(&disk), before);
    assert!(read::<String>(&disk, RECORD).is_empty());

    let applied = command(&disk, APPLY).unwrap();
    assert!(applied.starts_with("skill rows lowering (applied)\n"));
    assert!(applied.contains("events lowered: 1\n"));
    assert!(applied.contains("chunk floors lowered: 4\n"));
    assert_eq!(tiers_on(&disk), (vec![1], vec![1, 1, 1, 1]));
    let again = command(&disk, APPLY).unwrap();
    assert!(again.contains("events already lowered: 1\n"));
    assert!(again.contains("events lowered: 0\n"));

    let restored = command(&disk, RESTORE).unwrap();
    assert!(restored.starts_with("skill rows restore\n"));
    assert!(restored.contains("events restored: 1\n"));
    assert_eq!(tiers_on(&disk), before);
    let again = command(&disk, RESTORE).unwrap();
    assert!(again.contains("events in the record: 0\n"));

    // Counts only: nothing that names a folder or a session.
    let folder = disk._temp.path().display().to_string();
    for text in [counted, applied, restored] {
        assert!(!text.contains(&folder) && !text.contains(SESSION));
    }
}

#[test]
fn a_database_that_is_not_there_is_never_made() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("data");
    let db = folder.join("store.db");
    let run = |flags: SkillRowsArgs| checked(&flags, &db, temp.path(), no_others);
    refuses("not a regular file", run);
    assert!(!folder.exists(), "the command made the folder");

    // A folder in its place: nothing is put in it or next to it.
    std::fs::create_dir_all(&db).unwrap();
    refuses("not a regular file", run);
    assert_eq!(std::fs::read_dir(&db).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn a_link_to_a_database_is_not_followed() {
    let disk = one_load();
    let before = tiers_on(&disk);
    let link = disk.db.with_file_name("link.db");
    std::os::unix::fs::symlink(&disk.db, &link).unwrap();
    let run = |flags: SkillRowsArgs| checked(&flags, &link, &disk.root, no_others);
    refuses("not a regular file", run);
    assert_eq!(tiers_on(&disk), before);
}

#[test]
fn another_process_on_the_database_stops_every_mode() {
    let disk = one_load();
    let before = tiers_on(&disk);
    let run = |flags: SkillRowsArgs| command_with(&disk, flags, one_other);
    refuses("1 other process(es) have the database open", run);

    // A list that cannot be read is no proof that there is no such process.
    let run = |flags: SkillRowsArgs| command_with(&disk, flags, unknown_others);
    refuses("cannot check", run);
    assert_eq!(tiers_on(&disk), before);
    assert!(read::<String>(&disk, RECORD).is_empty());
}

#[test]
fn a_maintenance_run_on_the_folder_stops_every_mode() {
    let disk = one_load();
    let before = tiers_on(&disk);
    let other_run = MaintenanceLock::acquire(disk.db.parent().unwrap()).unwrap();
    let run = |flags: SkillRowsArgs| checked(&flags, &disk.db, &disk.root, no_others);
    refuses("a maintenance run holds", run);
    drop(other_run);
    assert_eq!(tiers_on(&disk), before);
    assert!(read::<String>(&disk, RECORD).is_empty());
}

#[test]
fn a_database_of_another_layout_is_left_as_it_is() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("projects");
    std::fs::create_dir_all(&root).unwrap();
    let db = temp.path().join("store.db");
    let made = Connection::open(&db).unwrap();
    let table = "CREATE TABLE chunks (id TEXT PRIMARY KEY, content TEXT)";
    made.execute_batch(table).unwrap();
    drop(made);
    let disk = Disk {
        _temp: temp,
        root,
        db,
    };
    let names = "SELECT name FROM sqlite_master ORDER BY name";
    let before: Vec<String> = read(&disk, names);
    let run = |flags: SkillRowsArgs| command(&disk, flags);
    refuses("not up to date", run);
    assert_eq!(read::<String>(&disk, names), before);
}
