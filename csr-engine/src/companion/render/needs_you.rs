//! The Usage card's "Needs you" strip, at the card's foot: at most three items, the most urgent
//! first, each the condition and the one action that clears it. An item with no action is not
//! here (the figure rows say "by ledger" or "unknown" instead). Silent faults go first, then:
//! 1. the API credit is used up or runs out in 3 days or less,
//! 2. the API lanes have no key,
//! 3. the Console reading needs the user (expired session, no billing role, organization not
//!    found, no answer): the action is `csr-engine companion api setup --console`,
//! 4. Anthropic rejected the admin key (the admin key is Keychain `csr-anthropic-admin`, which
//!    `csr-engine companion api setup` does not touch),
//! 5. the CSR daemon is down.
use super::*;
use crate::bridge::api_source::SETUP;
use crate::bridge::item::Provider;
use crate::companion::api_credit::{Credit, KeyNote, WARN_DAYS};
use crate::companion::vendor_copy;

/// The most items the strip holds.
pub(super) const MAX_ITEMS: usize = 3;
/// The most lines one item wraps to.
const ITEM_LINES: usize = 2;
const ICON_W: f32 = 18.;

pub(super) fn covers_daemon_down(line: &str) -> bool {
    line.starts_with("The CSR daemon is down.") || line.starts_with("Daemon failing ")
}

/// Vendor-aware strip items, naming the active session's vendor in actions.
pub(in crate::companion::render) fn items_for(
    credit: Option<&Credit>,
    status: Option<&str>,
    fault_lines: &[String],
    provider: Provider,
) -> Vec<String> {
    let who = vendor_copy::vendor_name(provider);
    let mut out: Vec<_> = fault_lines.iter().take(MAX_ITEMS).cloned().collect();
    if out.len() == MAX_ITEMS {
        return out;
    }
    if let Some(credit) = credit.filter(|c| !c.unconfigured) {
        let days = credit.days();
        if credit.left <= 0. || days.is_some_and(|d| d <= WARN_DAYS) {
            let what = match days {
                _ if credit.left <= 0. => "API credit is used up.".to_owned(),
                Some(d) if d < 1. => "API credit runs out in under 1 d.".to_owned(),
                Some(d) => format!("API credit runs out in {} d.", d.round() as i64),
                None => "API credit is used up.".to_owned(),
            };
            // `api setup --credit` records the new amount in credit.json, which the "left"
            // figure counts down from (api_setup.rs `write_credit`).
            out.push(format!(
                "{what} Add credit in the Claude Console. Then run: {SETUP} --credit <USD>"
            ));
        }
    }
    if credit.is_some_and(|c| c.unconfigured) {
        out.push(format!("API lanes have no key. Run: {SETUP}"));
    }
    // The Console reading's own states (expired session, no billing role, org not found, no
    // answer and no young figure): each with the setup step that clears it.
    out.extend(credit.and_then(|c| c.console.needs.clone()));
    if credit.is_some_and(|c| matches!(c.key, KeyNote::Rejected(_))) {
        out.push(format!(
            "Anthropic rejected the admin key. Tell {who}: fix my admin key."
        ));
    }
    if status.is_some_and(|s| s.contains("daemon down"))
        && !fault_lines.iter().any(|line| covers_daemon_down(line))
    {
        out.push(format!(
            "The CSR daemon is down. Tell {who}: start the CSR daemon."
        ));
    }
    out.truncate(MAX_ITEMS);
    out
}

/// Each item's lines at the strip's width.
pub(super) fn lines(f: &Fonts, items: &[String], t: &Tokens) -> Vec<Vec<String>> {
    let st = sans(theme::row_caption_size(), t.regular);
    items
        .iter()
        .map(|item| {
            let mut ls = f.wrap(item, st, IW - ICON_W);
            if ls.len() > ITEM_LINES {
                let tail = ls[ITEM_LINES - 1..].join(" ");
                ls.truncate(ITEM_LINES - 1);
                ls.push(f.fit(&tail, st, IW - ICON_W));
            }
            ls
        })
        .collect()
}

/// The strip's height: its title row and every item's lines; 0 when it is empty.
pub(super) fn height(lines: &[Vec<String>]) -> f32 {
    if lines.is_empty() {
        return 0.;
    }
    S2 + drow() + lines.iter().map(Vec::len).sum::<usize>() as f32 * drow() + S1
}

/// Draw the strip from `at`; returns the y under it.
pub(super) fn draw(
    c: &mut Canvas,
    f: &Fonts,
    t: &Tokens,
    lines: &[Vec<String>],
    at: f32,
    dash: &mut Dash,
) -> f32 {
    if lines.is_empty() {
        return at;
    }
    let title_st = sans(theme::row_caption_size(), t.bold);
    let st = sans(theme::row_caption_size(), t.regular);
    let mut y = at + S2;
    c.text(
        f,
        "Needs you",
        IX,
        y + f.cap(title_st) + 1.,
        title_st,
        t.amber,
        A::L,
    );
    y += drow();
    for item in lines {
        let base = y + f.cap(st) + 1.;
        c.icon(f, Icon::CircleAlert, IX, base, 12., 10., t.amber);
        for (i, line) in item.iter().enumerate() {
            c.text(
                f,
                line,
                IX + ICON_W,
                base + i as f32 * drow(),
                st,
                t.ink,
                A::L,
            );
        }
        dash.needs_you.push(item.join(" "));
        y += item.len() as f32 * drow();
    }
    y + S1
}
