//! The marker represents membership only. Freshness lives in bridge_sessions.
use crate::companion::private;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub(super) fn ensure(keep: &Path, path: &Path) {
    let Some(dir) = path.parent() else { return };
    if let Ok(parent) = fs::symlink_metadata(dir) {
        if !parent.is_dir() {
            return;
        }
        if parent.mode() & 0o777 == 0o700 && valid(path) {
            return;
        }
    }
    let _ = private::write_atomic(path, "1", keep);
}

fn valid(path: &Path) -> bool {
    // A failed open is not proof of absence. The atomic writer rechecks links.
    let Ok(mut file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    let Ok(m) = file.metadata() else { return false };
    let mut byte = [0];
    m.is_file()
        && m.nlink() == 1
        && m.mode() & 0o7777 == 0o600
        && m.len() == 1
        && file.read_exact(&mut byte).is_ok()
        && byte == *b"1"
}

#[cfg(test)]
mod tests {
    use super::super::{clear_enrolled_marker, enrolled_marker_path, touch_enrolled_marker};
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::SystemTime;

    #[test]
    fn enrollment_is_idempotent_and_repairs_a_missing_or_corrupt_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let path = enrolled_marker_path(root, "s");
        let touch = || touch_enrolled_marker(root, "s");
        touch();
        let old = fs::File::open(&path).unwrap();
        old.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        for _ in 0..100 {
            touch();
        }
        assert_eq!(
            old.metadata().unwrap().ino(),
            fs::metadata(&path).unwrap().ino()
        );
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            SystemTime::UNIX_EPOCH
        );
        fs::write(&path, "0").unwrap();
        touch();
        assert!(valid(&path));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        touch();
        assert!(valid(&path));
        clear_enrolled_marker(root, "s");
        assert!(!path.exists());
        touch();
        assert!(valid(&path));
        clear_enrolled_marker(root, "s");
        let other = root.join("unrelated");
        fs::write(&other, "original").unwrap();
        symlink(&other, &path).unwrap();
        touch();
        assert_eq!(fs::read_to_string(other).unwrap(), "original");
        assert!(path.is_symlink());
    }
}
