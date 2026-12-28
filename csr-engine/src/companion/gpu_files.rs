//! The files Apple's GPU library opens for itself: a cache of compiled drawing programs, shared by
//! every program of this user. A process takes one numbered place in it, four files, and locks
//! them for as long as it has them open. It does not say that they end with the process image. A
//! panel becomes a new image each time it rests, wakes or follows a session, and so it took one
//! place more each time and gave none back. There are 256. After two days of twenty panels all of
//! them were taken, 1.9 GB of them, and every draw had to compile its programs again: 28 s instead
//! of 5 for the same pages.
#[cfg(target_os = "macos")]
use std::os::fd::RawFd;

/// The folder of the cache, in each place macOS keeps it.
#[cfg(target_os = "macos")]
const FOLDER: &[u8] = b"/com.apple.metal/";

/// What this process holds open in the cache.
#[cfg(target_os = "macos")]
pub fn held() -> Vec<RawFd> {
    let Ok(open) = std::fs::read_dir("/dev/fd") else {
        return vec![];
    };
    // Read to the end first: the reading has a descriptor of its own, gone when it is asked for.
    let open: Vec<RawFd> = open
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    open.into_iter()
        .filter(|fd| *fd > libc::STDERR_FILENO && in_cache(*fd))
        .collect()
}
#[cfg(target_os = "macos")]
fn in_cache(fd: RawFd) -> bool {
    let mut path = [0u8; libc::PATH_MAX as usize];
    // SAFETY: `F_GETPATH` writes at most `PATH_MAX` bytes; a closed descriptor is an error.
    if unsafe { libc::fcntl(fd, libc::F_GETPATH, path.as_mut_ptr()) } == -1 {
        return false;
    }
    let len = path.iter().position(|b| *b == 0).unwrap_or(path.len());
    path[..len].windows(FOLDER.len()).any(|part| part == FOLDER)
}

/// After a draw on a new device: its files end with this image, and no program that the panel
/// starts gets them.
pub fn keep_to_this_image() {
    #[cfg(target_os = "macos")]
    for fd in held() {
        // SAFETY: a flag on a descriptor that stays open and stays the library's.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

/// At the start of a panel, before its first draw: whatever is open in the cache came from the
/// image before this one, which may be an older engine. Nobody here knows it, so close it.
pub fn drop_inherited() {
    #[cfg(target_os = "macos")]
    for fd in held() {
        // SAFETY: no GPU library has run in this image yet, so nothing owns these.
        unsafe { libc::close(fd) };
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::fd::IntoRawFd;

    #[test]
    fn a_new_image_gives_back_the_places_it_inherited_and_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let cache = home.path().join("com.apple.metal/32024");
        std::fs::create_dir_all(&cache).unwrap();
        let open = |path: std::path::PathBuf| std::fs::File::create(path).unwrap().into_raw_fd();
        let theirs = open(cache.join("libraries7.list"));
        let ours = open(home.path().join("libraries7.list"));
        let is_open = |fd| unsafe { libc::fcntl(fd, libc::F_GETFD) } != -1;
        // As the library leaves it.
        assert_ne!(unsafe { libc::fcntl(theirs, libc::F_SETFD, 0) }, -1);

        assert_eq!(held(), [theirs]);
        keep_to_this_image();
        assert_eq!(
            unsafe { libc::fcntl(theirs, libc::F_GETFD) },
            libc::FD_CLOEXEC
        );
        assert!(is_open(theirs), "marking closes nothing");

        drop_inherited();
        assert!(!is_open(theirs));
        assert!(is_open(ours));
        unsafe { libc::close(ours) };
    }
}
