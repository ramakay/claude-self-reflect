//! The scroll that wakes a resting pane, carried over the exec into the ordinary pane.
//!
//! A resting pane (`dormant.rs`) reads the bytes that woke it and whatever follows them, and
//! hands them to the `--watch` image it execs in [`VARIABLE`], hex-encoded. The new image takes
//! them out of its environment once, at start, before any thread runs ([`take_from_env`]), so a
//! later exec of its own (a rest, a new engine, a new session) never carries them again: each
//! is delivered exactly once. The watch loop replays them after its first frame is on screen,
//! as if they had been scrolled then.
//!
//! What is replayed: scrolls, as scrolled. Everything else only wakes. A key is dropped: the
//! person pressed it on the resting card, and on the new frame a key can open an item, answer a
//! dream, dismiss an item or send text into the Claude pane, none of which they could see yet.
//! A click is dropped (it was on the card, not on what the first frame draws at that spot), and
//! so is a focus report. [`parse`] still reads keys, arrows, the terminal's own string replies and
//! old-style mouse reports whole, so a scroll after them is found and none of their bytes turns
//! into a scroll.

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use std::{collections::VecDeque, io, sync::Mutex};

/// Where the resting pane puts the bytes for the exec back.
pub const VARIABLE: &str = "CSR_PANE_WAKE_INPUT";
/// The most bytes carried: a few keystrokes' worth.
pub const MOST: usize = 256;

