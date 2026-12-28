//! Parts of `instrument` that know whether the picture panel (`bin/csr-rune.rs`) asks for them:
//! it brings its own card and heading layers, and its own type sizes. In the classic panel every
//! answer here is the plain one.
use super::*;

#[cfg(feature = "rune-native")]
thread_local! {
    static MATERIAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Only the isolated native renderer supplies its own panel and heading layers.
#[cfg(feature = "rune-native")]
pub fn with_native_material<R>(enabled: bool, paint: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            MATERIAL.with(|v| v.set(self.0));
        }
    }
    let _restore = Restore(MATERIAL.with(|v| v.replace(enabled)));
    paint()
}

pub(super) fn study_home() -> bool {
    material()
        && matches!(
            std::env::var("CSR_RUNE_STUDY").as_deref(),
            Ok("tide" | "ember")
        )
}

pub(in crate::companion::render) fn material() -> bool {
    #[cfg(feature = "rune-native")]
    {
        MATERIAL.with(|v| v.get())
    }
    #[cfg(not(feature = "rune-native"))]
    {
        false
    }
}

/// The help card's title line, then its body and caption: size and line of each. Its rows are
/// budgeted with exactly the type that paints them.
pub(super) fn help_type() -> (f32, f32, f32, f32, f32) {
    if tide_type::active() {
        (
            tide_type::HEADING.pane_line(),
            tide_type::BODY.pane_size(),
            tide_type::BODY.pane_line(),
            tide_type::CAPTION.pane_size(),
            tide_type::CAPTION.pane_line(),
        )
    } else {
        (
            theme::TITLE_LINE,
            theme::BODY_SIZE,
            theme::BODY_LINE,
            theme::CAPTION_SIZE,
            theme::CAPTION_LINE,
        )
    }
}

/// What an answer to a dream is called: `label`, or in the journal its own words.
pub(super) fn answer_label<'a>(label: &'a str, answer: &str, journal: bool) -> &'a str {
    match answer {
        _ if !journal => label,
        "helpful" if label.starts_with('y') => "Y  Helpful",
        "helpful" => "1  Helpful",
        "thought_of_it" => "2  Considered",
        "not_relevant" => "3  Not relevant",
        "ask_claude" => "4  Ask the agent",
        _ => label,
    }
}

/// The classic card uses the same stored receipt as the native card.
pub(super) fn dream_delivery_meta(dream: &DreamCard, bits: &mut Vec<String>) {
    if !material() {
        let words = if dream.top["verdict"].is_object() {
            "Answered"
        } else {
            match string(&dream.top["duck"]) {
                "sent" => "Sent",
                "in_prompt" => "In prompt",
                "unsure" => "Not confirmed",
                "expired" => "Expired",
                _ => "",
            }
        };
        if !words.is_empty() {
            bits.push(words.into());
        }
    }
    if dream.handed > 0 {
        bits.push(format!("{} requests, delivery not confirmed", dream.handed));
    }
}

pub(super) fn starter_questions() -> [(&'static str, &'static str); 8] {
    [
        (
            "What did we decide about this repo?",
            "Find a decision and its source session.",
        ),
        (
            "What was unfinished last time?",
            "Recover the next steps from earlier work.",
        ),
        (
            "Why did we change this file?",
            "Follow the conversation behind the code.",
        ),
        (
            "Where did we fix this bug before?",
            "Find earlier attempts and the final fix.",
        ),
        (
            "What did I ask the agent to remember?",
            "Look up saved instructions and preferences.",
        ),
        (
            "Show the history of this function.",
            "Find prior edits and their context.",
        ),
        (
            "What changed in the last session?",
            "Review the session's evidenced work.",
        ),
        (
            "Which approach did we reject?",
            "Retrieve alternatives and their reasons.",
        ),
    ]
}

/// "Try a question" with as many starter questions as fit between `cursor` and `bottom`.
pub(super) fn starter_cards(
    canvas: &mut Canvas,
    f: &Fonts,
    mut cursor: f32,
    bottom: f32,
    t: &Tokens,
) {
    let (body_size, body_line, caption_size, caption_line) =
        if tide_type::active() && tide_type::journal() {
            (
                theme::row_body_size(),
                theme::row_body_line(),
                theme::row_caption_size(),
                theme::row_caption_line(),
            )
        } else {
            (
                theme::BODY_SIZE,
                theme::BODY_LINE,
                theme::CAPTION_SIZE,
                theme::CAPTION_LINE,
            )
        };
    let title = heading(t);
    let body = sans(body_size, t.regular);
    let caption = sans(caption_size, t.regular);
    if bottom - cursor < theme::TITLE_LINE + S3 + body_line + caption_line {
        return;
    }
    label(
        canvas,
        f,
        "Try a question",
        IX,
        cursor + f.cap(title),
        theme::TITLE_SIZE,
        t.ink,
        t.bold,
    );
    cursor += theme::TITLE_LINE + S3;
    for (question, hint) in starter_questions() {
        if cursor + body_line + caption_line > bottom {
            break;
        }
        single(
            canvas,
            f,
            question,
            IX,
            cursor + f.cap(body),
            IW,
            body_size,
            t.ink,
            t,
        );
        single(
            canvas,
            f,
            hint,
            IX,
            cursor + body_line + f.cap(caption),
            IW,
            caption_size,
            t.quiet,
            t,
        );
        cursor += body_line + caption_line + S3;
    }
}
