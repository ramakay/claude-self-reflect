//! The Usage card's API lanes block, on top of the vendor columns (the owner: "api lanes added on
//! top"): the credit left on the title row, one bar of the credit (spent, the running workers'
//! caps, left), its legend and one figures row. Every figure is `api_credit::Credit`'s: the
//! ledger's sums, or the cost API's when the admin key gives real spend. The month, the tier cap
//! and auto-reload are not on the card: a tap on the block shows them (the API detail).
use super::*;
use crate::companion::api_credit::{Credit, KeyNote};

/// The credit bar's height.
const API_BAR_H: f32 = 8.;

/// `pub(crate)`: the dashboard's plan (visible in `instrument`) holds it.
pub(crate) struct ApiBlock {
    /// No API source is set up: one line, "API lanes off" (Needs you holds the setup step).
    pub(super) off: bool,
    /// "$180.72 left" and " of $200 · by ledger".
    pub(super) left: String,
    pub(super) of: String,
    /// The bar's parts as shares of the credit: spent, and the running workers' caps. None
    /// with no credit amount on record.
    pub(super) bar: Option<(f32, f32)>,
    /// "spent $19.28 · 2 running, up to $26".
    pub(super) legend: String,
    /// "Today $4.10 · 7 days $19.28 · runs out in 56 d*".
    pub(super) figures: String,
    /// The API detail a tap on the block shows: today's API rows (month, tier cap, reload).
    pub(super) detail: String,
    /// The fit keeps the legend and the figures rows; the title row and the bar always stay.
    pub(super) full: bool,
}

/// "$26" for whole dollars, else "$26.40".
pub(super) fn dollars(x: f64) -> String {
    if (x - x.round()).abs() < 0.005 {
        format!("${:.0}", x.round())
    } else {
        format!("${x:.2}")
    }
}

/// When the credit runs out at the week's pace: an estimate, so it carries the `*`.
fn runs_out(left: f64, days: f64) -> String {
    if left <= 0. {
        "used up".into()
    } else if days < 1. {
        "runs out in under 1 d*".into()
    } else {
        format!("runs out in {} d*", days.round() as i64)
    }
}

impl ApiBlock {
    pub(super) fn of(credit: &Credit, detail: String) -> ApiBlock {
        let mut b = ApiBlock {
            off: credit.unconfigured,
            left: String::new(),
            of: String::new(),
            bar: None,
            legend: String::new(),
            figures: String::new(),
            detail,
            full: true,
        };
        if b.off {
            return b;
        }
        let left = credit.left.max(0.);
        let source = match credit.key {
            KeyNote::Connected => "by cost API",
            _ => "by ledger",
        };
        b.left = format!("${left:.2} left");
        let amount = credit.amount.filter(|a| *a > 0.);
        b.of = match amount {
            Some(a) => format!(" of {} \u{b7} {source}", dollars(a)),
            None => format!(" \u{b7} {source}"),
        };
        let mut legend = vec![];
        if let Some(a) = amount {
            let spent = (a - left).max(0.);
            b.bar = Some((
                (spent / a).clamp(0., 1.) as f32,
                (credit.running_caps / a).clamp(0., 1.) as f32,
            ));
            legend.push(format!("spent ${spent:.2}"));
        }
        if credit.active > 0 {
            legend.push(format!(
                "{} running, up to {}",
                credit.active,
                dollars(credit.running_caps)
            ));
        }
        b.legend = legend.join(" \u{b7} ");
        b.figures = format!(
            "Today ${:.2} \u{b7} 7 days ${:.2}",
            credit.today, credit.week
        );
        if let Some(days) = credit.days() {
            b.figures
                .push_str(&format!(" \u{b7} {}", runs_out(credit.left, days)));
        }
        b
    }

    /// The block's height: the title row, and unless off, the bar and (when kept) its rows.
    pub(super) fn height(&self, full: bool) -> f32 {
        if self.off {
            return dash_name_line() + S2;
        }
        let rows = if full {
            usize::from(!self.legend.is_empty()) + 1
        } else {
            0
        };
        dash_name_line()
            + if self.bar.is_some() {
                S1 + API_BAR_H + S1
            } else {
                0.
            }
            + rows as f32 * drow()
            + S2
    }

    /// The block's words on one line, as the metrics keep them.
    pub(super) fn words(&self) -> String {
        if self.off {
            return "API lanes off".into();
        }
        let mut out = format!("API lanes {}{}", self.left, self.of);
        for part in [&self.legend, &self.figures] {
            if self.full && !part.is_empty() {
                out.push(' ');
                out.push_str(part);
            }
        }
        out
    }
}

