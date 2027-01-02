//! What `/csr dreams` says about the dreamer's pacing: `dreamsText` over
//! pace's `pace_text`, read from the session's `pace` and `chapter` rows.
//!
//! Only the reading is here; the numbers, the words and the writes are pace's. A chapter that is
//! missing, another session's or older than two hours is read as a fresh one and not stored, which
//! says what `newChapter` would.

use crate::companion::{
    app::pace::{pace_of, pace_text, Chapter, CHAPTER_MS},
    relay::dispatch::Ctx,
};
use serde_json::Value;

/// The session's chapter as `chapterOf` would find it, without storing the fresh one it would
/// start.
fn chapter_read(cx: &Ctx) -> Chapter {
    let now = cx.clock.now();
    let fresh = Chapter::fresh(&cx.sid, now);
    let Some(Value::Object(row)) = cx.store.get(&cx.sid, "chapter").ok().flatten() else {
        return fresh;
    };
    let live = row["session"] == cx.sid.as_str()
        && row["started"]
            .as_f64()
            .is_some_and(|at| now - at < CHAPTER_MS);
    if !live {
        return fresh;
    }
    let mut base = serde_json::to_value(&fresh).unwrap_or(Value::Null);
    if let Some(fields) = base.as_object_mut() {
        fields.extend(row);
    }
    serde_json::from_value(base).unwrap_or(fresh)
}

/// `dreamsText`: the pace in words, or that dreams are off.
pub fn dreams_text(cx: &Ctx, on: bool) -> String {
    if !on {
        return pace_text(None, None, false);
    }
    pace_text(Some(&pace_of(cx)), Some(&chapter_read(cx)), true)
}
