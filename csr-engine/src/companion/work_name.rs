//! The live name of a session's work (DESIGN §2): the dreamer's look names the session on every
//! answered look (`session name:`), and this module decides which name the masthead and the
//! "Where the work stands" sheet show.
//!
//! - [`offer`] holds the name: the first dream name shows after one look; after that a new name
//!   replaces the shown one only when it changes more than half of the words, two looks in a row
//!   agree on it, and those looks and the shown name are [`HOLD_SECS`] apart at least. A denied
//!   look offers nothing, so the last name stays.
//! - [`display`] is for the masthead and the sheet only: a held dream name beats a Claude
//!   registry name whose `nameSource` is exactly `"derived"`, an ai-title and a fallback. A
//!   `/rename`, a user-set registry name, a Codex thread name and an agy title win. `team::name_of`
//!   (the SendMessage address, `bridge team --json`, the room brief) does not change.
//!
//! The held name is `<keep>/session-names/<sid>.json`: `{name, at, seen, candidate,
//! candidate_at}`. `team::dream_session_name` reads its `name` as before.
use crate::bridge::team::{self, TeamMember, DREAM_NAMES_FOLDER};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// A new name and the looks that agree on it wait this long before it replaces the shown one.
pub const HOLD_SECS: f64 = 30. * 60.;
/// With no answered look for this long, the sheet says how old the name is.
pub const AGE_SECS: f64 = 24. * 3600.;

/// The held name of one session. Times are whole seconds in the file, as `write_dream_name`
/// wrote them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Held {
    /// The name shown.
    pub name: String,
    /// When the shown name was taken.
    #[serde(serialize_with = "whole")]
    pub at: f64,
    /// The newest answered look that named the session.
    #[serde(default, serialize_with = "whole")]
    pub seen: f64,
    /// A new name one look gave, waiting for the next look to agree.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub candidate: String,
    #[serde(default, serialize_with = "whole")]
    pub candidate_at: f64,
}

fn whole<S: serde::Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_i64(*v as i64)
}

/// What the masthead and the sheet show for one session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    /// The big name.
    pub name: String,
    /// The address when the big name is not it (`csr-engine-50`), else empty.
    pub address: String,
    /// `named Wed 7:14 pm` when the shown dream name had no answered look for a day, else empty.
    pub named: String,
    /// The dreamer's held name of the work, also when `name` is another one: the title bar shows
    /// both. Empty with none held.
    pub work: String,
    /// The viewer's handle, shared with the bridge brief.
    pub(super) masthead_handle: String,
}

/// A name's words, case-folded.
fn words(name: &str) -> HashSet<String> {
    name.split(|c: char| c.is_whitespace() || c == ',' || c == ':' || c == ';')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// `new` changes more than half of its words against `old`.
pub fn far(new: &str, old: &str) -> bool {
    let (new, old) = (words(new), words(old));
    new.difference(&old).count() * 2 > new.len()
}

/// The held name after one answered look offered `name` at `at` (seconds), and whether the shown
/// name changed. No IO.
pub fn step(held: Option<Held>, name: &str, at: f64) -> (Held, bool) {
    let Some(mut h) = held.filter(|h| !h.name.is_empty()) else {
        let first = Held {
            name: name.to_owned(),
            at,
            seen: at,
            ..Held::default()
        };
        return (first, true);
    };
    h.seen = h.seen.max(at);
    if !far(name, &h.name) {
        h.candidate.clear();
        h.candidate_at = 0.;
        return (h, false);
    }
    if !h.candidate.is_empty() && !far(name, &h.candidate) {
        if at - h.candidate_at >= HOLD_SECS && at - h.at >= HOLD_SECS {
            let next = Held {
                name: name.to_owned(),
                at,
                seen: h.seen,
                ..Held::default()
            };
            return (next, true);
        }
        return (h, false);
    }
    h.candidate = name.to_owned();
    h.candidate_at = at;
    (h, false)
}

fn path_of(keep: &Path, sid: &str) -> Option<PathBuf> {
    crate::companion::paths::valid_session_id(sid)
        .then(|| keep.join(DREAM_NAMES_FOLDER).join(format!("{sid}.json")))
}

fn read(path: &Path) -> Option<Held> {
    let raw = std::fs::read(path).ok()?;
    let mut held: Held = serde_json::from_slice(&raw).ok()?;
    held.name = team::sanitize_dream_name(&held.name)?;
    if held.seen == 0. {
        held.seen = held.at;
    }
    Some(held)
}

/// One answered look named session `sid` `name` at `at` (seconds): hold it by the rule above.
/// Returns whether the shown name changed. A name that does not pass
/// `team::sanitize_dream_name` changes nothing.
pub fn offer(keep: &Path, sid: &str, name: &str, at: f64) -> std::io::Result<bool> {
    let Some(path) = path_of(keep, sid) else {
        return Ok(false);
    };
    let Some(clean) = team::sanitize_dream_name(name) else {
        return Ok(false);
    };
    let at = if at.is_finite() {
        at.trunc()
    } else {
        crate::companion::paths::now().trunc()
    };
    let (next, changed) = step(read(&path), &clean, at);
    let body = serde_json::to_string(&next).map_err(std::io::Error::other)?;
    crate::companion::private::write_atomic(&path, &body, keep)?;
    Ok(changed)
}

/// The held name of session `sid`, read again only when its file changed.
pub fn held(keep: &Path, sid: &str) -> Option<Held> {
    type Cache = HashMap<PathBuf, ((SystemTime, u64), Option<Held>)>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let path = path_of(keep, sid)?;
    let meta = std::fs::metadata(&path).ok()?;
    let stamp = (meta.modified().ok()?, meta.len());
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, held)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&path) {
        if *at == stamp {
            return held.clone();
        }
    }
    let held = read(&path);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() > 256 {
        guard.clear();
    }
    guard.insert(path, (stamp, held.clone()));
    held
}

