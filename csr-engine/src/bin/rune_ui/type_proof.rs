//! Text as Rune draws it, for a comparison with CoreText (`tools/ctref.swift`, `tools/typecmp.py`).
use super::*;
use rune::render::{Offscreen, Renderer, OFFSCREEN_FORMAT};
use rune::{Env, Gpu, OpticalSize, TextStyle};
use serde_json::Value;

/// Device pixels each row of a sheet takes.
const ROW: f32 = 120.;

struct Sheet {
    rows: Vec<Value>,
    scale: f32,
}
fn number(row: &Value, key: &str) -> Option<f32> {
    row[key].as_f64().map(|v| v as f32)
}
fn colour(row: &Value, key: &str, other: u32) -> Color {
    let code = row[key]
        .as_str()
        .and_then(|s| u32::from_str_radix(s, 16).ok());
    Color::srgb(code.unwrap_or(other))
}
fn style(row: &Value, scale: f32) -> TextStyle {
    let size = number(row, "px").unwrap_or(40.) / scale;
    let mut style = TextStyle::new(size, number(row, "weight").unwrap_or(400.)).lh(ROW / scale);
    if let Some(points) = number(row, "opsz") {
        style = style.optical_size(points);
    } else if row["opsz"] == "font" {
        style.optical_size = OpticalSize::FontDefault;
    }
    style
}
fn sheet(s: &Sheet, cx: &mut Cx<Sheet>) -> El {
    let (w, h) = cx.window_size();
    let mut root = el().size(w, h).fill(colour(&Value::Null, "", 0xdee5e0));
    for (i, row) in s.rows.iter().enumerate() {
        let y = i as f32 * ROW / s.scale;
        root = root
            .child(
                el().absolute(0., y)
                    .size(w, ROW / s.scale)
                    .fill(colour(row, "bg", 0xdee5e0)),
            )
            .child({
                let words = text(row["text"].as_str().unwrap_or_default().to_owned())
                    .font(style(row, s.scale))
                    .color(colour(row, "fg", 0x1b231f))
                    .absolute(40. / s.scale, y);
                // "halo": colour, opacity and blur, as the panel had it behind some words.
                match row["halo"].as_array().map(Vec::as_slice) {
                    Some([ink, alpha, blur]) => {
                        let ink = colour(&json!({ "ink": ink }), "ink", 0);
                        let alpha = alpha.as_f64().unwrap_or(1.) as f32;
                        words.text_shadow(
                            0.,
                            1.,
                            blur.as_f64().unwrap_or(2.) as f32,
                            ink.alpha(alpha),
                        )
                    }
                    _ => words,
                }
            });
    }
    root
}

/// The mark at several sizes, light above and dark below, to look at: `CSR_TYPE_OUT`-mark.png.
#[test]
#[ignore = "a tool: draws the mark to look at"]
fn draw_the_mark() {
    let scale = 1234. / 556.;
    let mut rt = rune::App::new(AppSpec {
        fonts: letters::FILES,
        families: letters::FAMILIES,
        ..AppSpec::new(
            "Mark",
            (560., 140.),
            || (),
            |_: &(), _: &mut Cx<()>| {
                let mut root = el().size(560., 140.).fill(Color::srgb(0xdee5e0)).child(
                    el().absolute(0., 70.)
                        .size(560., 70.)
                        .fill(Color::srgb(0x252d2a)),
                );
                for (light, y) in [(true, 5.), (false, 75.)] {
                    let mut x = 12.;
                    for size in [28., 32., 36., 40., 44., 56.] {
                        root = root.child(theme::soft::mark(size, light).absolute(x, y));
                        x += size + 22.;
                    }
                }
                root
            },
        )
    })
    .headless_runtime((560., 140.), Env::new(false, scale));
    rt.frame(0.);
    let (w, h) = ((560. * scale) as u32, (140. * scale) as u32);
    let gpu = Gpu::headless();
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    let target = Offscreen::new(&gpu.device, w, h);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
    let out = format!("{}-mark.png", env::var("CSR_TYPE_OUT").unwrap());
    let rgba = target.read(&gpu.device);
    image::save_buffer(out, &rgba, w, h, image::ExtendedColorType::Rgba8).unwrap();
}
/// The mark's paths are the approved master's, letter for letter.
#[test]
fn the_mark_is_the_approved_one() {
    let paths = |svg: &str| -> Vec<String> {
        let found = svg.split("<path").skip(1);
        found
            .map(|p| p.split("/>").next().unwrap().trim().to_owned())
            .collect()
    };
    let master = paths(include_str!("brand/self-reflect-mark.svg"));
    assert_eq!(master.len(), 4);
    assert_eq!(
        paths(include_str!("brand/self-reflect-mark.icon.svg")),
        master
    );
}

