//! What the engine knows about each Claude Code session it has heard from.
//!
//! A session is opened by the first request that names its `sid`: `session.start` is not the only
//! way in, because `/clear` changes the sid with no `session.start`. One that has been quiet for
//! `IDLE_MS` is forgotten; the store keeps whatever must outlive it.

use serde_json::Value;
use std::{
    any::{Any, TypeId},
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
};

/// A session unheard from for this long is dropped (6 hours, in milliseconds).
pub const IDLE_MS: f64 = 6. * 60. * 60. * 1000.;

/// How many gate results a session keeps for their `/after`; the oldest go first.
const LEFT_KEPT: usize = 64;

pub struct Session {
    pub sid: String,
    pub cwd: String,
    /// From `session.start`; unknown until one arrives.
    pub interactive: Option<bool>,
    pub first_seen: f64,
    pub last_seen: f64,
    /// What a gate's `/event` left for its `/after`, by conversation id.
    left: VecDeque<(String, Value)>,
    /// Each feature's own state for this session (`ext`).
    ext: Ext,
}

/// State kept by its type: a feature keeps its own struct, and one that shares another's state
/// names that feature's type.
#[derive(Default)]
pub struct Ext(HashMap<TypeId, Box<dyn Any + Send>>);

impl Ext {
    /// The state of type `T`, made with `Default` the first time it is asked for.
    pub fn get<T: Default + Send + 'static>(&mut self) -> &mut T {
        self.0
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(T::default()))
            .downcast_mut()
            .expect("keyed by its own TypeId")
    }
}

impl Session {
    /// A feature's state for this session only; what lives as long as the process is
    /// `Ctx::kept`.
    pub fn ext<T: Default + Send + 'static>(&mut self) -> &mut T {
        self.ext.get()
    }

    /// Keep `value` for the `/after` that names `id`.
    pub fn leave(&mut self, id: &str, value: Value) {
        if self.left.len() >= LEFT_KEPT {
            self.left.pop_front();
        }
        self.left.push_back((id.to_string(), value));
    }

    /// What `/event` left under `id`, taken: an `/after` comes once.
    pub fn take_left(&mut self, id: &str) -> Option<Value> {
        let at = self.left.iter().position(|(key, _)| key == id)?;
        self.left.remove(at).map(|(_, value)| value)
    }
}

pub type SessionRef = Arc<Mutex<Session>>;

#[derive(Default)]
pub struct Sessions {
    by_sid: HashMap<String, SessionRef>,
}

impl Sessions {
    /// The session for `sid`, opened if it is new; `cwd` is kept when it is not empty. Returns
    /// whether this call opened it. Sessions idle past `IDLE_MS` are dropped on the way.
    pub fn touch(&mut self, sid: &str, cwd: &str, now: f64) -> (SessionRef, bool) {
        self.by_sid.retain(|key, session| {
            key == sid || session.lock().is_ok_and(|s| now - s.last_seen <= IDLE_MS)
        });
        let opened = !self.by_sid.contains_key(sid);
        let session = self.by_sid.entry(sid.to_string()).or_insert_with(|| {
            Arc::new(Mutex::new(Session {
                sid: sid.to_string(),
                cwd: String::new(),
                interactive: None,
                first_seen: now,
                last_seen: now,
                left: VecDeque::new(),
                ext: Ext::default(),
            }))
        });
        {
            let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
            session.last_seen = now;
            if !cwd.is_empty() {
                session.cwd = cwd.to_string();
            }
        }
        (session.clone(), opened)
    }

    pub fn get(&self, sid: &str) -> Option<SessionRef> {
        self.by_sid.get(sid).cloned()
    }

    pub fn len(&self) -> usize {
        self.by_sid.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_sid.is_empty()
    }
}
