use super::{
    instrument::{label, single, Composition, IW, IX, P},
    instrument_gfx::*,
    theme::{self, Tokens, S2, S3},
    vendor_marks::{self, Vendor},
};
use crate::companion::contract::{dreamer_tag, dreamer_title};

pub(super) fn status(reader: &serde_json::Value) -> &'static str {
    match (
        reader["neon"] == true,
        reader["split"] == true,
        reader["denied"] == true,
    ) {
        (true, true, true) => " · dreams Claude · rate limited",
        (true, true, false) => " · dreams Claude",
        (true, false, true) => " · rate limited",
        (false, _, true) => " · Neon rate limited",
        _ => "",
    }
}

pub(super) fn draw(
    canvas: &mut Canvas,
    f: &Fonts,
    c: &Composition,
    y: f32,
    t: &Tokens,
    compact: bool,
) {
    let title_style = serif(theme::row_title_size(), t.bold);
    let base = y + P + f.cap(title_style);
    let caption = sans(theme::row_caption_size(), t.medium);
    let show_reader = !crate::companion::dreams::says_stopped(&c.offer_notice);
    let limit = if show_reader {
        let reader = format!("{}{}", c.dream.reader, c.dream.reader_status);
        let reader_x = IX + IW - f.width(&reader, caption);
        let size = 18.;
        let prefix = "powered by";
        let prefix_right = reader_x - size - 8.;
        let left = prefix_right - f.width(prefix, caption);
        let vendor = if c.dream.reader == "Neon" {
            Vendor::Antigravity
        } else {
            Vendor::Claude
        };
        canvas.text(f, prefix, prefix_right, base, caption, t.quiet, A::R);
        vendor_marks::before(
            canvas,
            vendor,
            reader_x,
            base - f.cap(caption) / 2.,
            size,
            t,
        );
        canvas.text(f, &reader, reader_x, base, caption, t.quiet, A::L);
        left - S2
    } else {
        IX + IW
    };

    let carried = if c.dream.carried {
        f.width("CARRIED", caption) + S3
    } else {
        0.
    };
    let title = f.fit(dreamer_title(c), title_style, limit - IX - carried);
    label(
        canvas,
        f,
        &title,
        IX,
        base,
        theme::row_title_size(),
        t.ink,
        t.bold,
    );
    let x = IX + f.width(&title, title_style);
    if compact {
        let tag = dreamer_tag(c).unwrap_or("Looks as you work");
        single(
            canvas,
            f,
            &format!(" · {tag}"),
            x,
            base,
            limit - x,
            theme::row_body_size(),
            t.dream,
            t,
        );
    }
    if c.dream.carried {
        label(
            canvas,
            f,
            "CARRIED",
            x + S3,
            base,
            theme::row_caption_size(),
            t.dream,
            t.medium,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::instrument::{draw as draw_pane, Composition, Open};
    use super::super::theme::Theme;
    use serde_json::json;

    #[test]
    fn stopped_heading_omits_powered_by_and_keeps_tag_whole() {
        let now = 1792320000.;
        let data = json!({
            "dreams_on": false,
            "dreams": [],
            "chapter": null,
            "claude_fields": { "dreams_stopped": true },
            "reader": { "neon": true, "split": true, "denied": true },
        });
        let session = json!({ "id": "s", "main": [1], "prompts": [1] });
        let c = Composition::build(&data, &session, now);
        let (_, metrics) =
            draw_pane(&c, 35 * 16, 29 * 34, Theme::Dark, Open::default(), false).unwrap();
        let words = metrics
            .text_runs
            .iter()
            .map(|r| r.4.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(words.contains("Stopped by CSR_NO_DREAMING"), "{words}");
        assert!(!words.contains("powered by"), "{words}");
    }
}
