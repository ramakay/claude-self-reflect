//! Keys as the drawing framework reports them, handed to the panel's view. The panel itself gets
//! its keys from the terminal (`rune_ui/pane_mode.rs`); the tests press through the framework.
use super::*;
use rune::KeyEvent;

pub(crate) fn interrupt(e: &KeyEvent) -> bool {
    e.mods.ctrl
        && !e.mods.alt
        && (matches!(e.key, Key::Command('c'))
            || matches!(&e.key,Key::Text(t) if t=="c" || t=="\u{3}"))
}
pub(crate) fn input(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if interrupt(e) {
        tx.quit();
        return true;
    }
    if e.is_command_chord() {
        return false;
    }
    if s.evidence.is_some() && matches!(e.key, Key::PageUp | Key::PageDown) {
        return false;
    }
    let now = Instant::now();
    let typing = s
        .last_key
        .replace(now)
        .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(1));
    let folded;
    let k = match &e.key {
        Key::Text(t) if s.pane.editing_goal() => {
            // Text commits may contain several scalars. Never interpret their contents as actions.
            if !s.pane.native_goal_context_current() {
                s.draw("goal source changed");
                return true;
            }
            if !t.is_empty() && t.len() <= 4096 && !t.chars().any(char::is_control) {
                for ch in t.chars() {
                    s.pane.key(&ch.to_string());
                }
                s.finish("key");
            }
            return true;
        }
        Key::Text(t) if t.chars().count() != 1 => return false,
        Key::Text(t) if matches!(t.as_str(), "G" | "T" | "N" | "B") => t.as_str(),
        Key::Text(t) => {
            folded = t.to_lowercase();
            folded.as_str()
        }
        Key::Enter => "enter",
        Key::Backspace => "backspace",
        Key::Escape => "escape",
        Key::Up => "up",
        Key::Down => "down",
        Key::Left => "left",
        Key::Right => "right",
        Key::Tab => {
            if e.mods.shift {
                "shift+tab"
            } else {
                "tab"
            }
        }
        Key::PageUp => {
            s.pane.scroll(-8);
            s.draw("page");
            return true;
        }
        Key::PageDown => {
            s.pane.scroll(8);
            s.draw("page");
            return true;
        }
        _ => return false,
    };
    if k == "q" {
        if typing {
            return true;
        }
        if !s.pane.key(k) {
            tx.quit()
        } else {
            s.finish("key")
        }
    } else {
        s.key(k)
    }
    true
}
