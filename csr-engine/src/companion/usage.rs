//! The session's usage figures, kept for the pane's masthead.
//!
//! Claude Code fires `session.measure` with the context fill, the rate-limit windows and the cost;
//! the relay forwards it as the hook key `measure`. This handler writes the figures to
//! `<keep>/usage/<sid>.json`, and `sources::kept_status` reads them back. The mod's own field names
//! are kept, and only the fields the event carries.

use super::{
    app::state::dreaming_switched_off,
    paths::{valid_id, Paths},
    private,
    relay::dispatch::{handler, Ctx, Handler, Reply},
};
use anyhow::{bail, Result};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// The folder under the pane's keep where the usage files live.
pub const FOLDER: &str = "usage";

/// The fields of a `session.measure` event that the masthead reads.
const KEPT: [&str; 5] = ["context", "rateLimits", "cost", "dreamsStopped", "model"];

/// The event with `dreamsStopped: true` added while `CSR_NO_DREAMING` is set where Claude Code
/// runs. The terminal pane is another process and cannot see that variable, so the usage file
/// carries it. Unset, the event is left as it came.
async fn flagged(cx: &Ctx, mut event: Value) -> Value {
    if dreaming_switched_off(cx).await {
        if let Some(fields) = event.as_object_mut() {
            fields.insert("dreamsStopped".into(), json!(true));
        }
    }
    event
}

/// How long a `session.model` question may take before the figures are written without it.
const MODEL_ASK: std::time::Duration = std::time::Duration::from_secs(2);

/// The event with `model: { id }` added: `session.measure` itself carries no model, so the host
/// is asked for the one the session runs now, on every measurement, and a `/model` switch shows
/// by the next one. An event that has a model keeps it. A host that does not answer, or answers
/// with no model, leaves the event as it came and the figures are still written.
async fn with_model(cx: &Ctx, mut event: Value) -> Value {
    if event.get("model").is_some_and(|m| !m.is_null()) {
        return event;
    }
    let asked = tokio::time::timeout(MODEL_ASK, cx.host.call("session.model", vec![])).await;
    let Ok(Ok(said)) = asked else {
        return event;
    };
    let id = said
        .as_str()
        .or_else(|| said["id"].as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.len() <= 96);
    if let (Some(id), Some(fields)) = (id, event.as_object_mut()) {
        fields.insert("model".into(), json!({ "id": id }));
    }
    event
}

/// The `measure` handler: it writes under the real keep, found from `HOME` when the event comes.
pub fn measure() -> Handler {
    handler(|cx, e| async move {
        let e = with_model(&cx, flagged(&cx, e).await).await;
        write(&Paths::from_env().keep, &cx.sid, &e, cx.clock.now() / 1000.)?;
        Ok(Reply::none())
    })
}

/// The same handler writing under `keep`, for a test that must not touch the real home.
pub fn measure_in(keep: PathBuf) -> Handler {
    handler(move |cx, e| {
        let keep = keep.clone();
        async move {
            let e = with_model(&cx, flagged(&cx, e).await).await;
            write(&keep, &cx.sid, &e, cx.clock.now() / 1000.)?;
            Ok(Reply::none())
        }
    })
}

/// What one measurement keeps: the time, and each of `KEPT` that the event has.
pub fn kept(event: &Value, at: f64) -> Value {
    let mut out = Map::new();
    out.insert("at".into(), json!(at));
    for name in KEPT {
        if let Some(value) = event.get(name).filter(|v| !v.is_null()) {
            out.insert(name.into(), value.clone());
        }
    }
    Value::Object(out)
}