/// Whether a held dream name beats this member's name: only a Claude registry name whose
/// `nameSource` is exactly `"derived"`, an ai-title, a fallback, or a dream name itself.
fn yields(member: &TeamMember, derived: bool) -> bool {
    match member.name_source.as_str() {
        "registry" => derived,
        "ai_title" | "fallback" | "dream" => true,
        _ => false,
    }
}

/// What the masthead and the sheet show for `member`: `derived` says its registry name is
/// `nameSource: "derived"`, `held` is its held dream name, `now` in seconds. No IO.
pub fn display(member: &TeamMember, derived: bool, held: Option<&Held>, now: f64) -> Shown {
    match held.filter(|h| !h.name.is_empty() && yields(member, derived)) {
        Some(h) => Shown {
            name: h.name.clone(),
            // A name that came from the dream file itself has no other name: the fallback is
            // the one the pane showed before.
            address: if member.name_source == "dream" {
                team::fallback_name(provider_of(member), &member.session)
            } else if member.name == h.name {
                String::new()
            } else {
                member.name.clone()
            },
            named: if now - h.seen > AGE_SECS {
                format!("named {}", when(h.at))
            } else {
                String::new()
            },
            ..Shown::default()
        },
        None => Shown {
            name: member.name.clone(),
            ..Shown::default()
        },
    }
}

fn provider_of(member: &TeamMember) -> crate::bridge::item::Provider {
    use crate::bridge::item::Provider;
    match member.provider.as_str() {
        "codex" => Provider::Codex,
        "agy" => Provider::Agy,
        _ => Provider::Claude,
    }
}

/// `Wed 7:14 pm`, local time.
pub fn when(at: f64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(at as i64, 0)
        .single()
        .map_or_else(String::new, |t| t.format("%a %-I:%M %P").to_string())
}

/// Put each member's shown name on it (`TeamMember::shown`), from the held names under `keep`.
pub fn attach(keep: &Path, members: &mut [TeamMember], now: f64) {
    for m in members.iter_mut() {
        let derived = m.claude_handle.as_ref().is_some_and(|h| h.derived_address);
        let session = team::dream_session_key(provider_of(m), &m.session);
        let held = held(keep, &session).or_else(|| held(keep, team::bare(&m.session)));
        let mut shown = display(m, derived, held.as_ref(), now);
        shown.work = held.map(|h| h.name).unwrap_or_default();
        if m.you {
            shown.masthead_handle = match &m.claude_handle {
                Some(handle) => crate::bridge::lead::report::clean(&handle.masthead),
                None if m.provider == "claude" => m.name.clone(),
                None => crate::bridge::brief::session_handle(keep, provider_of(m), &m.session),
            };
        }
        m.shown = Some(shown);
    }
}

/// The name and optional address for the Where the work stands sheet.
pub fn display_name(member: &TeamMember) -> (String, String) {
    member.shown.as_ref().map_or_else(
        || (member.name.clone(), String::new()),
        |s| (s.name.clone(), s.address.clone()),
    )
}

/// The masthead gives the bridge handle its own space when it differs from the work name.
pub(super) fn masthead_name(member: &TeamMember) -> (&str, &str) {
    let Some(shown) = &member.shown else {
        return (&member.name, "");
    };
    let handle = shown.masthead_handle.as_str();
    if shown.name.is_empty() {
        (handle, "")
    } else if shown.name == handle {
        (&shown.name, "")
    } else {
        (&shown.name, handle)
    }
}

#[cfg(test)]
#[path = "work_name_tests.rs"]
mod tests;
