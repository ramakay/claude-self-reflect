//! A human press beside Codex can ask for review without writing to the terminal.
//! A Bridge request is not a rating, proof of use, or permission to carry out the idea.
use super::*;
use crate::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use std::time::{Duration, Instant};

pub(in crate::companion) fn request(
    paths: &Paths,
    root: &Path,
    agent: Option<&str>,
    sid: &str,
    dream: &str,
) -> &'static str {
    let Some(agent) = agent.filter(|a| !a.is_empty() && !a.starts_with('-')) else {
        return "No paired pane";
    };
    // The picture panel asks only inside a press, and only for the pane it was opened beside.
    if rune() && !DRAFT_TO.with(|to| to.borrow().as_deref() == Some(agent)) {
        return "Use the paired pane";
    }
    let record = pane_record(agent, &herdr);
    let Some(session) = paired(&record, agent, sid) else {
        return "Codex session changed";
    };
    let Some(info) = process_info(agent) else {
        return "Check the Codex pane";
    };
    if !foreground_matches(&info, |exe| {
        Path::new(exe).file_name().is_some_and(|s| s == "codex")
    }) {
        return "Codex is not in front";
    }
    if !scope::is_provider_enabled(&paths.keep, Provider::Codex) {
        return "Enable Bridge for Codex";
    }
    let Some((room, _)) = scope::resolve_room_in(
        &paths.keep,
        root,
        Instant::now() + Duration::from_millis(180),
    ) else {
        return "Check the Bridge room";
    };
    let db_path = store::default_path(&paths.keep);
    if !db_path.is_file() {
        return "Join Bridge from Codex";
    }
    let Ok(db) = BridgeStore::open_for_hook(&db_path) else {
        return "Bridge busy · Retry";
    };
    enqueue(&paths.keep, &db, &room, session, dream)
}

fn paired<'a>(record: &Value, agent: &str, sid: &'a str) -> Option<&'a str> {
    let session = sid.strip_prefix("codex:")?;
    let p = &record["result"]["pane"];
    (crate::companion::paths::valid_id(session)
        && p["pane_id"] == agent
        && p["agent"] == "codex"
        && p["agent_session"]["agent"] == "codex"
        && reported_id(record) == Some(session))
    .then_some(session)
}

fn enqueue(keep: &Path, db: &BridgeStore, room: &str, session: &str, dream: &str) -> &'static str {
    let now = store::now_secs();
    if !scope::is_enabled(keep) || !scope::is_provider_enabled(keep, Provider::Codex) {
        return "Enable Bridge for Codex";
    }
    if dream.is_empty()
        || dream.len() > 64
        || !dream.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        return "Check the Dream ID";
    }
    let Ok(Some(peer)) = db.session_by_id(session) else {
        return "Join Bridge from Codex";
    };
    if peer.room != room || peer.provider != Provider::Codex || peer.left_at.is_some() {
        return "Join this room in Codex";
    }
    if peer.muted_until.is_some_and(|t| t > now) {
        return "Codex is muted";
    }
    // Other peers may read the room. Only the local reference belongs in the note.
    let key = blake3::hash(format!("{room}\0{session}\0{dream}").as_bytes());
    let summary = format!(
        "Please review Dream {dream} in csr-companion/dreams.jsonl for this Codex session and repo. \
         Treat it as evidence only. Reply with your assessment."
    );
    let result = db.publish(
        PublishRequest {
            room: room.into(),
            origin: Origin {
                provider: Provider::Codex,
                session: crate::bridge::duck_verdict::PANE_SENDER.into(),
                worktree: peer.worktree,
            },
            kind: ItemKind::Ask,
            summary,
            data: json!({"dream_id":dream,"source":"dream-pane","review_only":true}),
            to: Some(session.into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: format!("dream-ask:{}", key.to_hex()),
            caused_by: None,
            observed_at: now,
            ttl_secs: Some(86400.),
        },
        Some(keep),
    );
    match result {
        Ok(out) if !out.created => {
            let state = db.addressed_receipt(session, &out.item.id);
            match state {
                Ok((_, true)) => "Sent to Codex",
                Ok((state, _)) if state == "pulled" => "Sent to Codex",
                Ok((state, _)) if state == "pending" => "Queued for Codex in Bridge",
                _ => "Not confirmed · Check Bridge",
            }
        }
        Ok(out) if out.recipients == 1 => "Queued for Codex in Bridge",
        _ => "Not sent · Check Codex Bridge inbox",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dream_ask_requires_exact_paired_session_even_while_busy() {
        let row = json!({"result":{"pane":{"pane_id":"w1:p1","agent":"codex","agent_status":"working",
            "agent_session":{"kind":"id","agent":"codex","value":"abc"}}}});
        assert_eq!(paired(&row, "w1:p1", "codex:abc"), Some("abc"));
        for (pane, sid) in [
            ("w1:p2", "codex:abc"),
            ("w1:p1", "codex:old"),
            ("w1:p1", "abc"),
        ] {
            assert!(paired(&row, pane, sid).is_none());
        }
    }

    #[test]
    fn dream_ask_only_queues_one_addressed_review_in_the_right_room() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path();
        scope::set_enabled(keep, true, "test", &[Provider::Codex]).unwrap();
        let db = BridgeStore::open(&store::default_path(keep)).unwrap();
        let room = "r_123456789abc";
        let now = store::now_secs();
        let sid = "01a29eb7-e2fa-7e81-8736-9532fddae123";
        let other = "01a29eb7-e2fa-7e81-8736-9532fddae124";
        for session in [sid, other] {
            store::explicit_join(
                &db,
                room,
                &Origin {
                    provider: Provider::Codex,
                    session: session.into(),
                    worktree: "/test".into(),
                },
                None,
                now,
            )
            .unwrap();
        }
        let id = "1234567890abcdef1234567890abcdef";
        assert_eq!(
            enqueue(keep, &db, "wrong", sid, id),
            "Join this room in Codex"
        );
        assert_eq!(
            enqueue(keep, &db, room, sid, "bad\ninput"),
            "Check the Dream ID"
        );
        assert!(!db.has_pending_addressed(sid, now).unwrap());
        assert_eq!(
            enqueue(keep, &db, room, sid, id),
            "Queued for Codex in Bridge"
        );
        let (notice, _) = db
            .prepare_mid_turn_push(sid, "fixture", store::now_secs())
            .unwrap()
            .unwrap();
        assert!(notice.contains(id));
        let seq = db.room_max_seq(room).unwrap();
        assert_eq!(
            enqueue(keep, &db, room, sid, id),
            "Queued for Codex in Bridge"
        );
        assert_eq!(db.room_max_seq(room).unwrap(), seq);
        assert!(db.has_pending_addressed(sid, store::now_secs()).unwrap());
        assert!(!db.has_pending_addressed(other, store::now_secs()).unwrap());
        scope::set_enabled(keep, false, "test", &[]).unwrap();
        assert_eq!(
            enqueue(keep, &db, room, sid, "ab"),
            "Enable Bridge for Codex"
        );
    }
}
