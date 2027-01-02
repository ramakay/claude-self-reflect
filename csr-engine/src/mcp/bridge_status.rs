//! Read-only, caller-bound status for the CSR live Bridge.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{tool_result, CsrServer};
use crate::bridge::scope::{self, BindResult, BoundCaller};
use crate::bridge::store::{self, BridgeStore};

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BridgeStatusParams {}

#[tool_router(router = bridge_status_tool_router, vis = "pub(super)")]
impl CsrServer {
    #[tool(
        name = "csr_bridge_status",
        description = "Read a sanitized status snapshot for the caller's bound Bridge room: team, lead, pending counts, cached meter values and their source ages. The room is derived from the verified caller; this tool accepts no room or path and performs no refresh or write.",
        annotations(
            title = "Bridge Status",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn bridge_status(
        &self,
        _params: Parameters<BridgeStatusParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let keep = self.bridge_keep_dir();
        if !scope::is_enabled(&keep) {
            return tool_result(Ok(unavailable().to_string()));
        }
        let db = match BridgeStore::open_read_only(&store::default_path(&keep)) {
            Ok(db) => db,
            Err(_) => return tool_result(Ok(unavailable().to_string())),
        };
        let caller = match self.bridge_test_chain.as_deref() {
            Some(chain) => scope::lookup_mcp_with(&db, chain, None, None, None, store::now_secs()),
            None => scope::lookup_mcp(&db),
        };
        let BindResult::Bound(caller) = caller else {
            return tool_result(Ok(unavailable().to_string()));
        };
        tool_result(Ok(status_snapshot(&keep, &db, &caller)?.to_string()))
    }
}

fn unavailable() -> Value {
    json!({"schema": 1, "state": "unavailable"})
}

fn status_snapshot(
    keep: &std::path::Path,
    db: &BridgeStore,
    caller: &BoundCaller,
) -> Result<Value, rmcp::ErrorData> {
    let now = store::now_secs();
    let viewer = crate::bridge::team::Viewer {
        session: &caller.origin.session,
        provider: Some(caller.origin.provider),
        ..Default::default()
    };
    let team = crate::bridge::team::roster_cached(keep, db, &caller.room, viewer, now)
        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?
        .into_iter()
        .map(|member| {
            json!({
                "name": member.name,
                "provider": member.provider,
                "role": member.role,
                "state": member.state,
                "context_percent": member.ctx_percent,
            })
        })
        .collect::<Vec<_>>();
    let lead = team.iter().find(|member| member["role"] == "lead").cloned();
    let pending = db
        .pending_for_recipient(&caller.room, &caller.origin.session, now)
        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
    let meters = crate::bridge::capacity::read(None, keep, now);
    Ok(json!({
        "schema": 1,
        "state": "available",
        "room": caller.room,
        "team": team,
        "lead": lead,
        "pending": { "for_caller": pending },
        "meters": {
            "claude_weekly_percent_left": meters.plan.left,
            "codex_weekly_percent_left": meters.codex.left,
            "agy_claude_gpt_weekly_percent_left": meters.agy.left,
            "agy_gemini_weekly_percent_left": meters.agy_gemini.left,
            "agy_gemini_five_hour_percent_left": meters.agy_gemini_5h,
            "api_credit_dollars_left": meters.api.left,
            "source_age_seconds": crate::bridge::capacity::cached_source_ages(keep, now),
            "unavailable": {
                "claude": meters.plan.left.is_none(),
                "codex": meters.codex.left.is_none(),
                "agy_claude_gpt": meters.agy.left.is_none(),
                "agy_gemini_weekly": meters.agy_gemini.left.is_none(),
                "agy_gemini_five_hour": meters.agy_gemini_5h.is_none(),
                "api_credit": meters.api.left.is_none(),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::item::{Origin, Provider};

    #[test]
    fn bridge_status_is_bound_sanitized_and_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join(".claude-self-reflect/csr-companion");
        scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        let path = store::default_path(&keep);
        let writable = BridgeStore::open(&path).unwrap();
        drop(writable);
        let before = std::fs::read(&path).unwrap();
        let db = BridgeStore::open_read_only(&path).unwrap();
        let caller = BoundCaller {
            room: "room-bound-by-session".into(),
            origin: Origin {
                provider: Provider::Claude,
                session: "private-session-id".into(),
                worktree: "/private/worktree".into(),
            },
        };

        let snapshot = status_snapshot(&keep, &db, &caller).unwrap();
        assert_eq!(snapshot["schema"], 1);
        assert_eq!(snapshot["state"], "available");
        assert_eq!(snapshot["room"], "room-bound-by-session");
        let team = snapshot["team"].as_array().expect("sanitized team list");
        let expected_fields = ["context_percent", "name", "provider", "role", "state"];
        for member in team {
            let fields = member
                .as_object()
                .expect("sanitized team member")
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            assert_eq!(fields, expected_fields);
        }
        assert_eq!(snapshot["lead"], Value::Null);
        assert!(snapshot["meters"]["unavailable"]["claude"]
            .as_bool()
            .is_some());
        assert!(snapshot["meters"]["source_age_seconds"]["claude_weekly_seconds"].is_null());
        let serialized = snapshot.to_string();
        assert!(!serialized.contains("private-session-id"));
        assert!(!serialized.contains("/private/worktree"));
        drop(db);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "status must not write the database"
        );

        let descriptor = CsrServer::bridge_status_tool_router()
            .list_all()
            .into_iter()
            .find(|tool| tool.name == "csr_bridge_status")
            .unwrap();
        assert_eq!(descriptor.annotations.unwrap().read_only_hint, Some(true));
        assert!(descriptor.description.unwrap().contains("no room or path"));
    }
}
