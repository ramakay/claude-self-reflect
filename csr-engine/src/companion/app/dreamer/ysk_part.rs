//! What the dreamer does about "You should know" (bar T2.5), behind the opt-in `ysk_watch`
//! option and the `CSR_NO_YSK_WATCH` kill switch.
//!
//! Where YSK ran in this session, the look gets the newest of YSK's notes kept for it as a
//! labelled block: context to skip repeats and not contradict, never evidence. Where it did not,
//! the look gets CSR's own "heads up" lens. Either is added to the brief the prompt carries, so
//! no extra model call is made. This is the dreamer loop: the one place, with `csr-engine
//! status`, that reads YSK's store.

use super::out;
use crate::companion::{
    app::state::{config_rows, Options},
    paths::read_json,
    relay::dispatch::Ctx,
    ysk::{self, Presence},
};
use serde_json::json;

/// What a look adds to the brief it prompts with.
#[derive(Debug, Default)]
pub struct Part {
    /// The block or the lens; empty when there is nothing to add.
    pub text: String,
    /// Notes in the block: `Some` on every look with the watch on (the look's `ysk_block`).
    pub block: Option<usize>,
}

impl Part {
    /// `brief` with this part after it.
    pub fn apply(&self, brief: &str) -> String {
        if self.text.is_empty() {
            brief.to_string()
        } else {
            format!("{brief}\n\n{}", self.text)
        }
    }
}

pub async fn for_look(cx: &Ctx) -> Part {
    if !Options::of(&config_rows(cx).await).ysk_watch {
        return Part::default();
    }
    let said = cx.host.call("env.get", vec![json!(ysk::KILL_ENV)]).await;
    let said = said.ok().and_then(|value| value.as_str().map(String::from));
    if ysk::killed_by(said.as_deref()) {
        return Part::default();
    }
    let paths = out(cx).paths();
    if paths.home.as_os_str().is_empty() {
        return Part::default();
    }
    let now = cx.clock.now() / 1000.;
    let store = ysk::read_store(&paths.home);
    ysk::count_misses(&paths.db, store.misses);
    let notes = ysk::newest_ysk(&paths.keep, &cx.sid, now, ysk::BLOCK_NOTES);
    let settings = read_json(&paths.home.join(".claude/settings.json"));
    match ysk::presence(
        &cx.sid,
        &store,
        !notes.is_empty(),
        ysk::enabled_in(&settings),
    ) {
        Presence::Ran => Part {
            text: ysk::block_text(&notes),
            block: Some(notes.len()),
        },
        Presence::NotRun => Part {
            text: ysk::lens_text(),
            block: Some(0),
        },
        // YSK is enabled here but has not shown up in this session yet: CSR neither repeats
        // its notes nor plays its part beside it.
        Presence::Unknown => Part {
            text: String::new(),
            block: Some(0),
        },
    }
}
