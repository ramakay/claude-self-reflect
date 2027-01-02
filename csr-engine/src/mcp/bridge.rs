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

use crate::bridge::duck_verdict;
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
    /// Optional structured JSON. A room-wide decision can declare its summary as a shared goal with
    /// {"goal":{"v":1,"op":"declare","scope":"project"}}. Use "convert" with a "source" item id
    /// to promote a room decision, task or ask. To address a subagent, set `to` to its peer session
    /// and `to_agent` here to the subagent id shown as `agent.id` on its items.
    pub data: Option<Value>,
    /// Optional target session id to address a specific peer directly
    pub to: Option<String>,
    /// Addressed asks and tasks wake idle peers by default. True requests a wake; false skips it.
    pub wake: Option<bool>,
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
    /// Read the current shared goals, eight at a time. Start at zero, then use the last goal id.
    pub goals_after: Option<i64>,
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
        description = "Pull bridge items in this repository room. Lists cover the last 24 hours by default, or all history when kinds is ['task'] or when since, before, or thread is passed. A list with no cursor or filter shows unacknowledged notes addressed to you first. Pass id to read one item and its paged body. Use next_since_seq or next_offset to continue.",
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
        let (keep, store, caller) = self.open_bound_bridge()?;
        if let Some(after) = params.0.goals_after {
            let goals = if scope::is_provider_enabled(&keep, caller.origin.provider) {
                store
                    .shared_goal_page(
                        &caller.room,
                        &caller.origin.session,
                        after,
                        store::now_secs(),
                    )
                    .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?
            } else {
                Vec::new()
            };
            return tool_result(Ok(json!({"room": caller.room, "goals": goals}).to_string()));
        }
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
    // The answer to a dream goes to the dream log, not to the room.
    if let Some(data) = p.data.as_ref() {
        if duck_verdict::is_verdict(&p.kind, Some(data)) {
            let now = store::now_secs();
            return duck_verdict::answer(keep, store, &caller, p.caused_by.as_deref(), data, now)
                .map(|kept| kept.to_string())
                .map_err(|e| rmcp::ErrorData::invalid_params(e, None));
        }
    }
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
    if p.wake == Some(true) && to.is_none() {
        return Err(rmcp::ErrorData::invalid_params(
            "wake requires an addressed session",
            None,
        ));
    }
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
    let outcome =
        crate::bridge::lead::publish_from_session(keep, store, req, p.wake != Some(false))
            .map_err(|e| rmcp::ErrorData::invalid_params(store::safe_err(&e), None))?;
    let mut reply = json!({
        "id": outcome.item.id,
        "seq": outcome.item.seq,
        "room": outcome.item.room,
        "created": outcome.created,
        "recipients": outcome.recipients,
        "redacted_secrets": outcome.redacted_secrets,
    });
    if let Some(wake) = crate::bridge::native_wake::publish_wake(
        keep,
        store,
        &outcome,
        p.wake,
        &crate::bridge::native_wake::PUBLISH_HERDR,
        now,
    ) {
        reply["wake"] = json!(wake);
    }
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
                if !parsed.contains(&k) {
                    parsed.push(k);
                }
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
    let task_only = kinds
        .as_ref()
        .is_some_and(|ks| !ks.is_empty() && ks.iter().all(|k| *k == ItemKind::Task));
    let open_task_window =
        task_only && p.since.is_none() && p.before.is_none() && p.thread.is_none();
    let limit = p.limit.unwrap_or(20).clamp(1, 50);
    // Only a pull with no cursor and no filter moves addressed notes to the front.
    let default_pull = kinds.is_none()
        && p.since.is_none()
        && p.before.is_none()
        && p.thread.is_none()
        && p.since_seq.is_none();
    let moved = std::cell::Cell::new(0);
    let options = PullOptions {
        since_seq: if open_task_window {
            Some(p.since_seq.unwrap_or(0))
        } else {
            p.since_seq
        },
        kinds: kinds.as_deref(),
        limit,
        since: if open_task_window {
            Some(f64::NEG_INFINITY)
        } else {
            p.since
        },
        before: p.before,
        thread: p.thread.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        defer_replays: !open_task_window
            && p.since.is_none()
            && p.before.is_none()
            && p.thread.is_none(),
        addressed_first: default_pull.then_some(&moved),
    };
    let seq_ordered =
        (options.since.is_none() && options.before.is_none() && options.thread.is_none())
            || options.since_seq.is_some();
    let items = store
        .pull_filtered(&caller.origin.session, &caller.room, &options, now)
        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
    let page_full = items.len() >= limit;

    let mut open_tasks_count: Option<usize> = None;
    if default_pull {
        let count = crate::bridge::routing::visible_open_task_count(
            store,
            &caller.room,
            &caller.origin.session,
            now,
        )
        .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
        if count > 0 {
            open_tasks_count = Some(count);
        }
    }

    let mut base = json!({
        "room": caller.room,
        "session": caller.origin.session,
    });
    if let Some(count) = open_tasks_count {
        base["open_tasks"] = json!(count);
        base["hint"] = json!(r#"csr_bridge_pull kinds=["task"]"#);
    }
    let mut used_bytes = {
        let mut probe = base.clone();
        probe["items"] = Value::Array(Vec::new());
        probe["more"] = json!(true);
        probe["next_since_seq"] = json!(i64::MAX);
        super::redact_out(probe.to_string()).len()
    };
    let total_items = items.len();
    let mut kept: Vec<Value> = Vec::with_capacity(total_items);
    let mut last_seq: Option<i64> = None;
    let mut budget_trimmed = false;
    for (idx, view) in items.into_iter().enumerate() {
        let item_seq = view.item.seq;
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
        let entry = json!({
            "item": &view.item,
            "deliveries": &deliveries,
        });
        let entry_bytes =
            super::redact_out(entry.to_string()).len() + usize::from(!kept.is_empty());
        if used_bytes + entry_bytes > super::tool_guards::TEXT_CAP_BYTES {
            if kept.is_empty() {
                let row_budget = super::tool_guards::TEXT_CAP_BYTES.saturating_sub(used_bytes);
                let truncated = truncate_pull_entry(view.item, deliveries, row_budget);
                used_bytes += super::redact_out(truncated.to_string()).len();
                last_seq = (idx >= moved.get()).then_some(item_seq);
                kept.push(truncated);
                if idx + 1 < total_items {
                    budget_trimmed = true;
                    break;
                }
                continue;
            }
            budget_trimmed = true;
            break;
        }
        used_bytes += entry_bytes;
        // The cursor follows the sequence order, never a note moved to the front.
        last_seq = (idx >= moved.get()).then_some(item_seq);
        kept.push(entry);
    }
    if options.defer_replays && !kept.is_empty() {
        let ids: Vec<_> = kept
            .iter()
            .filter_map(|entry| entry["item"]["id"].as_str())
            .collect();
        let settled = store
            .settle_replay_page(&caller.origin.session, &caller.room, &ids, now)
            .map_err(|e| rmcp::ErrorData::internal_error(store::safe_err(&e), None))?;
        kept.retain_mut(|entry| {
            let Some(settled) = entry["item"]["id"].as_str().and_then(|id| settled.get(id)) else {
                return true;
            };
            if *settled {
                if let Some(deliveries) = entry["deliveries"].as_array_mut() {
                    if let Some(delivery) = deliveries.iter_mut().find(|delivery| {
                        delivery["recipient"].as_str() == Some(caller.origin.session.as_str())
                    }) {
                        delivery["state"] = json!("pulled");
                    }
                }
            }
            *settled
        });
    }
    base["items"] = Value::Array(kept);
    if page_full || budget_trimmed {
        base["more"] = json!(true);
        if seq_ordered {
            // Cut inside the moved notes: the walk starts at the beginning.
            if let Some(seq) = last_seq.or((moved.get() > 0).then_some(0)) {
                base["next_since_seq"] = json!(seq);
            }
        }
    }
    Ok(base.to_string())
}

