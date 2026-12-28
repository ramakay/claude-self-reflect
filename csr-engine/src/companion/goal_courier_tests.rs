//! A stand-in for the push, one for each scratch home: no test here reaches a live herdr.
use super::*;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Instant;

pub(in crate::companion) type Fake = Arc<dyn Fn(&Path, &str) + Send + Sync>;
static FAKES: Mutex<BTreeMap<PathBuf, Fake>> = Mutex::new(BTreeMap::new());

pub(in crate::companion) fn use_fake(keep: &Path, fake: Fake) {
    FAKES.lock().unwrap().insert(keep.to_path_buf(), fake);
}
pub(super) fn fake_for(keep: &Path) -> Option<Fake> {
    FAKES.lock().unwrap().get(keep).cloned()
}

/// Until `done`, or fail.
pub(in crate::companion) fn until(what: &str, done: impl Fn() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// Long enough for a call that should not come.
pub(in crate::companion) fn quiet_for_a_while() {
    std::thread::sleep(GATHER * 4);
}

#[test]
fn quick_changes_are_told_once_and_one_during_the_push_is_told_after_it() {
    let keep = Path::new("/scratch/courier");
    let calls = Arc::new(AtomicUsize::new(0));
    let open = Arc::new(Mutex::new(()));
    let (counted, door) = (calls.clone(), open.clone());
    use_fake(
        keep,
        Arc::new(move |_, room| {
            assert_eq!(room, "room");
            counted.fetch_add(1, Ordering::SeqCst);
            drop(door.lock());
        }),
    );
    let count = || calls.load(Ordering::SeqCst);
    let shut = open.lock().unwrap();
    let from = Instant::now();
    for _ in 0..3 {
        changed(keep, "room");
    }
    assert!(from.elapsed() < GATHER, "the caller does not wait");
    until("the first push", || count() == 1);
    // The push hangs. What changes now is told by a second one, and only one.
    changed(keep, "room");
    changed(keep, "room");
    quiet_for_a_while();
    assert_eq!(count(), 1);
    drop(shut);
    until("the second push", || count() == 2);
    quiet_for_a_while();
    assert_eq!(count(), 2);
    // At rest again: a new change starts a new thread.
    until("rest", || {
        !at_work().contains_key(&(keep.to_path_buf(), "room".to_owned()))
    });
    changed(keep, "room");
    until("the third push", || count() == 3);
}

#[test]
fn a_push_that_panics_does_not_end_the_deliveries() {
    let keep = Path::new("/scratch/courier-panics");
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    use_fake(
        keep,
        Arc::new(move |_, _| {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("a test asked this push to fail");
            }
        }),
    );
    changed(keep, "room");
    until("the push that fails", || calls.load(Ordering::SeqCst) == 1);
    until("rest", || {
        !at_work().contains_key(&(keep.to_path_buf(), "room".to_owned()))
    });
    changed(keep, "room");
    until("the next push", || calls.load(Ordering::SeqCst) == 2);
}
