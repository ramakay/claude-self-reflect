use super::{
    instrument::{label, single, Batch, Composition, IW, IX, P},
    instrument_gfx::*,
    theme::{self, Tokens, S2, S3},
    vendor_marks::{self, Vendor},
};
use crate::companion::contract::{dreamer_tag, dreamer_title};
use crate::companion::dreams;

pub(super) fn reader_label(reader: &serde_json::Value) -> &'static str {
    use crate::companion::neon::routing::Lane;
    match reader["native"].as_str() {
        Some("Codex") => return "Codex",
        Some("agy") => return "agy",
        _ => {}
    }
    match reader.get("lane") {
        Some(value) if value.is_null() => "Reader",
        Some(value) => value
            .as_str()
            .and_then(Lane::parse)
            .map_or("Reader", Lane::label),
        None if reader["neon"] == true => "Neon",
        None => "Claude",
    }
}

fn vendor(reader: &str) -> Vendor {
    match reader {
        "Neon" | "agy" | "Claude via AGY" | "GPT via AGY" => Vendor::Antigravity,
        "Codex Sol" | "Codex" => Vendor::Codex,
        _ => Vendor::Claude,
    }
}

pub(super) fn status(reader: &serde_json::Value) -> String {
    let reason = reader["denied_reason"]
        .as_str()
        .or_else(|| (reader["denied"] == true).then_some("neon-denied:rate limit"));
    if let Some(reason) = reason.and_then(|s| s.strip_prefix("reader-denied:")) {
        return format!(" · {reason}");
    }
    if reader["native"].is_string() {
        return reason
            .and_then(|why| why.split_once(':').map(|(_, text)| format!(" · {text}")))
            .unwrap_or_default();
    }
    crate::companion::neon::reasons::heading_status(
        reader["neon"] == true,
        reader["split"] == true,
        reason,
    )
}

/// Plain-word single-line summary for quiet Home state (never "0 of 20M" or a bare spinner).
pub(super) fn quiet_summary(c: &Composition) -> String {
    if dreams::says_stopped(&c.offer_notice) {
        if let Some(notice) = &c.offer_notice {
            return dreams::status_words(notice, false);
        }
    }
    let reader = if c.dream.reader.is_empty() {
        "Neon"
    } else {
        c.dream.reader
    };
    if reader == "Reader" {
        return format!("Dreamer paused{}", c.dream.reader_status);
    }
    let agent = match c.bridge.card.viewer() {
        crate::bridge::item::Provider::Claude => "Claude",
        crate::bridge::item::Provider::Codex => "Codex",
        crate::bridge::item::Provider::Pi => "Pi",
        crate::bridge::item::Provider::Agy => "AGY",
    };
    let handed = if c.dream.handed == 0 {
        String::new()
    } else if c.dream.handed == 1 {
        format!(" 1 request to {agent}, not confirmed.")
    } else {
        format!(" {} requests to {agent}, not confirmed.", c.dream.handed)
    };
    let base = if c.dream.state == Batch::Dreaming {
        format!("{reader} is reading this session now.{handed}")
    } else if c.dream.looks > 0 {
        let look_word = if c.dream.looks == 1 { "time" } else { "times" };
        if c.dream.none > 0 {
            format!(
                "{reader} looked {} {look_word}; {} found nothing new.{handed}",
                c.dream.looks, c.dream.none
            )
        } else {
            format!("{reader} looked {} {look_word}.{handed}", c.dream.looks)
        }
    } else if !handed.is_empty() {
        format!("{reader} watches as you work.{handed}")
    } else if let Some(notice) = &c.offer_notice {
        dreams::status_words(notice, false)
    } else {
        format!("{reader} watches as you work; no questions yet.")
    };
    base
}

pub(super) fn draw_quiet_banner(
    canvas: &mut Canvas,
    f: &Fonts,
    c: &Composition,
    y: f32,
    h: f32,
    t: &Tokens,
) {
    let cap_size = theme::row_caption_size();
    let st = sans(cap_size, t.medium);
    let stopped = dreams::says_stopped(&c.offer_notice);
    let base = quiet_summary(c);
    let status = c.dream.reader_status.trim();
    let mut x = IX;
    if !stopped && c.dream.reader != "Reader" {
        x += 20.;
        vendor_marks::before(
            canvas,
            vendor(c.dream.reader),
            x,
            y + (h + f.cap(st)) / 2. - f.cap(st) / 2.,
            16.,
            t,
        );
    }
    let avail = IX + IW - x;
    let with_status = if !stopped && c.dream.reader != "Reader" && !status.is_empty() {
        let candidate = format!("{base}{status}");
        if f.width(&candidate, st) <= avail {
            candidate
        } else {
            base
        }
    } else {
        base
    };
    let line_base = y + (h + f.cap(st)) / 2.;
    single(
        canvas,
        f,
        &with_status,
        x,
        line_base,
        avail,
        cap_size,
        if stopped { t.ink } else { t.quiet },
        t,
    );
}

pub(crate) fn status_line(c: &Composition) -> String {
    if let Some(notice) = &c.offer_notice {
        return dreams::status_words(notice, c.dream.state == Batch::Ready);
    }
    if c.offer {
        return String::new();
    }
    match c.dream.state {
        Batch::Nothing if c.dream.looks > 0 => format!(
            "The last look found nothing. {} of {} looks end this way.",
            c.dream.none, c.dream.looks
        ),
        Batch::Nothing if c.dream.look.is_object() => {
            "The dreamer looked; no open what-if remains.".into()
        }
        Batch::Nothing => "No open what-if yet.".into(),
        Batch::Dreaming => {
            let names = crate::companion::array(&c.dream.look["threads"])
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>();
            let age = c.dream.look["at"]
                .as_f64()
                .map(|at| format!("started {} ago", super::instrument::age_span(c.now - at)))
                .unwrap_or_default();
            if names.is_empty() {
                age
            } else {
                format!(
                    "Following {} threads: {} · {age}",
                    names.len(),
                    names.join(", ")
                )
            }
        }
        Batch::Empty => "It asks a what-if from your past sessions.".into(),
        _ => String::new(),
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
        let prefix = if c.dream.reader == "Reader" {
            ""
        } else {
            "powered by"
        };
        let prefix_right = reader_x - size - 8.;
        let left = prefix_right - f.width(prefix, caption);
        if !prefix.is_empty() {
            canvas.text(f, prefix, prefix_right, base, caption, t.quiet, A::R);
            vendor_marks::before(
                canvas,
                vendor(c.dream.reader),
                reader_x,
                base - f.cap(caption) / 2.,
                size,
                t,
            );
        }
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