fn truncate_pull_entry(
    mut item: crate::bridge::item::BridgeItem,
    mut deliveries: Vec<Value>,
    budget: usize,
) -> Value {
    // Scrub complete spans before slicing. A cut inside a private key block
    // would make the final scrub consume the rest of the JSON response.
    let data_str = super::redact_out(item.data.to_string());
    item.summary = super::redact_out(item.summary);
    item.data = json!({});
    let make = |item: &crate::bridge::item::BridgeItem, deliveries: &[Value]| {
        json!({
            "item": item,
            "deliveries": deliveries,
            "truncated": true,
        })
    };
    let measure = |item: &crate::bridge::item::BridgeItem, deliveries: &[Value]| {
        super::redact_out(make(item, deliveries).to_string()).len()
    };
    if measure(&item, &deliveries) > budget {
        deliveries.clear();
    }
    if measure(&item, &deliveries) > budget {
        item.chain.clear();
    }
    if measure(&item, &deliveries) > budget {
        let orig = std::mem::take(&mut item.summary);
        if measure(&item, &deliveries) <= budget {
            let mut lo = 0usize;
            let mut hi = orig.len();
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                item.summary = crate::bridge::item::truncate_utf8(&orig, mid).to_owned();
                if measure(&item, &deliveries) <= budget {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            item.summary = crate::bridge::item::truncate_utf8(&orig, lo).to_owned();
        }
        return make(&item, &deliveries);
    }

    item.data = json!({"_truncated": true, "preview": ""});
    if measure(&item, &deliveries) <= budget {
        let mut lo = 0usize;
        let mut hi = data_str.len();
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            let slice = crate::bridge::item::truncate_utf8(&data_str, mid);
            item.data = json!({"_truncated": true, "preview": slice});
            if measure(&item, &deliveries) <= budget {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let slice = crate::bridge::item::truncate_utf8(&data_str, lo);
        item.data = json!({"_truncated": true, "preview": slice});
    } else {
        item.data = json!({});
    }
    make(&item, &deliveries)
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
#[path = "bridge_default_pull_tests.rs"]
mod default_pull_tests;

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn default_pull_leaves_offline_notes_omitted_by_byte_cap_pending() {
        use crate::bridge::{
            item::{room_id, ItemKind, Origin, Provider, Trust},
            scope::BoundCaller,
            store::{self, BridgeStore, PublishRequest, PIDLESS_IDLE_SECS},
            PUSH_WINDOW_SECS,
        };
        use crate::mcp::tool_guards::TEXT_CAP_BYTES;

        let tmp = tempfile::tempdir().unwrap();
        let db = BridgeStore::open(&store::default_path(&tmp.path().join("keep"))).unwrap();
        let room = room_id("/repo/.git");
        let sender = Origin {
            provider: Provider::Claude,
            session: "sender".into(),
            worktree: "/repo".into(),
        };
        let recipient = Origin {
            provider: Provider::Codex,
            session: "recipient".into(),
            worktree: "/repo".into(),
        };
        let now = store::now_secs();
        let sent_at = now - PUSH_WINDOW_SECS - 60.;
        store::explicit_join(&db, &room, &sender, None, sent_at).unwrap();
        store::explicit_join(
            &db,
            &room,
            &recipient,
            None,
            sent_at - PIDLESS_IDLE_SECS - 1.,
        )
        .unwrap();

        let padding = "x".repeat(TEXT_CAP_BYTES / 3);
        let ids: Vec<_> = (0..3)
            .map(|idx| {
                let result = db
                    .publish(
                        PublishRequest {
                            room: room.clone(),
                            origin: sender.clone(),
                            kind: ItemKind::Decision,
                            summary: format!("Decision {idx}"),
                            data: json!({"padding": &padding}),
                            to: Some(recipient.session.clone()),
                            body: None,
                            enforce_body_cap: true,
                            trust: Trust::Observed,
                            event_key: format!("offline-{idx}"),
                            caused_by: None,
                            observed_at: sent_at,
                            ttl_secs: None,
                        },
                        None,
                    )
                    .unwrap();
                assert_eq!(result.recipients, 0);
                result.item.id
            })
            .collect();
        assert!(store::ensure_enrolled(&db, &room, &recipient, None, now).unwrap());
        let caller = BoundCaller {
            room,
            origin: recipient,
        };
        let pull = || {
            let raw = super::pull(&db, &caller, super::BridgePullParams::default()).unwrap();
            let result = super::super::tool_result(Ok(raw)).unwrap();
            let text = result.content[0].as_text().unwrap().text.as_str();
            assert!(text.len() <= TEXT_CAP_BYTES);
            serde_json::from_str::<serde_json::Value>(text).unwrap()
        };

        let first = pull();
        assert_eq!(first["more"], true);
        let first_items = first["items"].as_array().unwrap();
        assert_eq!(first_items.len(), 2);
        // All three are addressed to the caller, so the newest comes first.
        assert_eq!(first_items[0]["item"]["id"].as_str(), Some(ids[2].as_str()));
        assert_eq!(first_items[1]["item"]["id"].as_str(), Some(ids[1].as_str()));
        assert!(first_items
            .iter()
            .all(|item| item["deliveries"][0]["state"] == "pulled"));
        assert!(db
            .has_pending_addressed(&caller.origin.session, now)
            .unwrap());

        let second = pull();
        let second_items = second["items"].as_array().unwrap();
        assert_eq!(second_items.len(), 1);
        assert_eq!(
            second_items[0]["item"]["id"].as_str(),
            Some(ids[0].as_str())
        );
        assert_eq!(second_items[0]["deliveries"][0]["state"], "pulled");
        assert!(!db
            .has_pending_addressed(&caller.origin.session, now)
            .unwrap());
        assert!(pull()["items"].as_array().unwrap().is_empty());
    }
}
