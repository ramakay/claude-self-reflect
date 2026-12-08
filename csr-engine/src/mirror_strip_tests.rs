use super::*;
use crate::{
    mirror::{frame_boundaries, open_transcript_checked, Mirror, SyncOutcome},
    mirror_images::KeepImagesForTest,
    storage::transcript_mirror::MIRROR_ERRORS_KEY,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    io::Read,
    os::unix::{ffi::OsStringExt, fs::symlink},
    time::Duration,
};

const FIRST: &str = "p/a.jsonl";
const SECOND: &str = "p/b.jsonl";
const VENDOR: &str = "agent-codex/vendor.jsonl";

fn payload() -> String {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    static PNG: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let pixels = image::RgbImage::from_fn(64, 64, |x, y| {
            let word = blake3::hash(&[x as u8, y as u8]);
            image::Rgb([word.as_bytes()[0], word.as_bytes()[1], word.as_bytes()[2]])
        });
        let mut output = std::io::Cursor::new(Vec::new());
        pixels
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        STANDARD.encode(output.into_inner())
    });
    PNG.clone()
}

fn marker_text() -> String {
    let payload = payload();
    let digest = Sha256::digest(payload.as_bytes());
    let short: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "[image omitted by Self-Reflect: png {} base64 chars sha256 {short}]",
        payload.len()
    )
}

fn text(prefix: &str, image: &str) -> Vec<u8> {
    format!("{prefix}: {image}\r\nkeep this line\n").into_bytes()
}

fn checked_text(path: &Path) -> Vec<u8> {
    let (mut decoded, failure) = open_transcript_checked(path).unwrap();
    let mut bytes = Vec::new();
    decoded.read_to_end(&mut bytes).unwrap();
    assert!(
        failure.lock().unwrap().is_none(),
        "{path:?} did not decode to EOF"
    );
    bytes
}

fn zstd_frame(bytes: &[u8]) -> Vec<u8> {
    zstd::stream::encode_all(bytes, ZSTD_LEVEL).unwrap()
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(top: &Path, dir: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for child in fs::read_dir(dir).unwrap() {
            let child = child.unwrap();
            let path = child.path();
            let is_dir = child.file_type().unwrap().is_dir();
            let data = if is_dir {
                visit(top, &path, entries);
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            entries.insert(path.strip_prefix(top).unwrap().to_path_buf(), data);
        }
    }
    let mut entries = BTreeMap::new();
    visit(root, root, &mut entries);
    entries
}

struct Rig {
    _temp: tempfile::TempDir,
    data: PathBuf,
    projects: PathBuf,
    database: PathBuf,
    paths: Paths,
    storage: Storage,
}

impl Rig {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let projects = temp.path().join("projects");
        fs::create_dir(&data).unwrap();
        fs::create_dir_all(projects.join("p")).unwrap();
        let database = data.join("csr-engine.db");
        let storage = Storage::open(&database).unwrap();
        let paths = Paths::new(&data);
        Self {
            _temp: temp,
            data,
            projects,
            database,
            paths,
            storage,
        }
    }

    fn mirror(&self) -> Mirror<'_> {
        let mut mirror = Mirror::new(&self.storage, &self.data, &self.projects);
        mirror.disabled = false;
        mirror.seal_after = Duration::from_secs(3600);
        mirror
    }

    fn seed(&self, rel: &str, bytes: &[u8]) {
        let source = self.projects.join(rel);
        fs::write(&source, bytes).unwrap();
        let _keep = KeepImagesForTest::set(true);
        assert!(matches!(
            self.mirror().sync_file(&source),
            SyncOutcome::Appended { .. }
        ));
        assert_eq!(checked_text(&self.paths.original(rel)), bytes);
    }

    fn two(&self) {
        self.seed(FIRST, &text("first", &payload()));
        self.seed(SECOND, &text("second", &payload()));
    }

    fn bytes(&self, rel: &str) -> Vec<u8> {
        fs::read(self.paths.original(rel)).unwrap()
    }

    fn row(&self, rel: &str) -> MirrorRow {
        self.storage.mirror_row(rel).unwrap().unwrap()
    }

    fn call(&self, hooks: &Hooks) -> (Result<Outcome>, Report) {
        let mut report = Report::default();
        let outcome = apply(&self.paths, &self.database, &mut report, hooks);
        (outcome, report)
    }

    fn apply(&self) -> Report {
        let (outcome, report) = self.call(&Hooks::default());
        assert_eq!(outcome.unwrap(), Outcome::Done);
        report
    }

    fn stop(&self, step: Step) {
        let (outcome, _) = self.call(&Hooks {
            stop: Some(step),
            ..Hooks::default()
        });
        let error = outcome.unwrap_err().to_string();
        assert_eq!(error, format!("test stop after {step:?}"));
    }

    fn pending(&self) -> Pending {
        read_json(&self.paths.work.join(PENDING)).unwrap()
    }

    fn paused_pass(&self) {
        let rows = self.storage.mirror_rows().unwrap();
        let mirror = tree(&self.paths.root);
        let before = self
            .storage
            .get_meta_counter(MIRROR_ERRORS_KEY)
            .unwrap()
            .unwrap_or(0);
        let stats = self.mirror().sync_pass(None);
        assert_eq!(stats.errors, 1);
        assert_eq!((stats.synced, stats.sealed, stats.sources_gone), (0, 0, 0));
        assert_eq!(self.storage.mirror_rows().unwrap(), rows);
        assert_eq!(tree(&self.paths.root), mirror);
        assert_eq!(
            self.storage.get_meta_counter(MIRROR_ERRORS_KEY).unwrap(),
            Some(before + 1)
        );
        let note = self
            .storage
            .get_meta(transcript_mirror::MIRROR_LAST_ERROR_KEY)
            .unwrap()
            .unwrap();
        assert!(
            note.contains("csr-engine mirror strip-images --apply"),
            "{note}"
        );
    }

    fn complete(&self, rel: &str, expected: &[u8]) {
        let path = self.paths.original(rel);
        assert_eq!(checked_text(&path), expected);
        let row = self.row(rel);
        assert_eq!(row.zst_bytes, fs::metadata(&path).unwrap().len());
        assert_eq!(frame_boundaries(&path).unwrap(), [0, row.zst_bytes]);
        assert_eq!(row.frames, 1);
        assert!(row.sealed);
    }

    fn clean(&self) {
        assert!(!self.paths.work.exists());
        assert!(self.storage.get_meta(META).unwrap().is_none());
    }
}

