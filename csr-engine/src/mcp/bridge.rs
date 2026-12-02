//! MCP tools for the CSR live bridge (`csr_bridge_publish`, `csr_bridge_pull`,
//! `csr_bridge_ack`, `csr_bridge_mute`).
//!
//! Mounted in [`CsrServer`] via `#[tool_router(router = bridge_tool_router)]`
//! ONLY when `<keep>/bridge.json` has `"on": true` and `CSR_NO_BRIDGE` is unset.
//! Caller identity is bound dynamically from the verified OS process lineage
//! and client request metadata, outside the tool arguments.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::service::RequestContext;
use rmcp::{tool, tool_router, RoleServer};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::bridge::item::{BodyKind, ItemKind, Trust};
use crate::bridge::scope::{self, BindResult, BoundCaller};
use crate::bridge::store::{self, BridgeStore, PublishRequest, PullOptions};

use super::{tool_result, CsrServer};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BridgePublishParams {
    /// Shared item kind: decision, file_changed, blocker, task, waiting_on, context_state, ask, or answer
    pub kind: String,
    /// Single-line summary (at most 240 UTF-8 bytes; secrets are redacted fail-closed)
    pub summary: String,
    /// Optional structured JSON object payload (default: {}). To address one subagent of a peer, set `to` to that peer's session and `to_agent` here to the subagent id shown as `agent.id` on its items.
    pub data: Option<Value>,
    /// Optional target session id to address a specific peer directly
    pub to: Option<String>,
    /// Optional body text (at most 64 KiB; secrets are redacted fail-closed)
    pub body: Option<String>,
    /// Optional body kind: diff, file, transcript, or tool_output (default: transcript)
    pub body_kind: Option<String>,
    /// Optional parent item id (b1_...) for threading or reply provenance
    pub caused_by: Option<String>,
    /// Optional idempotency key for safe retries
    pub event_key: Option<String>,
    /// Optional time to live in seconds, capped by the kind's retention policy
    pub ttl_secs: Option<f64>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BridgePullParams {
    /// Omit to list recent summaries. Pass an item id to read its metadata and optional body page.
    pub id: Option<String>,
    /// Byte offset for body paging when `id` is set (default: 0)
    pub offset: Option<usize>,
    /// Return items with seq > since_seq (list mode)
    pub since_seq: Option<i64>,
    /// Inclusive lower bound on observed_at, in Unix seconds. Opens historical list mode.
    pub since: Option<f64>,
    /// Exclusive upper bound on observed_at, in Unix seconds. Opens historical list mode.
    pub before: Option<f64>,
    /// Root item id or data.thread value. Opens historical list mode.
    pub thread: Option<String>,
    /// Optional list of item kinds to filter by (list mode)
    pub kinds: Option<Vec<String>>,
    /// Maximum items to return in list mode (default: 20, max: 50)
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BridgeAckParams {
    /// Item ids (b1_...) to mark acknowledged for this session
    pub ids: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BridgeMuteParams {
    /// True to mute deliveries to this session (default), false to unmute
    pub muted: Option<bool>,
    /// Optional duration in minutes when muting; omit for indefinite mute until unmuted
    pub minutes: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeLeadParams {
    /// Override the current lead's activity only when the owner says "take lead anyway".
    pub force: Option<bool>,
}

/// Keep paged reads valid JSON when metadata or JSON escaping consumes the
/// space normally available for body text in a tool result.
fn encode_item_detail(mut detail: Value, offset: usize) -> Result<String, rmcp::ErrorData> {
    loop {
        let encoded = detail.to_string();
        if encoded.len() <= super::tool_guards::TEXT_CAP_BYTES {
            return Ok(encoded);
        }
        let text = detail["text"].as_str().unwrap_or_default();
        let end = text.ceil_char_boundary(text.len() / 2);
        if end == 0 || end == text.len() {
            return Err(rmcp::ErrorData::invalid_params(
                "bridge item metadata leaves insufficient space in the tool response",
                None,
            ));
        }
        detail["text"] = json!(&text[..end]);
        detail["next_offset"] = json!(offset + end);
    }
}

impl CsrServer {
    pub fn with_bridge_chain_for_test(mut self, chain: Vec<scope::ProcInfo>) -> Self {
        self.bridge_test_chain = Some(chain);
        self
    }

    pub(super) fn bridge_keep_dir(&self) -> std::path::PathBuf {
        self.index_dir
            .parent()
            .map(|d| d.join("csr-companion"))
            .unwrap_or_else(crate::companion::private::default_root)
    }

    fn open_bound_bridge(
        &self,
    ) -> Result<(std::path::PathBuf, BridgeStore, BoundCaller), rmcp::ErrorData> {
        let keep = self.bridge_keep_dir();
        let (store, caller) = open_bound(&keep, self.bridge_test_chain.as_deref())?;
        Ok((keep, store, caller))
    }
}

pub(crate) fn open_bound(
    keep: &std::path::Path,
    chain: Option<&[scope::ProcInfo]>,
) -> Result<(BridgeStore, BoundCaller), rmcp::ErrorData> {
    if !scope::is_enabled(keep) {
        return Err(rmcp::ErrorData::invalid_params(
            "CSR live bridge is disabled. Turn it on with `csr-engine companion bridge on` (and unset CSR_NO_BRIDGE).",
            None,
        ));
    }
    let store = BridgeStore::open(&store::default_path(keep))
        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
    let bind = match chain {
        Some(chain) => scope::bind_mcp_with(&store, chain, None, None, None, store::now_secs()),
        None => scope::bind_mcp(&store),
    };
    match bind {
        BindResult::Bound(caller) => Ok((store, caller)),
        BindResult::Unbound { reason } => Err(rmcp::ErrorData::invalid_params(reason, None)),
    }
}

#[tool_router(router = bridge_tool_router, vis = "pub(super)")]
impl CsrServer {
    #[tool(
        name = "csr_bridge_take_lead",
        description = "When the owner says 'Take lead, look up last work here', call this tool with no arguments. It checks the room and weekly gates and moves live worker routing to your session. On success, answer the owner directly from the returned handoff by naming the newest ask, live runs and open questions. Use force only for an explicit 'take lead anyway'.",
        annotations(
            title = "Take the lead",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn bridge_take_lead(
        &self,
        params: Parameters<TakeLeadParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let (keep, db, caller) = self.open_bound_bridge()?;
        let chain = self
            .bridge_test_chain
            .clone()
            .unwrap_or_else(|| scope::ancestor_chain(scope::current_ppid()));
        let result = crate::bridge::lead::take(
            &keep,
            &self.projects_dir,
            &db,
            &caller,
            &chain,
            params.0.force.unwrap_or(false),
        )
        .map_err(|e| rmcp::ErrorData::invalid_params(store::safe_err(&e), None))?;
        tool_result(Ok(result))
    }
    #[tool(
        name = "csr_bridge_publish",
        description = "Publish a sanitized live bridge item (decision, file_changed, blocker, task, waiting_on, context_state, ask, or answer) to enrolled peer sessions in the same git repository. Caller identity is bound automatically.",
        annotations(
            title = "Bridge Publish",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn bridge_publish(
        &self,
        params: Parameters<BridgePublishParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let (keep, store, caller) = self.open_bound_bridge()?;
        // Claude Code names the tool call, not the caller (probe P2): the stamp looks it up.
        let tool_use = context
            .meta
            .get("claudecode/toolUseId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        tool_result(Ok(publish_with_tool_use(
            &keep,
            &store,
            caller,
            params.0,
            tool_use.as_deref(),
        )?))
    }

    #[tool(
        name = "csr_bridge_pull",
        description = "Pull bridge items in this repository room. Lists cover the last 24 hours by default, plus open tasks older than 24 hours when kinds includes 'task'. Use since, before (Unix seconds), or thread to read history. Pass id to read one item and its paged body. Use next_offset to continue.",
        annotations(
            title = "Bridge Pull",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn bridge_pull(
        &self,
        params: Parameters<BridgePullParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let (_keep, store, caller) = self.open_bound_bridge()?;
        tool_result(Ok(pull(&store, &caller, params.0)?))
    }

    #[tool(
        name = "csr_bridge_ack",
        description = "Acknowledge one or more live bridge items so peers and the companion pane show them as read.",
        annotations(
            title = "Bridge Acknowledge",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn bridge_ack(
        &self,
        params: Parameters<BridgeAckParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let (keep, store, caller) = self.open_bound_bridge()?;
        tool_result(Ok(ack(&keep, &store, &caller, params.0)?))
    }

    #[tool(
        name = "csr_bridge_mute",
        description = "Mute or unmute live bridge deliveries to the current session. Clearing pending items on mute prevents any catch-up burst on unmute.",
        annotations(
            title = "Bridge Mute",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn bridge_mute(
        &self,
        params: Parameters<BridgeMuteParams>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let p = params.0;
        let (keep, store, caller) = self.open_bound_bridge()?;
        let now = store::now_secs();
        let muted = p.muted.unwrap_or(true);
        let until = if muted {
            let u = p
                .minutes
                .filter(|m| m.is_finite() && *m > 0.0)
                .map(|m| now + m * 60.0);
            store
                .mute_session(&caller.origin.session, u, now)
                .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
            store::clear_addressed_signal(&keep, &caller.origin.session);
            u
        } else {
            store
                .unmute_session(&caller.origin.session)
                .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
            None
        };
        tool_result(Ok(json!({
            "session": caller.origin.session,
            "muted": muted,
            "until": until,
        })
        .to_string()))
    }
}

pub(crate) fn publish(
    keep: &std::path::Path,
    store: &BridgeStore,
    caller: BoundCaller,
    p: BridgePublishParams,
) -> Result<String, rmcp::ErrorData> {
    publish_with_tool_use(keep, store, caller, p, None)
}

/// [`publish`] for a caller that may be a subagent. Only CSR writes `data.agent`: a
/// model-supplied one is always removed, and the stamp adds the real one when `tool_use_id`
/// (the request's `_meta["claudecode/toolUseId"]`) is found in exactly one live child's
/// sidechain tail.
pub(crate) fn publish_with_tool_use(
    keep: &std::path::Path,
    store: &BridgeStore,
    caller: BoundCaller,
    p: BridgePublishParams,
    tool_use_id: Option<&str>,
) -> Result<String, rmcp::ErrorData> {
    let Some(kind) = ItemKind::parse(&p.kind) else {
        return Err(rmcp::ErrorData::invalid_params(
            format!("unknown bridge item kind: {}", p.kind),
            None,
        ));
    };
    if kind.is_stream_only() {
        return Err(rmcp::ErrorData::invalid_params(
            "kind 'turn' is hook-observed only",
            None,
        ));
    }
    let mut data = p.data.unwrap_or_else(|| json!({}));
    if let Some(fields) = data.as_object_mut() {
        fields.remove("agent");
        if let Some(tag) = tool_use_id
            .filter(|_| caller.origin.provider == crate::bridge::item::Provider::Claude)
            .and_then(|id| {
                crate::bridge::agent_delivery::stamp_for(
                    store,
                    &caller.origin.session,
                    &caller.room,
                    id,
                    store::now_secs(),
                )
            })
        {
            fields.insert("agent".into(), tag);
        }
    }
    let body = match p.body {
        Some(text) => {
            let bk = match p.body_kind.as_deref() {
                Some(raw) => BodyKind::parse(raw).ok_or_else(|| {
                    rmcp::ErrorData::invalid_params(format!("unknown body_kind: {raw}"), None)
                })?,
                None => BodyKind::Transcript,
            };
            Some((bk, text))
        }
        None => None,
    };
    let now = store::now_secs();
    let event_key = p
        .event_key
        .filter(|k| !k.trim().is_empty())
        .unwrap_or_else(|| {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!("mcp:{nanos}:{}", p.kind)
        });
    let to = match p.to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(target) if target.eq_ignore_ascii_case("lead") => Some(
            crate::bridge::lead::seat::resolve_lead_target(keep, &caller.room)
                .map_err(|e| rmcp::ErrorData::invalid_params(store::safe_err(&e), None))?,
        ),
        Some(target) => Some(target.to_string()),
        None => None,
    };
    let req = PublishRequest {
        room: caller.room,
        origin: caller.origin,
        kind,
        summary: p.summary,
        data,
        to,
        body,
        enforce_body_cap: true,
        trust: Trust::AgentReported,
        event_key,
        caused_by: p.caused_by.filter(|s| !s.trim().is_empty()),
        observed_at: now,
        ttl_secs: p.ttl_secs,
    };
    let outcome = crate::bridge::lead::publish_from_session(keep, store, req)
        .map_err(|e| rmcp::ErrorData::invalid_params(store::safe_err(&e), None))?;
    let reply = json!({
        "id": outcome.item.id,
        "seq": outcome.item.seq,
        "room": outcome.item.room,
        "created": outcome.created,
        "recipients": outcome.recipients,
        "redacted_secrets": outcome.redacted_secrets,
    });
    Ok(reply.to_string())
}

pub(crate) fn pull(
    store: &BridgeStore,
    caller: &BoundCaller,
    p: BridgePullParams,
) -> Result<String, rmcp::ErrorData> {
    let now = store::now_secs();

    if let Some(id) = p.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let detail = store
            .pull_item(
                &caller.origin.session,
                &caller.room,
                id,
                p.offset.unwrap_or(0),
                now,
            )
            .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
        let Some((item, page)) = detail else {
            return Err(rmcp::ErrorData::invalid_params(
                format!("no readable bridge item {id} in your room"),
                None,
            ));
        };
        let offset = page.as_ref().map_or(0, |p| p.offset);
        let mut detail = page.map_or_else(|| json!({"item_id": id}), |page| json!(page));
        detail["summary"] = json!(item.summary);
        detail["kind"] = json!(item.kind);
        detail["data"] = item.data;
        detail["origin"] = json!(item.origin);
        return encode_item_detail(detail, offset);
    }

    let kinds = match p.kinds {
        Some(list) => {
            let mut parsed = Vec::with_capacity(list.len());
            for raw in list {
                let Some(k) = ItemKind::parse(&raw) else {
                    return Err(rmcp::ErrorData::invalid_params(
                        format!("unknown bridge item kind: {raw}"),
                        None,
                    ));
                };
                parsed.push(k);
            }
            Some(parsed)
        }
        None => None,
    };
    if p.since.is_some_and(|at| !at.is_finite())
        || p.before.is_some_and(|at| !at.is_finite())
        || p.since
            .zip(p.before)
            .is_some_and(|(since, before)| since >= before)
    {
        return Err(rmcp::ErrorData::invalid_params(
            "expected finite Unix seconds with since less than before",
            None,
        ));
    }
    let options = PullOptions {
        since_seq: p.since_seq,
        kinds: kinds.as_deref(),
        limit: p.limit.unwrap_or(20),
        since: p.since,
        before: p.before,
        thread: p.thread.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    };
    let limit = options.limit.clamp(1, 50);
    let items = store
        .pull_filtered(&caller.origin.session, &caller.room, &options, now)
        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
    let mut seen: std::collections::HashSet<String> =
        items.iter().map(|v| v.item.id.clone()).collect();
    let mut encoded: Vec<Value> = items
        .into_iter()
        .map(|view| {
            let deliveries: Vec<Value> = view
                .deliveries
                .into_iter()
                .map(|d| {
                    json!({
                        "recipient": d.recipient,
                        "provider": d.recipient_provider.map(|p| p.as_str()),
                        "state": d.state.as_str(),
                        "pushed_at": d.pushed_at,
                        "acked_at": d.acked_at,
                        "muted": d.recipient_muted,
                    })
                })
                .collect();
            json!({
                "item": view.item,
                "deliveries": deliveries,
            })
        })
        .collect();
    let default_window =
        p.since.is_none() && p.before.is_none() && p.thread.is_none() && p.since_seq.is_none();
    let mut outside_tasks: Vec<Value> = Vec::new();
    if default_window {
        let active_session = store
            .session_by_id(&caller.origin.session)
            .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?
            .is_some_and(|sess| {
                sess.left_at.is_none()
                    && sess.room == caller.room
                    && !sess.muted_until.is_some_and(|u| u > now)
            });
        if active_session {
            let open = crate::bridge::routing::visible_open_task_ids(
                store,
                &caller.room,
                &caller.origin.session,
                now,
            )
            .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
            let wants_tasks = kinds
                .as_ref()
                .is_some_and(|ks| ks.contains(&ItemKind::Task));
            if wants_tasks {
                for (id, _, _) in open {
                    if encoded.len() >= limit {
                        break;
                    }
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    if let Some((item, _)) = store
                        .pull_item(&caller.origin.session, &caller.room, &id, 0, now)
                        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?
                    {
                        encoded.push(json!({
                            "item": item,
                            "deliveries": [],
                        }));
                    }
                }
            } else if kinds.is_none() {
                for (id, label, status) in open {
                    if !seen.contains(&id) {
                        outside_tasks.push(json!({
                            "id": id,
                            "task": label,
                            "status": status,
                        }));
                    }
                }
            }
        }
    }
    let mut reply = json!({
        "room": caller.room,
        "session": caller.origin.session,
        "items": encoded,
    });
    if !outside_tasks.is_empty() {
        reply["open_tasks_outside_window"] = Value::Array(outside_tasks);
        reply["hint"] = json!(
            "Open tasks older than 24h exist; pass kinds=[\"task\"] or since=0 to pull them."
        );
    }
    Ok(reply.to_string())
}

pub(crate) fn ack(
    keep: &std::path::Path,
    store: &BridgeStore,
    caller: &BoundCaller,
    p: BridgeAckParams,
) -> Result<String, rmcp::ErrorData> {
    if p.ids.is_empty() {
        return Err(rmcp::ErrorData::invalid_params(
            "ids must contain at least one item id",
            None,
        ));
    }
    let now = store::now_secs();
    let acked = store
        .ack(&caller.origin.session, &p.ids, now)
        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
    if !store
        .has_pending_addressed(&caller.origin.session, now)
        .unwrap_or(true)
    {
        store::clear_addressed_signal(keep, &caller.origin.session);
    }
    Ok(json!({ "acked": acked }).to_string())
}

pub(crate) fn redact_cli_output(text: String) -> String {
    super::redact_out(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn item_metadata_and_escaped_text_share_the_page_budget() {
        let text = "界\n".repeat(4096);
        let detail = json!({"data": {"note": "x".repeat(6000)}, "text": text, "next_offset": null});
        let encoded = super::encode_item_detail(detail, 123).unwrap();
        let read: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        let slice = read["text"].as_str().unwrap();
        assert!(!slice.is_empty() && text.starts_with(slice) && slice.len() < text.len());
        assert_eq!(read["next_offset"], 123 + slice.len());
        assert_eq!(read["data"]["note"].as_str().unwrap().len(), 6000);
    }

    #[test]
    fn bridge_mcp_tools_are_suppressed_by_import_is_csr_tool_use() {
        let item = json!({});
        for name in [
            "csr_bridge_publish",
            "csr_bridge_pull",
            "csr_bridge_ack",
            "csr_bridge_mute",
            "mcp__claude-self-reflect__csr_bridge_publish",
            "mcp__claude-self-reflect__csr_bridge_pull",
            "mcp__claude-self-reflect__csr_bridge_ack",
            "mcp__claude-self-reflect__csr_bridge_mute",
        ] {
            assert!(
                crate::import::is_csr_tool_use(&item, name),
                "expected is_csr_tool_use to suppress {name}"
            );
        }
    }

    #[test]
    fn pull_with_kinds_task_returns_open_tasks_older_than_24h_matching_brief() {
        use crate::bridge::{
            brief,
            item::{room_id, ItemKind, Origin, Provider, Trust},
            scope::{self, BoundCaller},
            store::{self, BridgeStore, Mode, PublishRequest},
        };

        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join(".claude-self-reflect/csr-companion");
        scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let room = room_id("/repo/.git");
        let now = store::now_secs();
        let lead = Origin {
            provider: Provider::Claude,
            session: "lead-0001".into(),
            worktree: "/repo".into(),
        };
        let codex = Origin {
            provider: Provider::Codex,
            session: "codex-0002".into(),
            worktree: "/repo".into(),
        };
        store::explicit_join(&db, &room, &lead, None, now - 4. * 86_400.).unwrap();
        store::explicit_join(&db, &room, &codex, None, now).unwrap();

        for label in ["REL1", "VIEW1-B", "VIEW1-A", "E2E1", "AN1"] {
            db.publish(
                PublishRequest {
                    room: room.clone(),
                    origin: lead.clone(),
                    kind: ItemKind::Task,
                    summary: format!("{label} open task"),
                    data: json!({"task": label, "status": "queued"}),
                    to: None,
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: format!("task:{label}"),
                    caused_by: None,
                    observed_at: now - 3. * 86_400.,
                    ttl_secs: None,
                },
                Some(&keep),
            )
            .unwrap();
        }
        // Completed task older than 24h should NOT appear in brief or open tasks.
        db.publish(
            PublishRequest {
                room: room.clone(),
                origin: lead.clone(),
                kind: ItemKind::Task,
                summary: "OLD_DONE queued".into(),
                data: json!({"task": "OLD_DONE", "status": "queued"}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "task:OLD_DONE:queued".into(),
                caused_by: None,
                observed_at: now - 4. * 86_400.,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();
        db.publish(
            PublishRequest {
                room: room.clone(),
                origin: lead,
                kind: ItemKind::Task,
                summary: "OLD_DONE completed".into(),
                data: json!({"task": "OLD_DONE", "status": "done"}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "task:OLD_DONE:done".into(),
                caused_by: None,
                observed_at: now - 3. * 86_400.,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();

        let brief_data = brief::view(&keep, &db, &room, &codex, Mode::Interactive, now)
            .unwrap()
            .expect("brief should list the 5 open tasks");
        let brief_tasks: Vec<&str> = brief_data.tasks.iter().map(|t| t.task.as_str()).collect();
        assert_eq!(
            brief_tasks,
            vec!["AN1", "E2E1", "VIEW1-A", "VIEW1-B", "REL1"]
        );

        let caller = BoundCaller {
            room: room.clone(),
            origin: codex,
        };
        let raw = super::pull(
            &db,
            &caller,
            super::BridgePullParams {
                kinds: Some(vec!["task".into(), "blocker".into(), "waiting_on".into()]),
                ..Default::default()
            },
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let items = parsed["items"].as_array().unwrap();
        let pulled_labels: Vec<&str> = items
            .iter()
            .filter_map(|row| row["item"]["data"]["task"].as_str())
            .collect();
        for expected in ["REL1", "VIEW1-B", "VIEW1-A", "E2E1", "AN1"] {
            assert!(
                pulled_labels.contains(&expected),
                "missing open task {expected} in pull result: {parsed}"
            );
        }
        assert!(
            !pulled_labels.contains(&"OLD_DONE"),
            "completed task must not be returned as open: {parsed}"
        );

        // Default pull without kinds keeps items in the 24h window but points at the open tasks.
        let default_raw = super::pull(&db, &caller, super::BridgePullParams::default()).unwrap();
        let default_parsed: serde_json::Value = serde_json::from_str(&default_raw).unwrap();
        assert!(
            default_parsed["items"].as_array().unwrap().is_empty(),
            "{default_parsed}"
        );
        assert!(
            default_parsed["open_tasks_outside_window"].is_array()
                && default_parsed["open_tasks_outside_window"]
                    .as_array()
                    .unwrap()
                    .len()
                    == 5,
            "default pull should surface open_tasks_outside_window hint: {default_parsed}"
        );
    }
}
