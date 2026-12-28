//! Tells the owner's sessions that the room's goals changed, after a change made in the panel.
//!
//! `goals_changed` may wait some seconds on herdr, so it runs on a thread of its own: not on the
//! one that reads keys, nor on the one that writes answers. It reads the store when it runs. One
//! call after several quick changes therefore sends the last state, and the session that is told
//! pays for one turn, not for each click. A panel that ends before the call loses nothing: the
//! session's next prompt brings its goals anyway.
use crate::bridge::goals::delivery::goals_changed;
use std::{
    collections::BTreeMap,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

/// The goals are told once they have been left alone for this long.
const GATHER: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 1500 });

type Room = (PathBuf, String);
/// The rooms a thread is at work for, and whether one changed since that thread last looked.
static AT_WORK: Mutex<BTreeMap<Room, bool>> = Mutex::new(BTreeMap::new());

fn at_work() -> MutexGuard<'static, BTreeMap<Room, bool>> {
    AT_WORK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A change is in the store. Returns at once.
pub(super) fn changed(keep: &Path, room: &str) {
    let key = (keep.to_path_buf(), room.to_owned());
    {
        let mut rooms = at_work();
        if let Some(again) = rooms.get_mut(&key) {
            *again = true;
            return;
        }
        rooms.insert(key.clone(), false);
    }
    let mine = key.clone();
    let thread = std::thread::Builder::new().name("goal-courier".into());
    if thread.spawn(move || carry(&mine)).is_err() {
        at_work().remove(&key);
    }
}

fn carry(key: &Room) {
    // Whether it changed since the last look; the next look starts now.
    let again = || std::mem::take(at_work().entry(key.clone()).or_default());
    loop {
        std::thread::sleep(GATHER);
        if again() {
            continue;
        }
        // A panic in there must not leave the room marked as at work for good.
        let _ = catch_unwind(AssertUnwindSafe(|| tell(&key.0, &key.1)));
        let mut rooms = at_work();
        if rooms.get(key) != Some(&true) {
            rooms.remove(key);
            return;
        }
        // A change during the push: the store has moved on, so tell that too.
        rooms.insert(key.clone(), false);
    }
}

fn tell(keep: &Path, room: &str) {
    #[cfg(test)]
    if let Some(fake) = tests::fake_for(keep) {
        return fake(keep, room);
    }
    goals_changed(keep, room);
}

#[cfg(test)]
#[path = "goal_courier_tests.rs"]
pub(super) mod tests;
