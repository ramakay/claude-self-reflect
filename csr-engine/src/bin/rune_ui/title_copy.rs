//! The copy icon after the session's title, on every page. One press puts the title and the full
//! session id on the clipboard, and the Bridge address of a session in a room. The bar says how it
//! ended, and only a clipboard that has the text makes the icon a check: a terminal that was asked
//! to take it (OSC 52, the way over ssh) does not say whether it did.
use super::*;
use csr_engine::companion::clipboard::CopyEnd;

/// The press area. A terminal's cell is 6 to 15 points wide in the view: two of them at least.
pub(super) const WIDE: f32 = 30.;
/// The panel's action icons are this large.
const ICON: f32 = 16.;
const DONE_FOR: Duration = Duration::from_millis(1500);
/// What went wrong stays long enough to be read.
const SAID_FOR: Duration = Duration::from_secs(4);

static COPY: Icon = glyph!("copy", "M11 9H18Q20 9 20 11V18Q20 20 18 20H11Q9 20 9 18V11Q9 9 11 9ZM15 9V6Q15 4 13 4H6Q4 4 4 6V13Q4 15 6 15H9");
static DONE: Icon = glyph!("copied", "M5 12.6L10 17.4L19 7");

#[derive(Clone, Copy, PartialEq)]
enum Said {
    /// Pressed, and the text is on its way.
    Waits,
    Ended(CopyEnd),
    /// Copying is switched off here.
    Off,
}
pub(crate) struct Told {
    said: Said,
    at: Instant,
}
impl Told {
    fn left(&self) -> Duration {
        let stays = match self.said {
            Said::Waits | Said::Ended(CopyEnd::Copied) => DONE_FOR,
            _ => SAID_FOR,
        };
        stays.saturating_sub(self.at.elapsed())
    }
    fn now(said: Said) -> Option<Self> {
        let at = Instant::now();
        Some(Self { said, at })
    }
}

impl State {
    fn copy_session(&mut self) {
        if !self.pane.native_copy_session() {
            self.title_copy = Told::now(Said::Off);
            return self.draw("copy session");
        }
        self.title_copy = Told::now(Said::Waits);
        // In a pane the loop takes the text after this press, and tells `copy_ended`.
        self.finish("copy session");
        if !in_pane() {
            self.notice = None;
            self.copy_ended(if self.copied {
                CopyEnd::Copied
            } else {
                CopyEnd::Failed
            });
        }
    }
    /// The loop's word on the last copy: this icon's, or another one's on the page.
    pub(crate) fn copy_ended(&mut self, end: CopyEnd) {
        let mine = |told: &Told| told.said == Said::Waits;
        if self.title_copy.as_ref().is_some_and(mine) {
            self.title_copy = Told::now(Said::Ended(end));
        } else {
            self.copied = end == CopyEnd::Copied;
            self.notice = match end {
                CopyEnd::Copied => self.notice,
                CopyEnd::Sent => Some("Copy sent"),
                CopyEnd::Failed => Some("Copy failed"),
            };
        }
    }
    /// How long the bar still says how a copy ended.
    pub(crate) fn copy_left(&self) -> Option<Duration> {
        self.title_copy.as_ref().map(Told::left)
    }
}

/// What the bar says of the last copy, and in which ink.
pub(super) fn said(s: &State, p: Palette) -> Option<(&'static str, u32)> {
    let told = s.title_copy.as_ref().filter(|t| !t.left().is_zero())?;
    match told.said {
        Said::Waits => None,
        Said::Ended(CopyEnd::Copied) => Some(("Copied", p.fg)),
        Said::Ended(CopyEnd::Sent) => Some(("Copy sent", p.fg)),
        Said::Ended(CopyEnd::Failed) => Some(("Copy failed", title_line::red(p))),
        Said::Off => Some(("Copy off", title_line::red(p))),
    }
}

pub(super) fn button(s: &State, x: f32, y: f32, tall: f32, p: Palette) -> El {
    let stamp = s.stamp;
    let words = said(s, p).map(|(words, _)| words);
    // In a narrow bar the words may have no room: then the colour alone says that it failed.
    let (mark, ink) = match words {
        Some("Copied") => (&DONE, p.accent),
        Some("Copy failed" | "Copy off") => (&COPY, title_line::red(p)),
        _ => (&COPY, p.dim),
    };
    area(x, y, WIDE, tall)
        .key("title-copy")
        .radius(9.)
        .center()
        .role("button")
        .label(words.unwrap_or("Copy the title and the session id"))
        .focusable(true)
        .hover_fill(c(p.fg, 0.06))
        .child(icon(mark, ICON).color(c(ink, 1.)).a11y_hidden())
        .on_press(move |s: &mut State| {
            if s.stamp == stamp && !s.pane.editing_goal() {
                s.copy_session()
            }
        })
}
