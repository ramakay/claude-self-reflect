//! Eligibility and checkpoints for one periodic sweep. Notifications still
//! read the current policy at the point of capture.
use super::agy;
use crate::{
    bridge::{scope, store},
    engine::Engine,
};
use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Facts {
    meta: HashMap<String, String>,
    readers: HashSet<String>,
    enrolled: HashSet<String>,
    indexed: HashSet<String>,
    killed: bool,
}

impl Facts {
    pub(super) fn read(engine: &Engine) -> Result<Self> {
        let keep = engine.data_dir().join("csr-companion");
        let killed = scope::kill_switched();
        let readers = fs::read_dir(keep.join("neon/sessions"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                crate::companion::paths::read_json(&entry.path())["thread"]["id"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect();
        let enrolled = if scope::is_enabled(&keep) {
            #[cfg(test)]
            agy::note_policy_open();
            (|| -> rusqlite::Result<HashSet<String>> {
                let db = Connection::open_with_flags(
                    store::default_path(&keep),
                    OpenFlags::SQLITE_OPEN_READ_ONLY,
                )?;
                let mut stmt =
                    db.prepare("SELECT session FROM bridge_sessions WHERE provider='agy'")?;
                let ids = stmt.query_map([], |r| r.get(0))?.collect();
                ids
            })()
            .unwrap_or_default()
        } else {
            HashSet::new()
        };
        let (meta, indexed) = engine.storage().with_connection(|db| {
            let mut stmt =
                db.prepare("SELECT key,value FROM meta WHERE key >= 'agent_' AND key < 'agent`'")?;
            let meta: HashMap<String, String> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut indexed = HashSet::new();
            let mut ancestors = HashMap::<PathBuf, bool>::new();
            if !killed {
                let workspaces: HashSet<_> = meta
                    .iter()
                    .filter(|(key, _)| key.starts_with("agent_workspace:agy:"))
                    .map(|(_, workspace)| workspace)
                    .collect();
                for workspace in workspaces {
                    let workspace_path = Path::new(workspace);
                    if !workspace_path.is_absolute() {
                        continue;
                    }
                    for path in workspace_path
                        .ancestors()
                        .take_while(|p| p.parent().is_some())
                    {
                        let hit = match ancestors.get(path) {
                            Some(hit) => *hit,
                            None => {
                                let hit = agy::indexed_ancestor(db, engine.projects_dir(), path)?;
                                ancestors.insert(path.to_path_buf(), hit);
                                hit
                            }
                        };
                        if hit {
                            indexed.insert(workspace.clone());
                            break;
                        }
                    }
                }
            }
            Ok((meta, indexed))
        })?;
        Ok(Self {
            meta,
            readers,
            enrolled,
            indexed,
            killed,
        })
    }

    pub(super) fn stored(&self, path: &Path) -> Option<&str> {
        self.meta
            .get(&format!("agent_capture:{}", path.display()))
            .map(String::as_str)
    }

    pub(super) fn policy(&self, path: &Path) -> Option<&'static str> {
        let id = path.file_stem()?.to_str()?;
        if self.meta.contains_key(&format!("agent_reader:agy:{id}")) || self.readers.contains(id) {
            return Some("reader");
        }
        if !self.killed
            && (self.enrolled.contains(id)
                || self
                    .meta
                    .get(&format!("agent_workspace:agy:{id}"))
                    .is_some_and(|path| self.indexed.contains(path)))
        {
            return Some("index");
        }
        Some("mirror")
    }
}