fn stop_matrix(expired: bool) {
    for cleanup in ["staged file", "PENDING.part", JOURNAL] {
        let rig = Rig::new();
        rig.two();
        rig.stop(Step::MarkerPart);
        if expired {
            for rel in [FIRST, SECOND] {
                fs::remove_file(rig.projects.join(rel)).unwrap();
            }
        }
        rig.stop(Step::Cleanup(cleanup));
        assert!(!pending_exists(&rig.paths.root).unwrap());
        assert_eq!(rig.mirror().sync_pass(None).errors, 0);
        assert_eq!(rig.apply().stripped, 2);
        rig.complete(FIRST, &text("first", &marker_text()));
        rig.complete(SECOND, &text("second", &marker_text()));
        rig.clean();
    }
    for stop in [
        Step::Locked,
        Step::Planned,
        Step::OwnerWrite,
        Step::PlanWrite,
        Step::Built,
        Step::ShortWrite,
        Step::Journal,
        Step::MarkerPart,
        Step::Pending,
        Step::AcceptedWrite,
        Step::Committed,
        Step::Linked,
        Step::Renamed(1),
        Step::Published,
        Step::ReceiptWrite,
        Step::CloseTransaction,
        Step::CloseJournal,
        Step::Cleanup(PENDING),
        Step::Cleanup("staged directory"),
        Step::Cleanup("new"),
        Step::Cleanup("accepted.json"),
        Step::Cleanup("plan.json"),
        Step::Cleanup("owner.json"),
        Step::Cleanup(WORK),
        Step::Closed,
    ] {
        let rig = Rig::new();
        rig.two();
        let tail = b"second frame stays readable\n";
        for rel in [FIRST, SECOND] {
            fs::OpenOptions::new()
                .append(true)
                .open(rig.projects.join(rel))
                .unwrap()
                .write_all(tail)
                .unwrap();
            assert!(matches!(
                rig.mirror().sync_file(&rig.projects.join(rel)),
                SyncOutcome::Appended { .. }
            ));
            assert_eq!(rig.row(rel).frames, 2);
        }
        let with_tail = |label: &str, image: &str| {
            let mut bytes = text(label, image);
            bytes.extend_from_slice(tail);
            bytes
        };
        let original_receipts = || {
            [FIRST, SECOND].map(|rel| {
                let path = rig.paths.original(rel);
                (fs::read(&path).unwrap(), fs::metadata(path).unwrap())
            })
        };
        let mut old = original_receipts();
        let first_row = rig.row(FIRST);
        if expired {
            fs::remove_file(rig.projects.join(FIRST)).unwrap();
            fs::remove_file(rig.projects.join(SECOND)).unwrap();
        }
        rig.stop(stop);
        match stop {
            Step::ShortWrite => {
                assert_eq!(fs::read(rig.paths.staged(FIRST)).unwrap(), [0x28, 0xb5])
            }
            Step::Journal => assert!(
                rig.paths.work.join(JOURNAL).is_file()
                    && !rig.paths.work.join("PENDING.part").exists()
            ),
            Step::MarkerPart => assert!(
                rig.paths.work.join("PENDING.part").is_file()
                    && !rig.paths.work.join(PENDING).exists()
            ),
            Step::CloseTransaction => assert!(
                rig.storage.get_meta(META).unwrap().is_none()
                    && rig.paths.work.join(JOURNAL).exists()
            ),
            Step::CloseJournal => assert!(
                !rig.paths.work.join(JOURNAL).exists() && rig.paths.work.join(PENDING).exists()
            ),
            _ => {}
        }
        // The public name always decodes through EOF and contains one whole
        // generation, including the brief row/file mismatch after commit.
        for (rel, label) in [(FIRST, "first"), (SECOND, "second")] {
            let bytes = checked_text(&rig.paths.original(rel));
            assert!(
                bytes == with_tail(label, &payload()) || bytes == with_tail(label, &marker_text()),
                "{stop:?}"
            );
        }
        if matches!(
            stop,
            Step::Pending
                | Step::AcceptedWrite
                | Step::ReceiptWrite
                | Step::Committed
                | Step::Linked
                | Step::Renamed(_)
                | Step::Published
                | Step::CloseTransaction
                | Step::CloseJournal
        ) {
            rig.paused_pass();
        } else {
            let stats = rig.mirror().sync_pass(None);
            assert_eq!(stats.errors, 0, "{stop:?}");
            assert_eq!(stats.synced, 0, "{stop:?}");
            assert_eq!(stats.sources_gone, if expired { 2 } else { 0 }, "{stop:?}");
            if expired && !matches!(stop, Step::Closed | Step::Cleanup(_)) {
                assert_eq!(stats.sealed, 2, "{stop:?}");
                // The next apply starts from these complete, newly sealed
                // files. Pre-marker staging carried no authority over them.
                old = original_receipts();
            }
        }
        let report = rig.apply();
        assert_eq!(report.exit(true), 0, "{stop:?}: {:?}", report.errors);
        match stop {
            Step::Committed
            | Step::Linked
            | Step::Renamed(_)
            | Step::Published
            | Step::ReceiptWrite => {
                assert_eq!((report.stripped, report.resumed), (0, 2))
            }
            Step::Closed | Step::CloseTransaction | Step::CloseJournal | Step::Cleanup(_) => {
                assert_eq!((report.stripped, report.resumed), (0, 0))
            }
            _ => assert_eq!((report.stripped, report.resumed), (2, 0)),
        }
        rig.complete(FIRST, &with_tail("first", &marker_text()));
        rig.complete(SECOND, &with_tail("second", &marker_text()));
        assert_eq!(rig.row(FIRST).tail_hash, first_row.tail_hash);
        assert_eq!(rig.row(FIRST).source_bytes, first_row.source_bytes);
        let backups = files::backups(&rig.paths.root).unwrap();
        assert_eq!(backups.len(), 1, "{stop:?}");
        for (rel, (old_bytes, old_inode)) in [FIRST, SECOND].into_iter().zip(old) {
            let backup = backups[0].0.join(format!("{rel}.zst"));
            let identity = files::identity(&backup).unwrap().unwrap();
            assert_eq!(identity.b3, blake3::hash(&old_bytes).to_hex().to_string());
            assert!(files::same_inode(
                &fs::metadata(&backup).unwrap(),
                &old_inode
            ));
            let public_inode = fs::metadata(rig.paths.original(rel)).unwrap();
            assert!(!files::same_inode(&public_inode, &old_inode));
            assert_eq!(fs::read(backup).unwrap(), old_bytes);
        }
        rig.clean();
    }
}