/// Draw the block from `at`; returns the y under it.
pub(super) fn draw(
    c: &mut Canvas,
    f: &Fonts,
    t: &Tokens,
    b: &ApiBlock,
    at: f32,
    dash: &mut Dash,
) -> f32 {
    let name_st = sans(dash_name(), t.medium);
    let bold_st = sans(theme::row_caption_size(), t.bold);
    let caption = sans(theme::row_caption_size(), t.regular);
    let base = at + f.cap(name_st);
    let name_w = c.text(f, "API lanes", IX, base, name_st, t.ink, A::L);
    dash.credit_row = Some(b.words());
    if !c.dry {
        c.cuts.push(Cut {
            y: base - 4.,
            size: 8.,
            title: "API lanes",
            full: b.detail.clone(),
            lost: None,
            handed: false,
        });
    }
    if b.off {
        c.text(
            f,
            "off",
            IX + name_w + S2,
            base,
            sans(dash_name(), t.bold),
            t.quiet,
            A::L,
        );
        return at + b.height(b.full);
    }
    // The title row's right end: "$180.72 left" bold, then " of $200 · by ledger" quiet.
    let room = IW - name_w - S2;
    let left_w = f.width(&b.left, bold_st);
    let of = f.fit(&b.of, caption, (room - left_w).max(0.));
    let of_w = c.text(f, &of, IX + IW, base, caption, t.quiet, A::R);
    c.text(f, &b.left, IX + IW - of_w, base, bold_st, t.ink, A::R);
    let mut y = at + dash_name_line();
    if let Some((spent, running)) = b.bar {
        y += S1;
        c.rrect(IX, y, IW, API_BAR_H, 1.5, t.track);
        let spent_w = IW * spent;
        if spent_w > 0.5 {
            c.rrect(IX, y, spent_w, API_BAR_H, 1.5, t.asked);
        }
        // The running workers' caps: hatched amber after the spent part.
        let (x0, run_w) = (IX + spent_w, (IW * running).min(IW - spent_w));
        if run_w > 0.5 {
            let mut hx = x0 - API_BAR_H;
            while hx < x0 + run_w {
                let (a, z) = (hx.max(x0), (hx + API_BAR_H).min(x0 + run_w));
                if z > a {
                    c.line(
                        a,
                        y + API_BAR_H - (a - hx),
                        z,
                        y + API_BAR_H - (z - hx),
                        1.,
                        t.amber,
                    );
                }
                hx += 3.;
            }
        }
        y += API_BAR_H + S1;
    }
    if b.full {
        if !b.legend.is_empty() {
            let mid = y + f.cap(caption) / 2. + 1.;
            let mut x = IX;
            if b.bar.is_some() {
                c.rect(x, mid - 3., 7., 7., t.asked);
                x += 7. + S1;
            }
            let shown = f.fit(&b.legend, caption, IX + IW - x);
            c.text(
                f,
                &shown,
                x,
                y + f.cap(caption) + 1.,
                caption,
                t.quiet,
                A::L,
            );
            y += drow();
        }
        single(
            c,
            f,
            &b.figures,
            IX,
            y + f.cap(caption) + 1.,
            IW,
            theme::row_caption_size(),
            t.ink,
            t,
        );
        y += drow();
    }
    y + S2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> Credit {
        // The owner's screenshot: $200 of credit, $180.72 left, 2 workers with $26 of caps.
        Credit {
            left: 180.72,
            amount: Some(200.),
            active: 2,
            running_caps: 26.,
            week: 19.28,
            today: 4.10,
            ..Default::default()
        }
    }

    #[test]
    fn the_block_says_the_owners_figures_in_ste100_words() {
        let b = ApiBlock::of(&owner(), String::new());
        assert_eq!(b.left, "$180.72 left");
        assert_eq!(b.of, " of $200 \u{b7} by ledger");
        assert_eq!(b.legend, "spent $19.28 \u{b7} 2 running, up to $26");
        // (180.72 - 26) / (19.28 / 7) = 56.2 days.
        assert_eq!(
            b.figures,
            "Today $4.10 \u{b7} 7 days $19.28 \u{b7} runs out in 56 d*"
        );
        let (spent, running) = b.bar.expect("a bar");
        assert!((spent - 0.0964).abs() < 0.001 && (running - 0.13).abs() < 0.001);
        for banned in ["~", "est.", "lasts", "\u{2264}", "ends in", "free"] {
            assert!(!b.words().contains(banned), "banned word {banned}");
        }
    }

    #[test]
    fn no_source_is_one_line_and_no_amount_draws_no_bar() {
        let off = ApiBlock::of(
            &Credit {
                unconfigured: true,
                ..Default::default()
            },
            String::new(),
        );
        assert!(off.off);
        assert_eq!(off.words(), "API lanes off");
        let mut c = owner();
        c.amount = None;
        c.week = 0.;
        let b = ApiBlock::of(&c, String::new());
        assert!(b.bar.is_none());
        assert_eq!(b.of, " \u{b7} by ledger");
        assert_eq!(b.legend, "2 running, up to $26");
        // No spend in seven days: no pace, so no "runs out" figure.
        assert_eq!(b.figures, "Today $4.10 \u{b7} 7 days $0.00");
    }
}
