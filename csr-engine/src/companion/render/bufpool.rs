//! The instrument picture's big buffers, kept from one frame to the next.
//!
//! A frame paints a canvas (about 10 MB at a 35-column pane), resizes it into a second buffer and
//! lays that on a third, which becomes the picture. Allocated and freed every frame, blocks that
//! size are not returned to the system: the allocator keeps them in its large-block cache, and
//! the freed frames sat there as resident memory (69 MB of an idle pane's 207). Here the three
//! come from a short list of buffers the last frame gave back, so an idle pane holds the same
//! few blocks for good. A buffer is looked up by its exact length: a pane resize asks for new
//! sizes, the old ones are dropped as the list turns over, and the list never holds more than
//! [`KEEP`] buffers or [`BYTES`] bytes.
use std::sync::Mutex;

/// Most buffers kept.
const KEEP: usize = 4;
/// Most bytes kept in all.
const BYTES: usize = 48 << 20;
/// Smaller buffers are cheap to allocate and are not kept.
const SMALLEST: usize = 64 << 10;

/// The buffers given back, oldest first.
struct Pool(Mutex<Vec<Vec<u8>>>);

impl Pool {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }
    fn list(&self) -> std::sync::MutexGuard<'_, Vec<Vec<u8>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn take(&self, len: usize) -> Vec<u8> {
        let mut kept = self.list();
        match kept.iter().position(|b| b.len() == len) {
            Some(at) => kept.swap_remove(at),
            None => {
                drop(kept);
                vec![0; len]
            }
        }
    }
    fn keep(&self, buffer: Vec<u8>) {
        if buffer.len() < SMALLEST {
            return;
        }
        let mut kept = self.list();
        kept.push(buffer);
        // The oldest go first.
        while kept.len() > KEEP || kept.iter().map(Vec::len).sum::<usize>() > BYTES {
            kept.remove(0);
        }
    }
}

static FREE: Pool = Pool::new();

/// When a frame last took a buffer, and whether the caches were let go of since. A pane that
/// paints no picture for a while (most of an idle pane's life) need not hold a frame's worth of
/// buffers: they go, and the next picture allocates them again.
#[derive(Default)]
struct Quiet {
    last: Option<std::time::Instant>,
    drained: bool,
}
impl Quiet {
    fn took(&mut self, at: std::time::Instant) {
        self.last = Some(at);
        self.drained = false;
    }
    /// True once per quiet spell: when `quiet` has passed since the last take.
    fn due(&mut self, now: std::time::Instant, quiet: std::time::Duration) -> bool {
        let due = !self.drained
            && self
                .last
                .is_some_and(|at| now.saturating_duration_since(at) >= quiet);
        self.drained |= due;
        due
    }
}
static QUIET: Mutex<Quiet> = Mutex::new(Quiet {
    last: None,
    drained: false,
});
fn quiet() -> std::sync::MutexGuard<'static, Quiet> {
    QUIET.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether no frame has taken a buffer for `quiet`; true once per quiet spell.
pub fn quiet_due(now: std::time::Instant, quiet_for: std::time::Duration) -> bool {
    quiet().due(now, quiet_for)
}

/// Let every kept buffer go.
pub fn drain() {
    FREE.list().clear();
}

/// A buffer of `len` bytes holding whatever the last user left in it: for one that is written
/// all over before it is read.
pub fn take(len: usize) -> Vec<u8> {
    quiet().took(std::time::Instant::now());
    FREE.take(len)
}

/// A buffer of `len` zero bytes, as a new pixmap's are.
pub fn zeroed(len: usize) -> Vec<u8> {
    let mut buffer = take(len);
    buffer.fill(0);
    buffer
}

/// Gives a buffer back for the next frame.
pub fn keep(buffer: Vec<u8>) {
    FREE.keep(buffer);
}