#[test]
fn sql_failure_on_second_row_keeps_both_old_rows_and_rolls_back_commit_id() {
    let rig = Rig::new();
    rig.two();
    let rows = rig.storage.mirror_rows().unwrap();
    let originals = tree(&rig.paths.transcripts);
    rig.storage
        .with_connection(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER reject_second_strip BEFORE UPDATE ON transcript_mirror
             WHEN NEW.rel_path = 'p/b.jsonl'
             BEGIN SELECT RAISE(ABORT, 'test rejects second row'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    let (outcome, _) = rig.call(&Hooks::default());
    assert!(outcome
        .unwrap_err()
        .to_string()
        .contains("test rejects second row"));
    assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
    assert!(rig.storage.get_meta(META).unwrap().is_none());
    assert_eq!(tree(&rig.paths.transcripts), originals);
    rig.paused_pass();
    rig.storage
        .with_connection(|conn| {
            conn.execute_batch("DROP TRIGGER reject_second_strip")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(rig.apply().stripped, 2);
    rig.clean();
}

#[test]
fn long_base64_without_an_image_header_is_counted_and_left_byte_identical() {
    let rig = Rig::new();
    let ordinary = "B".repeat(2048);
    let before = format!("png {} and unknown {ordinary}\n", payload());
    rig.seed(FIRST, before.as_bytes());
    let mut dry = Report::default();
    dry_run(&rig.paths, &mut dry);
    assert_eq!(dry.counts.images, [1, 0, 0, 0]);
    assert_eq!(dry.counts.long_base64, 1);
    let report = rig.apply();
    assert_eq!(report.exit(true), 0);
    assert_eq!(report.counts.images, [1, 0, 0, 0]);
    assert_eq!(report.counts.long_base64, 1);
    let expected = format!("png {} and unknown {ordinary}\n", marker_text());
    rig.complete(FIRST, expected.as_bytes());
}

#[test]
fn every_stop_keeps_public_files_whole_and_resumes_with_live_sources() {
    stop_matrix(false);
}

#[test]
fn every_stop_preserves_the_only_copy_after_sources_expire() {
    stop_matrix(true);
}

fn reject_damaged_replacement(damage: bool) {
    let rig = Rig::new();
    rig.two();
    let old = rig.bytes(FIRST);
    let row = rig.row(FIRST);
    rig.stop(Step::Committed);
    let staged = rig.paths.staged(FIRST);
    if damage {
        let mut bytes = fs::read(&staged).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        fs::write(&staged, bytes).unwrap();
    } else {
        fs::remove_file(&staged).unwrap();
    }
    if damage {
        let decoded = zstd::stream::decode_all(File::open(&staged).unwrap());
        assert!(
            !decoded.is_ok_and(|bytes| text("first", &marker_text()).starts_with(&bytes)),
            "fixture must contain unproven stage data"
        );
        let before = tree(&rig.paths.root);
        let report = rig.apply();
        assert_eq!(report.exit(true), 1);
        assert!(report
            .errors
            .iter()
            .any(|e| e.contains("not proven redundant")));
        assert_eq!(tree(&rig.paths.root), before);
        assert!(rig.paths.work.join(PENDING).is_file());
        return;
    }
    let report = rig.apply();
    assert_eq!(
        (report.exit(true), report.stripped, report.resumed),
        (3, 0, 1)
    );
    assert_eq!(report.untouched[Skip::Kept.label()], 1);
    assert_eq!(rig.bytes(FIRST), old);
    assert_eq!(rig.row(FIRST), row);
    rig.complete(SECOND, &text("second", &marker_text()));
    rig.clean();
}

#[test]
fn missing_replacement_restores_only_its_original_row() {
    reject_damaged_replacement(false);
}

#[test]
fn same_length_corrupt_replacement_requires_a_redundancy_proof_for_compensation() {
    reject_damaged_replacement(true);
}

#[test]
fn missing_committed_journal_keeps_rows_and_files_paused() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Committed);
    fs::remove_file(rig.paths.work.join(JOURNAL)).unwrap();
    let before = tree(&rig.paths.root);
    let rows = rig.storage.mirror_rows().unwrap();
    let (outcome, _) = rig.call(&Hooks::default());
    let error = outcome.unwrap_err().to_string();
    assert!(
        error.contains("rows may describe files that were not published"),
        "{error}"
    );
    assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
    assert_eq!(tree(&rig.paths.root), before);
    rig.paused_pass();
}

#[test]
fn unexpected_public_identity_keeps_the_marker_and_finishes_other_entries() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Committed);
    let pending = rig.pending();
    let row = rig.row(FIRST);
    let unexpected = zstd_frame(b"whole transcript from an unexpected generation\n");
    fs::write(rig.paths.original(FIRST), &unexpected).unwrap();
    for _ in 0..2 {
        let report = rig.apply();
        assert_eq!(report.exit(true), 1);
        assert!(
            report.errors[0].contains("recorded old length"),
            "{:?}",
            report.errors
        );
        assert_eq!(rig.bytes(FIRST), unexpected);
        assert_eq!(rig.row(FIRST), row);
        assert!(rig.paths.work.join(JOURNAL).is_file());
        assert_eq!(rig.pending(), pending);
        assert_eq!(
            rig.storage.get_meta(META).unwrap().as_deref(),
            Some(pending.id.as_str())
        );
        rig.complete(SECOND, &text("second", &marker_text()));
        rig.paused_pass();
    }
}

