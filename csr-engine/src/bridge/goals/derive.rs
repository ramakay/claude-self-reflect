use super::store::clean;
use crate::bridge::store::BridgeStore;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};

#[path = "charter.rs"]
pub mod charter;

pub struct Source {
    pub alias: String,
    pub origin: String,
    pub wording: String,
}

pub(crate) fn item_source(
    c: &Connection,
    room: &str,
    id: &str,
    broadcast_only: bool,
) -> Result<Source> {
    let wording: String = c.query_row(
        "SELECT summary FROM bridge_items WHERE room=? AND id=? AND kind IN ('task','ask','decision')
         AND (NOT ? OR to_session IS NULL)", params![room,id,broadcast_only], |r| r.get(0))?;
    Ok(Source {
        alias: format!("bridge:{id}"),
        origin: format!("Bridge item {id}"),
        wording,
    })
}

impl BridgeStore {
    pub fn conversion_source(&self, room: &str, key: &str) -> Result<Source> {
        if let Some(name) = key.strip_prefix("practice:") {
            let name = clean(name)?;
            return self.with_conn(|c| {
                let mut q = c.prepare("SELECT t.session,tc.call_id FROM bridge_turn_tool_calls tc
                    JOIN bridge_turns t ON t.id=tc.turn_id WHERE t.room=? AND tc.name=? AND tc.finished=1
                    GROUP BY t.session,tc.call_id ORDER BY MIN(tc.id) LIMIT 2")?;
                let ids: Vec<String> = q.query_map(params![room,name], |r| {
                    Ok(format!("{}/{}",r.get::<_,String>(0)?,r.get::<_,String>(1)?))
                })?.collect::<rusqlite::Result<_>>()?;
                ensure!(ids.len()==2,"practice requires two observed calls");
                Ok(Source {alias: format!("practice:{name}"), origin: format!("Worker practice ({})",ids.join(", ")), wording: format!("Use {name}")})
            });
        }
        self.with_conn(|c| item_source(c, room, key.strip_prefix("bridge:").unwrap_or(key), false))
    }
}
