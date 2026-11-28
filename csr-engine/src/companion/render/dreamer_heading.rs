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

    let carried = if c.dream.carried {
        f.width("CARRIED", caption) + S3
    } else {
        0.
    };
    let title = f.fit(dreamer_title(c), title_style, left - IX - S2 - carried);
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
            left - S2 - x,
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