#[test]
fn already_published_file_with_missing_backup_reports_error_and_closes() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    rig.stop(Step::Renamed(1));
    fs::remove_file(rig.paths.backup(&rig.pending().id, FIRST)).unwrap();
    let report = rig.apply();
    assert_eq!(report.exit(true), 1);
    assert_eq!(report.resumed, 1);
    assert!(report.errors[0].contains("published; old copy not found"));
    rig.complete(FIRST, &text("first", &marker_text()));
    rig.clean();
}

#[test]
fn compensated_entry_is_never_published_under_its_restored_row() {
    let rig = Rig::new();
    rig.two();
    let first = rig.bytes(FIRST);
    let second = rig.bytes(SECOND);
    let second_row = rig.row(SECOND);
    rig.stop(Step::Committed);
    fs::write(
        rig.paths.original(FIRST),
        zstd_frame(b"ambiguous generation\n"),
    )
    .unwrap();
    let (outcome, report) = rig.call(&Hooks {
        rename_error: Some(libc::EXDEV),
        ..Hooks::default()
    });
    assert_eq!(outcome.unwrap(), Outcome::Done);
    assert_eq!(report.exit(true), 1);
    assert_eq!(rig.row(SECOND), second_row);
    assert_eq!(rig.bytes(SECOND), second);
    assert!(rig.paths.staged(SECOND).exists());

    let report = rig.apply();
    assert_eq!(report.exit(true), 1);
    assert!(report
        .details
        .iter()
        .any(|line| line.contains("old row already restored")));
    assert_eq!(rig.row(SECOND), second_row);
    assert_eq!(rig.bytes(SECOND), second);
    assert!(rig.paths.staged(SECOND).exists());

    fs::write(rig.paths.original(FIRST), first).unwrap();
    let report = rig.apply();
    assert_eq!((report.exit(true), report.resumed), (3, 1));
    rig.complete(FIRST, &text("first", &marker_text()));
    assert_eq!(rig.row(SECOND), second_row);
    assert_eq!(rig.bytes(SECOND), second);
    rig.clean();
}

