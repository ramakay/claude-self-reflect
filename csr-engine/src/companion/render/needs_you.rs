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

/// The strip's items, most urgent first. `status` is the CSR status line (`csr_status`).
#[cfg(test)]
pub(in crate::companion::render) fn items(
    credit: Option<&Credit>,
    status: Option<&str>,
    fault_lines: &[String],
) -> Vec<String> {
    items_for(credit, status, fault_lines, Provider::Claude)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn credit(left: f64, week: f64) -> Credit {
        Credit {
            left,
            amount: Some(200.),
            week,
            ..Default::default()
        }
    }

    #[test]
    fn each_item_names_the_action_that_clears_it_in_the_fixed_order() {
        // Two days of credit, a rejected admin key and the daemon down: the credit first.
        let mut c = credit(10., 35.);
        c.key = KeyNote::Rejected("usr".into());
        let got = items(Some(&c), Some("CSR: daemon down"), &[]);
        assert_eq!(got.len(), 3);
        assert_eq!(
            got[0],
            format!(
                "API credit runs out in 2 d. Add credit in the Claude Console. Then run: {SETUP} --credit <USD>"
            )
        );
        assert_eq!(
            got[1],
            "Anthropic rejected the admin key. Tell Claude: fix my admin key."
        );
        assert_eq!(
            got[2],
            "The CSR daemon is down. Tell Claude: start the CSR daemon."
        );
        // The admin key is not fixed by the API key's setup step.
        assert!(!got[1].contains(SETUP));
        for item in &got {
            assert!(
                item.contains("Run:") || item.contains("run:") || item.contains("Tell Claude:"),
                "every item has its action"
            );
            for banned in ["~", "est.", "lasts", "\u{2264}", "ends in"] {
                assert!(!item.contains(banned), "banned word {banned}");
            }
        }
    }

    #[test]
    fn a_console_state_that_needs_the_user_is_an_item_with_the_console_setup_step() {
        use crate::companion::api_credit::ConsoleNote;
        use crate::companion::console_balance::SETUP as CONSOLE_SETUP;
        let mut c = credit(180.72, 19.28);
        c.console = ConsoleNote {
            needs: Some(format!("Console session expired. Run: {CONSOLE_SETUP}")),
            ..Default::default()
        };
        let got = items(Some(&c), None, &[]);
        assert_eq!(
            got,
            vec![format!("Console session expired. Run: {CONSOLE_SETUP}")]
        );
        assert!(got[0].ends_with("api setup --console"));
        // No need, no item.
        c.console.needs = None;
        assert!(items(Some(&c), None, &[]).is_empty());
    }

    #[test]
    fn no_key_is_one_item_and_plenty_of_credit_is_none() {
        let off = Credit {
            unconfigured: true,
            ..Default::default()
        };
        assert_eq!(
            items(Some(&off), None, &[]),
            vec![format!("API lanes have no key. Run: {SETUP}")]
        );
        // 56 days of credit, a missing admin key (ledger spend is a valid source): nothing.
        let mut c = credit(180.72, 19.28);
        c.key = KeyNote::Missing;
        assert!(items(Some(&c), Some("CSR check amber"), &[]).is_empty());
        assert!(items(None, None, &[]).is_empty());
        // Used up.
        assert!(items(Some(&credit(0., 10.)), None, &[])[0].starts_with("API credit is used up."));
    }

    #[test]
    fn a_daemon_fault_leads_the_strip_and_replaces_the_daemon_down_item() {
        let faults = ["Daemon failing 2 m (no access). Run: csr-engine status --deep".into()];
        let got = items(Some(&credit(0., 10.)), Some("CSR: daemon down"), &faults);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], faults[0]);
        assert!(got[1].starts_with("API credit is used up."));
    }

    #[test]
    fn fault_lines_use_the_same_three_slots_as_existing_items() {
        let faults = ["Bridge failing".into(), "Claude 7d stale".into()];
        let mut c = credit(0., 10.);
        c.key = KeyNote::Rejected("usr".into());
        let got = items(Some(&c), Some("CSR: daemon down"), &faults);
        assert_eq!(got.len(), 3);
        assert_eq!(got[..2], faults);
        assert!(got[2].starts_with("API credit is used up."));

        let faults = [
            "First".into(),
            "Second".into(),
            "Third".into(),
            "Fourth".into(),
        ];
        assert_eq!(items(None, None, &faults), faults[..3]);
    }

    #[test]
    fn vendor_actions_name_codex_and_agy() {
        let mut c = credit(180.72, 19.28);
        c.key = KeyNote::Rejected("usr".into());
        for (p, who) in [(Provider::Codex, "Codex"), (Provider::Agy, "agy")] {
            let got = items_for(Some(&c), Some("CSR: daemon down"), &[], p);
            assert!(got[0].contains(&format!("Tell {who}: fix my admin key.")));
            assert!(got[1].contains(&format!("Tell {who}: start the CSR daemon.")));
            assert!(!got.iter().any(|l| l.contains("Claude")));
            assert!(covers_daemon_down(&got[1]));
        }
    }
}
