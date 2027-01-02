//! Text as Rune draws it, for a comparison with CoreText (`tools/ctref.swift`, `tools/typecmp.py`).
use super::*;
use rune::render::{Offscreen, Renderer, OFFSCREEN_FORMAT};
use rune::{Env, Gpu};
use serde_json::Value;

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
thread_local! {
    static HELD: std::cell::RefCell<Vec<Value>> = const { std::cell::RefCell::new(Vec::new()) };
}