#[test]
fn missing_committed_row_keeps_the_original_and_marker_for_manual_recovery() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    let old = rig.bytes(FIRST);
    rig.stop(Step::Committed);
    rig.storage
        .with_connection(|conn| {
            conn.execute("DELETE FROM transcript_mirror WHERE rel_path = ?1", [FIRST])?;
            Ok(())
        })
        .unwrap();
    let report = rig.apply();
    assert_eq!(report.exit(true), 1);
    assert!(report.errors[0].contains("missing row"));
    assert!(rig.storage.mirror_row(FIRST).unwrap().is_none());
    assert_eq!(rig.bytes(FIRST), old);
    assert!(rig.paths.work.join(JOURNAL).exists());
    rig.paused_pass();
}

#[test]
fn equal_length_old_and_new_use_compressed_digest_on_resume() {
    let rig = Rig::new();
    rig.seed(FIRST, b"old\n");
    let mut old_row = rig.row(FIRST);
    old_row.sealed = true;
    rig.storage.mirror_upsert(&old_row).unwrap();
    let old = files::identity(&rig.paths.original(FIRST))
        .unwrap()
        .unwrap();
    let staged = rig.paths.staged(FIRST);
    fs::create_dir_all(staged.parent().unwrap()).unwrap();
    // Mirror uses checksum frames; use the same writer for a distinct
    // four-byte payload so both valid compressed files have equal lengths.
    let mut encoder =
        zstd::stream::write::Encoder::new(File::create(&staged).unwrap(), ZSTD_LEVEL).unwrap();
    encoder.include_checksum(true).unwrap();
    encoder.set_pledged_src_size(Some(4)).unwrap();
    encoder.write_all(b"new\n").unwrap();
    encoder.finish().unwrap().sync_all().unwrap();
    let new = files::identity(&staged).unwrap().unwrap();
    assert_eq!(old.len, new.len);
    assert_ne!(old.b3, new.b3);
    let run = Pending {
        id: uuid::Uuid::new_v4().to_string(),
        db: rig.database.canonicalize().unwrap(),
    };
    let new_row = MirrorRow {
        frames: 1,
        sealed: true,
        ..old_row.clone()
    };
    let entry = Entry {
        rel: FIRST.to_string(),
        old: old.clone(),
        new,
        old_row,
        new_row,
        counts: Counts::default(),
    };
    let journal = Journal {
        run,
        entries: vec![entry],
    };
    durable_journal(&rig.paths, &journal, &Hooks::default()).unwrap();
    receipt::commit(&rig.paths, &rig.storage, &journal, &Hooks::default()).unwrap();
    assert_eq!(rig.apply().resumed, 1);
    rig.complete(FIRST, b"new\n");
    assert_eq!(
        files::identity(&rig.paths.backup(&journal.run.id, FIRST)).unwrap(),
        Some(old)
    );
    rig.clean();
}

fn agent_frame(data: &Path, bytes: &[u8]) -> tempfile::NamedTempFile {
    let mut frame = tempfile::NamedTempFile::new_in(data).unwrap();
    frame.write_all(&zstd_frame(bytes)).unwrap();
    frame
}

