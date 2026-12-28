use super::*;
use crate::bridge::{
    item::{ItemKind, Origin, Trust},
    scope,
    store::{explicit_join, PublishRequest},
};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

#[cfg(unix)]
#[test]
fn lsof_output_must_name_the_enrolled_pid_uid_and_open_descriptor() {
    assert!(reports_open_file(b"p42\nu501\nf9\n", 42, 501));
    assert!(!reports_open_file(b"p42\nu502\nf9\n", 42, 501));
    assert!(!reports_open_file(b"p43\nu501\nf9\n", 42, 501));
    assert!(!reports_open_file(b"p42\nu501\n", 42, 501));
    assert!(!reports_open_file(b"p42\nu501\nfcwd\n", 42, 501));
    assert!(!reports_open_file(b"p42\nu501\nf9\np43\n", 42, 501));
}

struct WriterProbe {
    calls: Cell<usize>,
    open: bool,
}

impl Herdr for WriterProbe {
    fn env(&self, _: &str) -> Option<String> {
        None
    }

    fn sockets(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn run(&self, _: &Path, _: &[&str]) -> Option<String> {
        panic!("no Herdr sockets");
    }

    fn codex_writer_is_open(&self, _: &SessionRecord, _: Instant) -> bool {
        self.calls.set(self.calls.get() + 1);
        self.open
    }
}

#[test]
fn open_writer_diagnosis_leaves_review_and_answer_in_the_bridge() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path();
    scope::set_enabled(keep, true, "test", &[Provider::Codex]).unwrap();
    let db = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let room = "r_5a11d1a9c0de";
    let session = uuid::Uuid::new_v4().to_string();
    let origin = |provider, session: &str| Origin {
        provider,
        session: session.into(),
        worktree: keep.to_string_lossy().into_owned(),
    };
    let proc = scope::proc_info(std::process::id()).unwrap();
    explicit_join(
        &db,
        room,
        &origin(Provider::Codex, &session),
        Some((proc.pid, proc.started_at_us)),
        100.,
    )
    .unwrap();

    let publish = |event_key: &str| {
        db.publish(
            PublishRequest {
                room: room.into(),
                origin: origin(Provider::Claude, "sender"),
                kind: ItemKind::Ask,
                summary: "Please review".into(),
                data: serde_json::json!({}),
                to: Some(session.clone()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: event_key.into(),
                caused_by: None,
                observed_at: 102.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap()
    };
    let no_writer = WriterProbe {
        calls: Cell::new(0),
        open: false,
    };
    let open_writer = WriterProbe {
        calls: Cell::new(0),
        open: true,
    };

    let sent = publish("ask-unverified-writer");
    assert_eq!(
        super::super::wake_addressed(keep, &db, &sent, &no_writer, 103.),
        "no_verified_target",
    );
    assert_eq!(no_writer.calls.get(), 1);

    let sent = publish("ask-open-writer");
    assert_eq!(
        super::super::wake_addressed(keep, &db, &sent, &open_writer, 103.),
        PULL_IN_OWNER_APP,
    );
    assert_eq!(open_writer.calls.get(), 1);
    assert_eq!(
        super::super::wake_addressed(keep, &db, &publish("ask-open-writer"), &open_writer, 104.),
        "already_published",
    );
    assert_eq!(open_writer.calls.get(), 1);
    let (state, prompts) = db
        .with_conn(|conn| {
            let state = conn.query_row(
                "SELECT state FROM bridge_inbox WHERE item_id = ?1 AND recipient = ?2",
                rusqlite::params![sent.item.id, session],
                |row| row.get::<_, String>(0),
            )?;
            let prompts = conn.query_row("SELECT COUNT(*) FROM bridge_herdr_wakes", [], |row| {
                row.get::<_, u32>(0)
            })?;
            Ok((state, prompts))
        })
        .unwrap();
    assert_eq!(state, "pending");
    assert_eq!(prompts, 0);
}