/// Write `<keep>/usage/<sid>.json`: private, atomic, and refusing a link anywhere in the path.
pub fn write(keep: &Path, sid: &str, event: &Value, at: f64) -> Result<()> {
    if !valid_id(sid) {
        bail!("usage: refusing a conversation id that is not a plain name");
    }
    let path = keep.join(FOLDER).join(format!("{sid}.json"));
    let body = kept(event, at);
    private::write_atomic(&path, &body.to_string(), keep)?;
    // The window readings also join the history the reset forecast reads.
    super::forecast::record(
        keep,
        at,
        &super::sources::usage_fields(&body)["rate_limits"],
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The body Claude Code 2.1.303 sent for `session.measure` (WP0).
    pub fn wp0_body() -> Value {
        json!({
            "changed": ["context", "rateLimits", "cost"],
            "context": { "percent": 3, "tokens": 34581, "window": 1000000 },
            "cost": { "usd": 0.00381693 },
            "rateLimits": [
                { "kind": "five_hour", "percentUsed": 11, "resetsAt": "2026-10-19T19:00:00.000Z" },
                { "kind": "seven_day", "percentUsed": 25, "resetsAt": "2026-10-25T14:00:00.000Z" }
            ]
        })
    }

    fn read(keep: &Path, sid: &str) -> Value {
        let bytes = std::fs::read(keep.join(FOLDER).join(format!("{sid}.json"))).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn test_a_measure_event_writes_its_figures_under_the_mods_own_names() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        write(&keep, "sess-1", &wp0_body(), 1792000000.5).unwrap();
        let got = read(&keep, "sess-1");
        assert_eq!(got["at"], 1792000000.5);
        assert_eq!(got["context"]["tokens"], 34581);
        assert_eq!(got["context"]["window"], 1000000);
        assert_eq!(got["cost"]["usd"], 0.00381693);
        assert_eq!(got["rateLimits"][1]["kind"], "seven_day");
        assert_eq!(got["rateLimits"][1]["resetsAt"], "2026-10-25T14:00:00.000Z");
        assert!(got.get("changed").is_none());
    }

    #[test]
    fn test_each_measure_adds_its_window_readings_to_the_history() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        let lines = |keep: &Path| -> Vec<Value> {
            std::fs::read_to_string(keep.join(crate::companion::forecast::FILE))
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        };
        write(&keep, "sess-1", &wp0_body(), 1792000000.5).unwrap();
        let got = lines(&keep);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0]["kind"], "five_hour");
        assert_eq!(got[0]["used"], 11.);
        assert_eq!(got[0]["at"], 1792000000.5);
        assert_eq!(got[1]["kind"], "seven_day");
        assert_eq!(got[1]["used"], 25.);
        assert_eq!(got[1]["resets"], 1792936800.);
        // The same figures a moment later are not a new reading; a moved one is.
        write(&keep, "sess-2", &wp0_body(), 1792000030.).unwrap();
        assert_eq!(lines(&keep).len(), 2);
        let mut moved = wp0_body();
        moved["rateLimits"][0]["percentUsed"] = json!(12);
        write(&keep, "sess-1", &moved, 1792000060.).unwrap();
        assert_eq!(lines(&keep).len(), 3);
    }

    #[test]
    fn test_only_the_fields_the_event_has_are_kept() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        let event = json!({ "changed": ["context"], "context": { "window": 200000 } });
        write(&keep, "s", &event, 5.).unwrap();
        let got = read(&keep, "s");
        assert_eq!(got, json!({ "at": 5., "context": { "window": 200000 } }));
        let empty = json!({ "changed": ["rateLimits"], "rateLimits": [], "cost": null });
        write(&keep, "s", &empty, 6.).unwrap();
        assert_eq!(read(&keep, "s"), json!({ "at": 6., "rateLimits": [] }));
    }

    #[test]
    fn test_a_bad_session_id_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        for sid in ["", "../x", "a/b", "a b", "a.json"] {
            assert!(write(&keep, sid, &wp0_body(), 1.).is_err(), "{sid:?}");
        }
        assert!(!keep.exists());
    }

    #[test]
    fn test_a_linked_usage_folder_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        let elsewhere = d.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::create_dir_all(&keep).unwrap();
        std::os::unix::fs::symlink(&elsewhere, keep.join(FOLDER)).unwrap();
        assert!(write(&keep, "s", &wp0_body(), 1.).is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn test_a_linked_usage_file_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        let target = d.path().join("target.json");
        std::fs::write(&target, "mine").unwrap();
        std::fs::create_dir_all(keep.join(FOLDER)).unwrap();
        std::os::unix::fs::symlink(&target, keep.join(FOLDER).join("s.json")).unwrap();
        assert!(write(&keep, "s", &wp0_body(), 1.).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "mine");
    }

    #[test]
    fn test_the_file_is_private_and_so_is_its_folder() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        write(&keep, "s", &wp0_body(), 1.).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&keep.join(FOLDER).join("s.json")), 0o600);
        assert_eq!(mode(&keep.join(FOLDER)), 0o700);
        assert_eq!(mode(&keep), 0o700);
    }

    #[tokio::test]
    async fn test_the_handler_writes_for_its_session_and_replies_with_nothing() {
        use crate::companion::relay::{
            dispatch::{Ctx, Log},
            host::fake::{FakeClock, FakeHost, World},
            session::Sessions,
        };
        use std::sync::Arc;
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        let clock = FakeClock::new(1_792_000_000_500.);
        let cx = Ctx {
            host: Arc::new(FakeHost::new(World::default())),
            session: Sessions::default().touch("sess-h", "/repo", 0.).0,
            store: Arc::new(crate::companion::store::Store::at(d.path().join("s.db"))),
            clock: clock.clone(),
            log: Arc::new(Log::default()),
            sid: "sess-h".into(),
            cwd: "/repo".into(),
            id: String::new(),
            left: None,
            respawn: false,
            pid: 1,
            events: 1,
            timers: crate::companion::relay::timers::fake::FakeTimers::new(clock),
            module: Arc::default(),
        };
        let reply = measure_in(keep.clone())(cx, wp0_body()).await.unwrap();
        assert!(reply.answer.is_none() && reply.next.is_none() && reply.tree.is_none());
        let got = read(&keep, "sess-h");
        assert_eq!(got["at"], 1792000000.5);
        assert_eq!(got["context"]["percent"], 3);
    }

    fn ctx_for(host: crate::companion::relay::host::fake::FakeHost, sid: &str) -> Ctx {
        use crate::companion::relay::{
            dispatch::Log, host::fake::FakeClock, session::Sessions, timers::fake::FakeTimers,
        };
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let clock = FakeClock::new(1_792_000_000_500.);
        Ctx {
            host: Arc::new(host),
            session: Sessions::default().touch(sid, "/repo", 0.).0,
            store: Arc::new(crate::companion::store::Store::at(dir.path().join("s.db"))),
            clock: clock.clone(),
            log: Arc::new(Log::default()),
            sid: sid.into(),
            cwd: "/repo".into(),
            id: String::new(),
            left: None,
            respawn: false,
            pid: 1,
            events: 1,
            timers: FakeTimers::new(clock),
            module: Arc::default(),
        }
    }

    fn scripted(
        answers: Vec<Result<Value, String>>,
    ) -> crate::companion::relay::host::fake::FakeHost {
        use crate::companion::relay::host::fake::{FakeHost, World};
        let mut world = World::default();
        world.script.insert("session.model".into(), answers.into());
        FakeHost::new(world)
    }

    #[tokio::test]
    async fn test_a_measure_keeps_the_model_the_host_says_the_session_runs_now() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        let host = scripted(vec![
            Ok(json!("claude-fable-5-2")),
            Ok(json!("claude-opus-5-5")),
        ]);
        for want in ["claude-fable-5-2", "claude-opus-5-5"] {
            measure_in(keep.clone())(ctx_for(host.clone(), "sess-m"), wp0_body())
                .await
                .unwrap();
            let got = read(&keep, "sess-m");
            assert_eq!(got["model"]["id"], want);
            assert_eq!(got["context"]["percent"], 3);
        }
        // What the pane and the bridge read back is the same id.
        assert_eq!(
            crate::bridge::lead::current_claude_model(&keep, "sess-m").as_deref(),
            Some("claude-opus-5-5")
        );
    }

    #[tokio::test]
    async fn test_a_measure_still_writes_when_the_host_has_no_model() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        for answer in [
            Err("no session".to_string()),
            Ok(Value::Null),
            Ok(json!("")),
        ] {
            let host = scripted(vec![answer]);
            measure_in(keep.clone())(ctx_for(host, "sess-n"), wp0_body())
                .await
                .unwrap();
            let got = read(&keep, "sess-n");
            assert!(got.get("model").is_none(), "{got}");
            assert_eq!(got["cost"]["usd"], 0.00381693);
        }
    }

    #[tokio::test]
    async fn test_an_event_that_carries_a_model_keeps_it_and_asks_no_one() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        let host = scripted(vec![Ok(json!("claude-fable-5-2"))]);
        let mut body = wp0_body();
        body["model"] = json!({ "id": "claude-sonnet-5-5", "display_name": "Sonnet" });
        measure_in(keep.clone())(ctx_for(host.clone(), "sess-k"), body)
            .await
            .unwrap();
        assert_eq!(read(&keep, "sess-k")["model"]["id"], "claude-sonnet-5-5");
        assert!(host.calls().iter().all(|(m, _)| m != "session.model"));
        // The same holds for a plain write: `model.id` is one of the fields kept.
        write(
            &keep,
            "sess-w",
            &json!({ "model": { "id": "claude-opus-5-5" } }),
            1.,
        )
        .unwrap();
        assert_eq!(read(&keep, "sess-w")["model"]["id"], "claude-opus-5-5");
    }

    #[test]
    fn test_a_later_measure_replaces_the_earlier_one_and_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("csr-companion");
        write(&keep, "s", &wp0_body(), 1.).unwrap();
        write(&keep, "s", &json!({ "cost": { "usd": 2.0 } }), 2.).unwrap();
        assert_eq!(
            read(&keep, "s"),
            json!({ "at": 2., "cost": { "usd": 2.0 } })
        );
        let names: Vec<_> = std::fs::read_dir(keep.join(FOLDER))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["s.json".to_string()]);
    }
}