#[test]
fn snapshot_digest_and_decoded_length_match_after_apply_and_resume() {
    for interrupted in [false, true] {
        let rig = Rig::new();
        let old = text("agent", &payload());
        rig.mirror()
            .install_agent(
                VENDOR,
                agent_frame(&rig.data, &old),
                old.len() as u64,
                blake3::hash(&old).to_hex().to_string(),
            )
            .unwrap();
        if interrupted {
            rig.stop(Step::Committed);
            let latest = text("new agent data", &payload());
            let error = rig
                .mirror()
                .install_agent(
                    VENDOR,
                    agent_frame(&rig.data, &latest),
                    latest.len() as u64,
                    blake3::hash(&latest).to_hex().to_string(),
                )
                .unwrap_err();
            assert_eq!(error.to_string(), "agent mirror busy");
            assert_eq!(checked_text(&rig.paths.original(VENDOR)), old);
        }
        let report = rig.apply();
        assert_eq!(report.exit(true), 0);
        let expected = text("agent", &marker_text());
        rig.complete(VENDOR, &expected);
        let row = rig.row(VENDOR);
        assert_eq!(row.source_bytes, expected.len() as u64);
        assert_eq!(row.tail_hash, blake3::hash(&expected).to_hex().to_string());
        rig.clean();
    }
}

#[test]
fn held_lock_returns_cli_status_75_without_creating_files() {
    let rig = Rig::new();
    rig.two();
    let _held = FileLock::acquire(&rig.paths.root.join(MIRROR_LOCK_NAME), true, Duration::ZERO)
        .unwrap()
        .unwrap();
    let before = tree(&rig.data);
    assert_eq!(
        run(&rig.data, &rig.database, true, false, false).unwrap(),
        75
    );
    assert_eq!(tree(&rig.data), before);
}

#[test]
fn checker_rejects_same_length_non_image_edit_and_later_files_continue() {
    let rig = Rig::new();
    rig.two();
    let before = rig.bytes(FIRST);
    let row = rig.row(FIRST);
    fn lie(line: &[u8]) -> Cow<'_, [u8]> {
        let honest = strip_line(line);
        if line.starts_with(b"first:") {
            let mut changed = honest.into_owned();
            changed[0] = b'F';
            Cow::Owned(changed)
        } else {
            honest
        }
    }
    let (outcome, report) = rig.call(&Hooks {
        transform: Some(lie),
        ..Hooks::default()
    });
    assert_eq!(outcome.unwrap(), Outcome::Done);
    assert_eq!((report.exit(true), report.stripped), (1, 1));
    assert_eq!(rig.bytes(FIRST), before);
    assert_eq!(rig.row(FIRST), row);
    rig.complete(SECOND, &text("second", &marker_text()));
    rig.clean();
}

#[test]
fn checker_compares_two_frames_crlf_invalid_utf8_and_unterminated_non_json() {
    let rig = Rig::new();
    let old = rig.data.join("old.zst");
    let new = rig.data.join("new.zst");
    let mut before = vec![0xff, b'\r', b'\n'];
    before.extend_from_slice(format!("non-JSON {}", payload()).as_bytes());
    let mut encoded = zstd_frame(&before[..12]);
    encoded.extend(zstd_frame(&before[12..]));
    fs::write(&old, encoded).unwrap();
    let mut after = vec![0xff, b'\r', b'\n'];
    after.extend_from_slice(format!("non-JSON {}", marker_text()).as_bytes());
    fs::write(&new, zstd_frame(&after)).unwrap();
    assert_eq!(
        scan::verify(&old, &new).unwrap().decoded_len,
        after.len() as u64
    );
    after[1] = b'x';
    fs::write(&new, zstd_frame(&after)).unwrap();
    assert!(scan::verify(&old, &new).is_err());
    after[1] = b'\r';
    after.push(b'\n');
    fs::write(&new, zstd_frame(&after)).unwrap();
    assert!(scan::verify(&old, &new).is_err());
}

#[test]
fn non_utf8_leaf_is_reported_and_unchanged() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    let weird = rig
        .paths
        .transcripts
        .join("p")
        .join(OsString::from_vec(b"\xff.jsonl.zst".to_vec()));
    let original = rig.paths.original(FIRST);
    let before = fs::read(&original).unwrap();
    let (report, path) = match fs::rename(&original, &weird) {
        Ok(()) => (rig.apply(), weird),
        Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {
            // APFS rejects invalid UTF-8 names. Give the same planner the
            // archive entry a filesystem that supports this name would yield.
            let mut report = Report::default();
            let archives = vec![Archive {
                path: weird,
                len: before.len() as u64,
            }];
            let candidates = plan(
                &rig.paths,
                &rig.storage,
                archives,
                &HashSet::new(),
                &mut report,
                &Hooks::default(),
            )
            .unwrap();
            assert!(candidates.is_empty());
            (report, original)
        }
        Err(error) => panic!("creating invalid UTF-8 fixture: {error}"),
    };
    assert_eq!(report.exit(true), 3);
    assert_eq!(report.untouched[Skip::NonUtf8.label()], 1);
    assert!(report.details[0].contains(r"\xFF"), "{:?}", report.details);
    assert_eq!(fs::read(path).unwrap(), before);
    rig.clean();
}

