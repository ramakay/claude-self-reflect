//! NEWSESSION1 safety tests that only the public surface and the built binary can prove (design
//! section 6 and Appendix B: T11's old-binary half and T13). Owner: worker T.
//!
//! - `CSR_NO_BRIDGE=1`: the Codex and agy prompt hooks print exactly what they printed before
//!   this change (nothing for Codex, `{}` for agy), with an addressed item pending that would
//!   otherwise be delivered; the item stays pending. The Claude prompt hook goes through the hook
//!   daemon transport and is covered in-process by `bridge::brief_tests` (kill switch).
//! - T11, old-binary half: the 47b89699 binary's `bridge ps` and `status` exit 0 on a database that
//!   has `bridge_presence`. Needs that binary: run with `CSR_OLD_ENGINE=<path> cargo nextest run
//!   --run-ignored only -E 'test(old_binary)'` on the Studio.
use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, Mode, PublishRequest},
};
use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    room: String,
    db: BridgeStore,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let repo = home.join("repo");
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let keep = home.join(".claude-self-reflect/csr-companion");
        scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let (room, _) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        Self {
            _tmp: tmp,
            home,
            repo,
            keep,
            room,
            db,
        }
    }

    fn origin(&self, provider: Provider, session: &str) -> Origin {
        Origin {
            provider,
            session: session.into(),
            worktree: self.repo.to_string_lossy().into_owned(),
        }
    }

    /// `to` is enrolled and has one addressed ask waiting from a Claude peer.
    fn addressed_ask(&self, to: &Origin) {
        let peer = self.origin(Provider::Claude, "peer-claude");
        let now = store::now_secs();
        store::explicit_join(&self.db, &self.room, &peer, None, now).unwrap();
        store::explicit_join(&self.db, &self.room, to, None, now).unwrap();
        self.db
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: peer,
                    kind: ItemKind::Ask,
                    summary: "PENDINGASK please look at the export".into(),
                    data: serde_json::json!({}),
                    to: Some(to.session.clone()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: format!("ask:{}", to.session),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                },
                Some(&self.keep),
            )
            .unwrap();
        assert!(self.db.has_pending_addressed(&to.session, now).unwrap());
    }
}

#[test]
#[ignore = "needs CSR_OLD_ENGINE=<the 47b89699 binary> (Studio); run with --run-ignored only"]
fn old_binary_reads_a_database_that_has_bridge_presence() {
    let old = std::env::var_os("CSR_OLD_ENGINE")
        .expect("set CSR_OLD_ENGINE to the 47b89699 csr-engine binary");
    let f = Fixture::new();
    let lead = f.origin(Provider::Claude, "lead-claude");
    let me = f.origin(Provider::Codex, "codex-me");
    f.addressed_ask(&me);
    let now = store::now_secs();
    f.db.note_presence(&lead.session, Mode::Interactive, true, now)
        .unwrap();
    f.db.note_presence(&me.session, Mode::Headless, false, now)
        .unwrap();
    f.db.mark_briefed(&me.session, now).unwrap();
    let tables: i64 = rusqlite::Connection::open(store::default_path(&f.keep))
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'bridge_presence'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 1, "control: the table is in the database");
    for args in [
        ["companion", "bridge", "ps"],
        ["companion", "bridge", "status"],
    ] {
        let out = Command::new(&old)
            .args(args)
            .current_dir(&f.repo)
            .env("HOME", &f.home)
            .env_remove("CSR_NO_BRIDGE")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
}
