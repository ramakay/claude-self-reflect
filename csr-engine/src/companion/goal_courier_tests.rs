//! A stand-in for the push, one for each scratch home: no test here reaches a live herdr.
use super::*;
use std::sync::Arc;

pub(in crate::companion) type Fake = Arc<dyn Fn(&Path, &str) + Send + Sync>;
static FAKES: Mutex<BTreeMap<PathBuf, Fake>> = Mutex::new(BTreeMap::new());

pub(super) fn fake_for(keep: &Path) -> Option<Fake> {
    FAKES.lock().unwrap().get(keep).cloned()
}