#[test]
fn apply_does_not_follow_symlink_directories() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    let directory = rig.paths.transcripts.join("p");
    let external = rig.data.join("outside-transcripts");
    fs::rename(&directory, &external).unwrap();
    symlink(&external, &directory).unwrap();
    let before = tree(&external);
    let report = rig.apply();
    assert_eq!(report.exit(true), 3);
    assert_eq!(report.untouched[Skip::Symlink.label()], 1);
    assert_eq!(tree(&external), before);
}

#[test]
fn plan_skips_an_archive_on_a_different_device() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    let old = rig.bytes(FIRST);
    let device = fs::metadata(&rig.paths.root).unwrap().dev().wrapping_add(1);
    let (outcome, report) = rig.call(&Hooks {
        device: Some(device),
        ..Hooks::default()
    });
    assert_eq!(outcome.unwrap(), Outcome::Done);
    assert_eq!(report.exit(true), 3);
    assert_eq!(report.untouched[Skip::Device.label()], 1);
    assert_eq!(rig.bytes(FIRST), old);
}

#[test]
fn rename_exdev_keeps_the_original_and_restores_its_row() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    let bytes = rig.bytes(FIRST);
    let row = rig.row(FIRST);
    let (outcome, report) = rig.call(&Hooks {
        rename_error: Some(libc::EXDEV),
        ..Hooks::default()
    });
    assert_eq!(outcome.unwrap(), Outcome::Done);
    assert_eq!(report.exit(true), 1);
    assert_eq!(report.untouched[Skip::Kept.label()], 1);
    assert_eq!(rig.row(FIRST), row);
    assert_eq!(rig.bytes(FIRST), bytes);
    rig.clean();
}

#[test]
fn plan_skips_pending_seal_without_touching_its_part_or_original() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    let file = rig.paths.original(FIRST);
    let part = crate::mirror::append_name(&file, ".part");
    fs::write(&part, b"staged seal").unwrap();
    let old = rig.bytes(FIRST);
    let report = rig.apply();
    assert_eq!(report.exit(true), 3);
    assert_eq!(report.untouched[Skip::Seal.label()], 1);
    assert_eq!(rig.bytes(FIRST), old);
    assert_eq!(fs::read(part).unwrap(), b"staged seal");
}

#[test]
fn pending_run_refuses_different_database_in_same_directory_then_resumes() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Committed);
    let other = rig.data.join("other.db");
    drop(Storage::open(&other).unwrap());
    let before = tree(&rig.data);
    let mut report = Report::default();
    let error = apply(&rig.paths, &other, &mut report, &Hooks::default())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("belongs to") && error.contains("other.db"),
        "{error}"
    );
    assert_eq!(tree(&rig.data), before);
    assert_eq!(rig.apply().resumed, 2);
    rig.complete(FIRST, &text("first", &marker_text()));
    rig.complete(SECOND, &text("second", &marker_text()));
    rig.clean();
}

#[test]
fn unexpected_nonempty_meta_id_preserves_marker_and_journal() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Committed);
    rig.storage.set_meta(META, "different-run").unwrap();
    let before = tree(&rig.paths.root);
    let rows = rig.storage.mirror_rows().unwrap();
    let (outcome, _) = rig.call(&Hooks::default());
    assert!(outcome.unwrap_err().to_string().contains("ID differs"));
    assert_eq!(tree(&rig.paths.root), before);
    assert_eq!(rig.storage.mirror_rows().unwrap(), rows);
    assert_eq!(
        rig.storage.get_meta(META).unwrap().as_deref(),
        Some("different-run")
    );
}

#[test]
fn both_purge_paths_refuse_during_pending_and_only_yes_deletes_old_copies() {
    let rig = Rig::new();
    rig.two();
    rig.stop(Step::Renamed(1));
    let before = tree(&rig.paths.root);
    assert_eq!(purge_old(&rig.paths, &rig.database, false).unwrap(), 0);
    assert!(purge_old(&rig.paths, &rig.database, true)
        .unwrap_err()
        .to_string()
        .contains(PENDING_MESSAGE));
    assert!(rig
        .mirror()
        .purge(true)
        .unwrap_err()
        .to_string()
        .contains(PENDING_MESSAGE));
    assert_eq!(tree(&rig.paths.root), before);
    assert_eq!(rig.apply().resumed, 2);
    let before = tree(&rig.paths.transcripts);
    let folders = files::backups(&rig.paths.root).unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(purge_old(&rig.paths, &rig.database, false).unwrap(), 0);
    assert_eq!(files::backups(&rig.paths.root).unwrap(), folders);
    assert_eq!(purge_old(&rig.paths, &rig.database, true).unwrap(), 0);
    assert!(files::backups(&rig.paths.root).unwrap().is_empty());
    assert_eq!(tree(&rig.paths.transcripts), before);
}

