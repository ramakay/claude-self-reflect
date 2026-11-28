use super::*;
use csr_engine::companion::render::theme;
use std::io::Write;

// Sample the actual raster directly before every lane name, including the Bridge header.
fn probe(pane: &Pane, page: bool, solo: bool, theme: Theme) {
    let m = pane.instrument_metrics.as_ref().unwrap();
    let card = m
        .cards
        .iter()
        .find(|c| c.title == if page { "Bridge" } else { "Bridge overview" })
        .unwrap();
    let img = image::load_from_memory(&pane.placed[0].png)
        .unwrap()
        .to_rgba8();
    let scale = m.content_width * img.width() as f32 / 605.;
    let offset = m.content_left * img.width() as f32;
    let mut crops = Vec::new();
    for (label, ink) in [
        ("Claude", theme::SPRITE_CLAY),
        (
            "Codex",
            if theme == Theme::Dark {
                theme::CODEX_WHITE
            } else {
                theme::CODEX_BLACK
            },
        ),
        ("Neon", theme::AGY_BLUE),
    ] {
        if page && solo && label == "Codex" {
            continue;
        }
        let label = if solo && !page && label == "Neon" {
            "Gemini"
        } else {
            label
        };
        let runs = m.text_runs.iter().filter(|r| {
            r.1 >= card.top
                && r.3 <= card.top + card.height.min(188.) // header and live strip
                && if !page && solo {
                    r.4.starts_with(&format!("{label} "))
                } else {
                    r.4 == label
                }
        });
        let mut marks = 0;
        for r in runs {
            let side = (22. * scale).ceil() as u32;
            let x = (offset + (r.0 - 23.) * scale).round() as u32;
            let y = (((r.1 + r.3) / 2. - 11.) * scale).round() as u32;
            let crop = image::imageops::crop_imm(&img, x, y, side, side).to_image();
            let matching = crop
                .pixels()
                .filter(|p| {
                    // The arch interpolates between its stops. At header size only a
                    // few pixels reach a stop's exact colour after downsampling.
                    if ink == theme::AGY_BLUE {
                        let rgb = &p.0[..3];
                        rgb.iter().max().unwrap() - rgb.iter().min().unwrap() > 110
                    } else {
                        (0..3).all(|i| p[i].abs_diff(ink[i]) < 14)
                    }
                })
                .count();
            assert!(
                matching >= 3,
                "{label} at {x},{y} ({theme:?}): {matching} logo pixels"
            );
            marks += 1;
            if !page {
                crops.push(crop)
            }
        }
        assert_eq!(marks, if page { 2 } else { 1 }, "{label}");
    }
    if !page && !solo && theme == Theme::Dark {
        if let Some(dir) = std::env::var_os("CSR_BRIDGE_SHOTS_R6") {
            let side = crops[0].height();
            let mut strip = image::RgbaImage::new(side * 3, side);
            for (i, crop) in crops.iter().enumerate() {
                image::imageops::overlay(&mut strip, crop, i64::from(side) * i as i64, 0);
            }
            image::imageops::resize(
                &strip,
                side * 12,
                side * 4,
                image::imageops::FilterType::Nearest,
            )
            .save(Path::new(&dir).join("marks-4x.png"))
            .unwrap();
        }
    }
}

#[test]
fn marks_precede_the_lane_names_in_both_views() {
    set_cell_override(Some((26, 58)));
    for solo in [false, true] {
        let room = Room::new(!solo);
        if !solo {
            room.publish(ItemKind::Task, "Review the pane", true, NOW - 10.);
        }
        for theme in THEMES {
            let mut pane = room.pane(24, theme);
            pane.frame(35, 24, NOW);
            probe(&pane, false, solo, theme);
            pane.key("g");
            pane.frame(35, 24, NOW);
            probe(&pane, true, solo, theme);
        }
        if let Some(dir) = std::env::var_os("CSR_BRIDGE_SHOTS_R6") {
            for rows in ["24", "30"] {
                for (page, keys) in [("home", ""), ("bridge", "g")] {
                    let mode = if solo { "solo" } else { "csr" };
                    let output = Path::new(&dir).join(format!("{mode}-{page}-35x{rows}"));
                    let status = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
                        .env("HOME", &room.paths.home)
                        .env("CSR_COMPANION_CELL", "26x58")
                        .env("CSR_PANE_KEYS", keys)
                        .args([
                            "companion",
                            "pane",
                            "--sid",
                            "sess-now",
                            "--cols",
                            "35",
                            "--rows",
                            rows,
                            "--now",
                            &NOW.to_string(),
                            "--repo",
                        ])
                        .arg(&room.repo)
                        .arg("--png")
                        .arg(&output)
                        .status()
                        .unwrap();
                    assert!(status.success());
                    if page == "home" {
                        for file in ["instrument-text.txt", "screen.txt"] {
                            assert!(fs::read_to_string(output.join(file))
                                .unwrap()
                                .contains("powered by Neon"));
                        }
                    }
                }
            }
        }
    }
    set_cell_override(None);
}

#[test]
fn text_reader_follows_switch_and_last_nonquiet_attempt_in_this_session() {
    let room = Room::new(false);
    let mut pane = room.pane(24, Theme::Dark);
    pane.pixels = false;
    let mut log = fs::OpenOptions::new()
        .append(true)
        .open(room.paths.keep.join("dreams.jsonl"))
        .unwrap();
    for (sid, outcome, expected) in [
        ("other", "neon-denied:busy", "powered by Neon"),
        (
            "sess-now",
            "neon-denied:quota",
            "powered by Neon · rate limited",
        ),
        ("sess-now", "quiet", "powered by Neon · rate limited"),
        ("other", "none", "powered by Neon · rate limited"),
        ("sess-now", "none", "powered by Neon"),
    ] {
        writeln!(
            log,
            "{}",
            json!({"kind":"look","session":sid,"outcome":outcome,"at":NOW})
        )
        .unwrap();
        let rows = pane.frame(35, 24, NOW);
        assert!(
            rows.iter().any(|r| text::plain(r).trim_end() == expected),
            "{rows:?}"
        );
    }
    fs::remove_file(room.paths.keep.join("reader")).unwrap();
    assert!(pane
        .frame(35, 24, NOW)
        .iter()
        .any(|r| text::plain(r).trim_end() == "powered by Claude"));
}