/// Draws the rows of `CSR_TYPE_SPEC` (as `ctref.swift` reads them, and `scale`, `face`, `family`)
/// to `CSR_TYPE_OUT`.png, and what Rune measures them at to `CSR_TYPE_OUT`.json.
#[test]
#[ignore = "a tool: writes a sheet to compare with CoreText"]
fn draw_a_type_sheet() {
    let spec: Value =
        serde_json::from_slice(&std::fs::read(env::var("CSR_TYPE_SPEC").unwrap()).unwrap())
            .unwrap();
    let out = env::var("CSR_TYPE_OUT").unwrap();
    let rows = spec["rows"].as_array().unwrap().clone();
    let scale = number(&spec, "scale").unwrap_or(1235. / 402.);
    let (w, h) = (
        spec["width"].as_u64().unwrap_or(1235) as u32,
        rows.len() as u32 * ROW as u32,
    );
    // A face from a file, or the panel's own.
    let fonts: &'static [&'static [u8]] = match spec["face"].as_array() {
        Some(files) => {
            let read = |f: &Value| &*std::fs::read(f.as_str().unwrap()).unwrap().leak();
            files.iter().map(read).collect::<Vec<_>>().leak()
        }
        None => letters::FILES,
    };
    let family: &'static str = match spec["family"].as_str() {
        Some(name) => name.to_owned().leak(),
        None => letters::FAMILIES.0,
    };
    HELD.with(|held| *held.borrow_mut() = rows.clone());
    let mut rt = rune::App::new(AppSpec {
        fonts,
        families: (family, "JetBrains Mono"),
        ..AppSpec::new(
            "Type",
            (w as f32 / scale, h as f32 / scale),
            || Sheet {
                rows: HELD.with(|held| held.borrow().clone()),
                scale: 1.,
            },
            sheet,
        )
    })
    .headless_runtime((w as f32 / scale, h as f32 / scale), Env::new(false, scale));
    // "smoothing": how Rune draws the edges of letters. The panel's own when not named.
    let mode = match spec["smoothing"].as_str() {
        Some("off") => rune::FontSmoothing::Off,
        Some("windfoil") => rune::FontSmoothing::Windfoil,
        _ => rune::FontSmoothing::On,
    };
    rt.core_mut().text.set_font_smoothing(mode);
    rt.update(|s, _| s.scale = scale);
    rt.frame(0.);
    rt.frame(0.016);
    let gpu = Gpu::headless();
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    let target = Offscreen::new(&gpu.device, w, h);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
    let rgba = target.read(&gpu.device);
    image::save_buffer(
        format!("{out}.png"),
        &rgba,
        w,
        h,
        image::ExtendedColorType::Rgba8,
    )
    .unwrap();
    let widths: Vec<Value> = rows
        .iter()
        .map(|row| {
            let words = row["text"].as_str().unwrap_or_default();
            let (wide, _) = rune::text::measure(words, &[], style(row, scale), None);
            json!({"text": words, "px": row["px"], "width": wide * scale})
        })
        .collect();
    std::fs::write(
        format!("{out}.json"),
        serde_json::to_string_pretty(&widths).unwrap(),
    )
    .unwrap();
}
thread_local! {
    static HELD: std::cell::RefCell<Vec<Value>> = const { std::cell::RefCell::new(Vec::new()) };
}