#[test]
fn sync_after_apply_is_a_noop_then_appends_exactly_one_source_line() {
    let rig = Rig::new();
    rig.seed(FIRST, &text("first", &payload()));
    assert_eq!(rig.apply().exit(true), 0);
    let state = rig.row(FIRST);
    let bytes = rig.bytes(FIRST);
    assert_eq!(rig.mirror().sync_pass(None).synced, 0);
    assert_eq!(rig.row(FIRST), state);
    assert_eq!(rig.bytes(FIRST), bytes);
    let line = b"appended line\n";
    fs::OpenOptions::new()
        .append(true)
        .open(rig.projects.join(FIRST))
        .unwrap()
        .write_all(line)
        .unwrap();
    let stats = rig.mirror().sync_pass(None);
    assert_eq!((stats.synced, stats.source_bytes), (1, line.len() as u64));
    let mut expected = text("first", &marker_text());
    expected.extend_from_slice(line);
    assert_eq!(checked_text(&rig.paths.original(FIRST)), expected);
    assert_eq!(
        rig.row(FIRST).source_bytes,
        state.source_bytes + line.len() as u64
    );
}

#[test]
fn interrupted_purge_with_closed_cleanup_leftovers_allows_either_retry() {
    for apply_first in [false, true] {
        let rig = Rig::new();
        rig.two();
        rig.stop(Step::Cleanup(PENDING));
        let hooks = Hooks {
            stop: Some(Step::PurgeUnlink),
            ..Hooks::default()
        };
        let err = purge_with_hooks(&rig.paths, &rig.database, true, &hooks).unwrap_err();
        assert!(err.to_string().contains("PurgeUnlink"));
        if apply_first {
            assert_eq!(rig.apply().exit(true), 0);
        }
        assert_eq!(purge_old(&rig.paths, &rig.database, true).unwrap(), 0);
        assert_eq!(rig.apply().exit(true), 0);
        rig.clean();
    }
}

#[test]
fn normal_seal_streams_two_frames_with_a_line_above_the_strip_cap() {
    // Isolate the process high-water mark from other tests and their allocators.
    const CHILD: &str = "CSR_TEST_MEASURE_SEAL";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "mirror::strip::tests::normal_seal_streams_two_frames_with_a_line_above_the_strip_cap", "--nocapture"])
            .env(CHILD, "1").output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("seal peak growth"));
        return;
    }
    fn peak() -> u64 {
        let mut usage = std::mem::MaybeUninit::uninit();
        // SAFETY: getrusage initializes usage on success, and we check its return.
        unsafe {
            assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
            let peak = usage.assume_init().ru_maxrss as u64;
            if cfg!(target_os = "macos") {
                peak
            } else {
                peak * 1024
            }
        }
    }
    let rig = Rig::new();
    rig.seed(FIRST, b"seed\n");
    fs::remove_file(rig.projects.join(FIRST)).unwrap();
    let path = rig.paths.original(FIRST);
    let chunk = [b'x'; 64 * 1024];
    let repeats = crate::mirror::BATCH_MAX_BYTES / chunk.len() / 2 + 1;
    let mut file = File::create(&path).unwrap();
    let mut hash = blake3::Hasher::new();
    for _ in 0..2 {
        let mut encoder = zstd::stream::write::Encoder::new(&mut file, ZSTD_LEVEL).unwrap();
        for _ in 0..repeats {
            encoder.write_all(&chunk).unwrap();
            hash.update(&chunk);
        }
        encoder.finish().unwrap();
    }
    file.sync_all().unwrap();
    drop(file);
    let mut row = rig.row(FIRST);
    row.zst_bytes = fs::metadata(&path).unwrap().len();
    row.frames = 2;
    rig.storage.mirror_upsert(&row).unwrap();
    assert_eq!(frame_boundaries(&path).unwrap().len(), 3);
    let baseline = peak();
    assert!(rig.mirror().seal_file(FIRST).unwrap());
    let growth = peak().saturating_sub(baseline);
    println!("seal peak growth {growth} bytes");
    assert!(
        growth < 32 << 20,
        "whole-line buffering: peak grew {growth} bytes"
    );
    assert_eq!(frame_boundaries(&path).unwrap().len(), 2);
    let (mut reader, failure) = open_transcript_checked(&path).unwrap();
    let mut actual = blake3::Hasher::new();
    actual.update_reader(&mut reader).unwrap();
    assert!(failure.lock().unwrap().is_none());
    assert_eq!(actual.finalize(), hash.finalize());
}

#[path = "mirror_strip_crash_tests.rs"]
mod crash;
