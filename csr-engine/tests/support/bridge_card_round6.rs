use super::*;
use csr_engine::companion::render::theme;
use std::io::Write;

// Full lanes use a logo tile above the name. Compact Home uses a small inline mark.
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
    assert!(m
        .text_runs
        .iter()
        .all(|r| !matches!(r.4.as_str(), "Cl" | "Cx" | "Ne" | "Ag")));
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
        let compact = solo && !page;
        let runs = m.text_runs.iter().filter(|r| {
            r.1 >= card.top
                && if compact {
                    r.3 <= card.top + card.height && r.4.starts_with(&format!("{label} · "))
                } else if page {
                    r.1 >= card.top + 44.
                        && r.3 <= card.top + 260.
                        && (r.4 == label
                            || (label == "Claude" && r.4.starts_with("Claude Code"))
                            // The map captions a session by its roster name (T1.6).
                            || (label == "Claude" && r.4.starts_with("claude-"))
                            || (label == "Neon" && r.4.starts_with("AGY (Neon)")))
                } else {
                    r.3 <= card.top + 152.
                        && (r.4 == label
                            || (label == "Claude" && r.4.starts_with("Claude Code"))
                            || (label == "Neon" && r.4.starts_with("AGY (Neon)")))
                }
        });
        let mut marks = 0;
        for r in runs {
            let (left, top, size) = if compact {
                (r.0 - 20., (r.1 + r.3) / 2. - 9., 18.)
            } else if page {
                let cy = if label == "Claude" || solo {
                    card.top + 44. + 36.
                } else {
                    card.top + 44. + 36. + 46. + 30.
                };
                ((r.0 + r.2) / 2. - 16., cy - 16., 32.)
            } else {
                ((r.0 + r.2) / 2. - 16., card.top + 64. - 16., 32.)
            };
            let side = (size * scale).ceil() as u32;
            let x = (offset + left * scale).round() as u32;
            let y = (top * scale).round() as u32;
            let crop = image::imageops::crop_imm(&img, x, y, side, side).to_image();
            let brand_pixel = |p: &image::Rgba<u8>| {
                // The arch interpolates between its stops after downsampling.
                if ink == theme::AGY_BLUE {
                    let rgb = &p.0[..3];
                    rgb.iter().max().unwrap() - rgb.iter().min().unwrap() > 110
                } else {
                    (0..3).all(|i| p[i].abs_diff(ink[i]) < 14)
                }
            };
            let matching = crop.pixels().filter(|p| brand_pixel(p)).count();
            if !compact {
                let x = (offset + (r.0 - 21.) * scale).round() as u32;
                let y = (r.1 * scale).round() as u32;
                let beside = image::imageops::crop_imm(
                    &img,
                    x,
                    y,
                    (17. * scale) as u32,
                    (12. * scale) as u32,
                );
                assert!(
                    !beside.to_image().pixels().any(brand_pixel),
                    "duplicate {label} mark beside the name"
                );
            }
            assert!(
                matching >= 3,
                "{label} at {x},{y} ({theme:?}): {matching} logo pixels"
            );
            marks += 1;
            if !page {
                crops.push(crop)
            }
        }
        assert_eq!(marks, 1, "{label}");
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
fn each_lane_has_one_vendor_mark_in_both_views() {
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
            "neon-denied:rate limit",
            "powered by Neon · reads every 3 min",
        ),
        ("sess-now", "quiet", "powered by Neon · reads every 3 min"),
        ("other", "none", "powered by Neon · reads every 3 min"),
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
    fs::write(room.paths.keep.join("dream-writer"), "claude").unwrap();
    assert!(pane
        .frame(35, 24, NOW)
        .iter()
        .any(|r| text::plain(r).trim_end() == "powered by Neon · dreams Claude"));
    fs::remove_file(room.paths.keep.join("reader")).unwrap();
    assert!(pane
        .frame(35, 24, NOW)
        .iter()
        .any(|r| text::plain(r).trim_end() == "powered by Claude"));
}
