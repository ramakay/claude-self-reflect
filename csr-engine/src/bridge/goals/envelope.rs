use super::{
    derive::item_source,
    store::{propose, valid_scope, Proposal},
};
use crate::bridge::{
    item::{BridgeItem, ItemKind},
    store::{BridgeStore, PublishRequest},
};
use anyhow::{ensure, Result};
use rusqlite::{params, Transaction};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Declaration {
    v: u8,
    op: String,
    scope: String,
    source: Option<String>,
}

impl Declaration {
    pub(crate) fn parse(req: &PublishRequest) -> Result<Option<Self>> {
        let Some(raw) = req.data.get("goal") else {
            return Ok(None);
        };
        ensure!(
            req.kind == ItemKind::Decision && req.to.is_none() && req.body.is_none(),
            "a goal must be a room-wide decision without a body"
        );
        ensure!(
            req.data
                .as_object()
                .is_some_and(|o| o.keys().all(|k| k == "goal" || k == "agent")),
            "unexpected goal metadata"
        );
        let goal: Self = serde_json::from_value(raw.clone())?;
        ensure!(
            goal.v == 1 && valid_scope(&goal.scope),
            "invalid goal version or scope"
        );
        ensure!(
            super::store::clean(&goal.scope)? == goal.scope,
            "invalid scope"
        );
        ensure!(
            matches!(
                (goal.op.as_str(), goal.source.as_deref()),
                ("declare", None) | ("convert", Some(_))
            ),
            "use declare, or convert with a source item id"
        );
        Ok(Some(goal))
    }

    pub(crate) fn project(&self, tx: &Transaction<'_>, item: &BridgeItem) -> Result<()> {
        let source = self
            .source
            .as_ref()
            .map(|key| item_source(tx, &item.room, key, true))
            .transpose()?;
        let alias = source
            .as_ref()
            .map(|s| s.alias.clone())
            .unwrap_or_else(|| format!("bridge:{}", item.id));
        let actor = item.origin.provider.as_str();
        let origin = source
            .map(|s| s.origin)
            .unwrap_or_else(|| format!("Declared by {actor}"));
        let declaration = Proposal {
            scope: &self.scope,
            title: &item.summary,
            actor,
            origin: &origin,
            alias: &alias,
            shared: true,
            candidate: false,
            criterion: "",
        };
        let id = propose(tx, &item.room, &declaration)?;
        let visible: bool = tx.query_row(
            "SELECT shared AND feedback!='rejected' FROM goals WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        ensure!(visible, "the existing goal is private or rejected");
        tx.execute(
            "INSERT OR IGNORE INTO goal_sources VALUES(?,?,?,?)",
            params![item.room, self.scope, format!("bridge:{}", item.id), id],
        )?;
        Ok(())
    }
}

impl BridgeStore {
    /// Only room wording may enter a peer context. Local evidence and aliases stay on disk.
    pub(crate) fn shared_goal_page(
        &self,
        room: &str,
        sid: &str,
        after: i64,
        now: f64,
    ) -> Result<Vec<Value>> {
        self.with_conn(|c| {
            let mut q = c.prepare(
                "SELECT id,scope,title,revision FROM goals WHERE room=?1 AND id>?3
                 AND shared=1 AND feedback='accepted' AND EXISTS (
                   SELECT 1 FROM bridge_sessions WHERE session=?2 AND room=?1 AND left_at IS NULL
                   AND (muted_until IS NULL OR muted_until<=?4)) ORDER BY id LIMIT 8",
            )?;
            let rows = q.query_map(params![room, sid, after, now], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "scope": r.get::<_, String>(1)?,
                    "title": r.get::<_, String>(2)?,
                    "revision": r.get::<_, i64>(3)?,
                }))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}