static TAKEN: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// The value for [`VARIABLE`]: the bytes, hex-encoded, at most [`MOST`] of them.
pub fn encode(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(MOST)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The bytes [`encode`] wrote; None for text that is not that.
pub fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || text.len() > 2 * MOST {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Read [`VARIABLE`] and take it out of the environment. Call once, before any thread starts.
pub fn take_from_env() {
    let Some(text) = std::env::var_os(VARIABLE) else {
        return;
    };
    std::env::remove_var(VARIABLE);
    let bytes = text.to_str().and_then(decode_hex).unwrap_or_default();
    *TAKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes);
}

/// The events to replay, once: empty on every later call.
pub fn take_events() -> Vec<Event> {
    let bytes = TAKEN.lock().unwrap_or_else(|e| e.into_inner()).take();
    bytes.map(|b| replayed(&b)).unwrap_or_default()
}

/// The events in `bytes` that are replayed: the scrolls. A key, a click or a focus report only
/// wakes (see the module notes).
pub fn replayed(bytes: &[u8]) -> Vec<Event> {
    parse(bytes)
        .into_iter()
        .filter(|event| {
            matches!(event, Event::Mouse(m) if matches!(
                m.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ))
        })
        .collect()
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

/// The terminal input a pane in raw mode with mouse and focus reports on can get: keys, arrows,
/// SGR mouse reports and focus reports. Anything else is skipped.
pub fn parse(bytes: &[u8]) -> Vec<Event> {
    let mut out = vec![];
    let mut rest = bytes;
    while let Some(&first) = rest.first() {
        if first == 0x1b {
            if let Some(after) = rest.strip_prefix(b"\x1b[<") {
                let end = after.iter().position(|b| matches!(b, b'M' | b'm'));
                let Some(end) = end else { break };
                out.extend(sgr_mouse(&after[..end], after[end] == b'M'));
                rest = &after[end + 1..];
                continue;
            }
            if let Some(after) = rest.strip_prefix(b"\x1b[M") {
                // The old X10 mouse report: three raw bytes, which are not keys.
                let Some(after) = after.get(3..) else { break };
                rest = after;
                continue;
            }
            if let Some(after) = string_report(rest) {
                rest = after;
                continue;
            }
            if let Some(after) = rest.strip_prefix(b"\x1b[") {
                let end = after.iter().position(|b| (0x40..=0x7e).contains(b));
                let Some(end) = end else { break };
                let code = match (&after[..end], after[end]) {
                    (b"", b'A') => Some(key(KeyCode::Up, KeyModifiers::NONE)),
                    (b"", b'B') => Some(key(KeyCode::Down, KeyModifiers::NONE)),
                    (b"", b'C') => Some(key(KeyCode::Right, KeyModifiers::NONE)),
                    (b"", b'D') => Some(key(KeyCode::Left, KeyModifiers::NONE)),
                    (b"", b'Z') => Some(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
                    (b"", b'I') => Some(Event::FocusGained),
                    (b"", b'O') => Some(Event::FocusLost),
                    _ => None,
                };
                out.extend(code);
                rest = &after[end + 1..];
                continue;
            }
            if let Some(after) = rest.strip_prefix(b"\x1bO") {
                // SS3: the arrows in application-cursor mode; anything else is skipped.
                let Some(&last) = after.first() else { break };
                let code = match last {
                    b'A' => Some(KeyCode::Up),
                    b'B' => Some(KeyCode::Down),
                    b'C' => Some(KeyCode::Right),
                    b'D' => Some(KeyCode::Left),
                    _ => None,
                };
                out.extend(code.map(|code| key(code, KeyModifiers::NONE)));
                rest = &after[1..];
                continue;
            }
            match rest.get(1) {
                // Alt and a key: one event, never an Esc and then the key.
                Some(&next) if next != 0x1b => {
                    let len = utf8_len(next).min(rest.len() - 1);
                    let c = std::str::from_utf8(&rest[1..1 + len])
                        .ok()
                        .and_then(|s| s.chars().next());
                    out.extend(c.map(|c| key(KeyCode::Char(c), KeyModifiers::ALT)));
                    rest = &rest[1 + len.max(1)..];
                }
                _ => {
                    out.push(key(KeyCode::Esc, KeyModifiers::NONE));
                    rest = &rest[1..];
                }
            }
            continue;
        }
        let (event, used) = match first {
            b'\t' => (Some(key(KeyCode::Tab, KeyModifiers::NONE)), 1),
            b'\r' | b'\n' => (Some(key(KeyCode::Enter, KeyModifiers::NONE)), 1),
            0x01..=0x1a => {
                let c = char::from(b'a' + first - 1);
                (Some(key(KeyCode::Char(c), KeyModifiers::CONTROL)), 1)
            }
            _ => {
                let len = utf8_len(first).min(rest.len());
                let c = std::str::from_utf8(&rest[..len])
                    .ok()
                    .and_then(|s| s.chars().next());
                (
                    c.map(|c| key(KeyCode::Char(c), KeyModifiers::NONE)),
                    len.max(1),
                )
            }
        };
        out.extend(event);
        rest = &rest[used..];
    }
    out
}

/// What follows a terminal's own string reply (OSC, DCS, APC, PM, SOS: `ESC` and one of `] P _ ^ X`,
/// up to `ESC \` or BEL), none of it keys. None when `bytes` does not start with one. One that
/// never ends (cut off, or Alt and a key) takes the rest with it: nothing after it is replayed.
fn string_report(bytes: &[u8]) -> Option<&[u8]> {
    let body = match bytes {
        [0x1b, b']' | b'P' | b'_' | b'^' | b'X', body @ ..] => body,
        _ => return None,
    };
    let end = body.iter().enumerate().find_map(|(i, &b)| match b {
        0x07 => Some(i + 1),
        0x1b if body.get(i + 1) == Some(&b'\\') => Some(i + 2),
        _ => None,
    });
    Some(&body[end.unwrap_or(body.len())..])
}

fn utf8_len(first: u8) -> usize {
    match first {
        0xf0..=0xf7 => 4,
        0xe0..=0xef => 3,
        0xc0..=0xdf => 2,
        _ => 1,
    }
}

/// One SGR mouse report: `button;column;row`, 1-based, pressed (`M`) or released (`m`).
fn sgr_mouse(body: &[u8], pressed: bool) -> Option<Event> {
    let text = std::str::from_utf8(body).ok()?;
    let mut fields = text.split(';').map(str::parse::<u16>);
    let (button, column, row) = (
        fields.next()?.ok()?,
        fields.next()?.ok()?,
        fields.next()?.ok()?,
    );
    // The modifier bits come off before the button is read: 69 is Shift and wheel down, 80 is
    // Ctrl and wheel up. Motion (32) stays in, so a drag is still no button.
    let mut modifiers = KeyModifiers::NONE;
    for (bit, modifier) in [
        (SGR_SHIFT, KeyModifiers::SHIFT),
        (SGR_META, KeyModifiers::ALT),
        (SGR_CTRL, KeyModifiers::CONTROL),
    ] {
        if button & bit != 0 {
            modifiers |= modifier;
        }
    }
    let button = button & !(SGR_SHIFT | SGR_META | SGR_CTRL);
    let kind = match (button, pressed) {
        (64, _) => MouseEventKind::ScrollUp,
        (65, _) => MouseEventKind::ScrollDown,
        (0, true) => MouseEventKind::Down(crossterm::event::MouseButton::Left),
        (0, false) => MouseEventKind::Up(crossterm::event::MouseButton::Left),
        _ => return None,
    };
    Some(Event::Mouse(MouseEvent {
        kind,
        column: column.saturating_sub(1),
        row: row.saturating_sub(1),
        modifiers,
    }))
}

/// The modifier bits of an SGR mouse button code.
const SGR_SHIFT: u16 = 4;
const SGR_META: u16 = 8;
const SGR_CTRL: u16 = 16;

/// How many lines one wheel notch moves the page: up is negative. 0 for anything that is not a
/// wheel. The watch loop and the replay of a scroll that woke the pane both move the page by this.
pub fn scroll_step(kind: MouseEventKind) -> isize {
    match kind {
        MouseEventKind::ScrollUp => -3,
        MouseEventKind::ScrollDown => 3,
        _ => 0,
    }
}

/// Hand `scroll` the wheel report `first` and then, in their order, each one that already waits
/// behind it: in `replay`, then in the terminal (`waiting`, which never blocks). One page then
/// shows them all. A page for each was drawn for as long as the queue lasted, so the panel went on
/// scrolling after the wheel had stopped. A move of the pointer among them does not end the run:
/// the cell of the last one is returned. Any other event ends it and stays next in `replay`.
pub(super) fn wheel_run(
    first: MouseEvent,
    replay: &mut VecDeque<Event>,
    mut waiting: impl FnMut() -> io::Result<Option<Event>>,
    mut scroll: impl FnMut(MouseEvent),
) -> io::Result<Option<(u16, u16)>> {
    let mut pointer = None;
    scroll(first);
    loop {
        let next = match replay.pop_front() {
            Some(event) => Some(event),
            None => waiting()?,
        };
        match next {
            Some(Event::Mouse(m)) if scroll_step(m.kind) != 0 => scroll(m),
            Some(Event::Mouse(m)) if m.kind == MouseEventKind::Moved => {
                pointer = Some((m.column, m.row));
            }
            Some(other) => {
                replay.push_front(other);
                return Ok(pointer);
            }
            None => return Ok(pointer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_of_wheel_reports_ends_at_the_first_key_or_press_and_keeps_the_order() {
        let mouse = |bytes: &[u8]| match parse(bytes).remove(0) {
            Event::Mouse(m) => m,
            other => panic!("{other:?}"),
        };
        let (down, up) = (mouse(b"\x1b[<65;3;4M"), mouse(b"\x1b[<64;3;4M"));
        let moved = MouseEvent {
            kind: MouseEventKind::Moved,
            column: 7,
            ..down
        };
        let key = key(KeyCode::Char('j'), KeyModifiers::NONE);
        // Two wait already, the rest is still in the terminal.
        let mut replay = VecDeque::from([Event::Mouse(down), Event::Mouse(moved)]);
        let mut terminal =
            VecDeque::from([Event::Mouse(up), key.clone(), Event::Mouse(down)].map(Some));
        let mut took = vec![];
        let pointer = wheel_run(
            down,
            &mut replay,
            || Ok(terminal.pop_front().flatten()),
            |m| took.push(m.kind),
        )
        .unwrap();
        use MouseEventKind::{ScrollDown, ScrollUp};
        assert_eq!(took, [ScrollDown, ScrollDown, ScrollUp]);
        assert_eq!(pointer, Some((7, 3)));
        // The key is next, and the report behind it is not read past it.
        assert_eq!(replay, [key]);
        assert_eq!(terminal, [Some(Event::Mouse(down))]);
    }
}
