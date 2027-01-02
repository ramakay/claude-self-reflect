//! The Bridge page as a person meets it, in a full scratch room: what it says, where the cards
//! stand, what a press does. Each case runs in a process of its own, for the panel's settings are
//! read once.
use super::super::super::native_cases::pane_home::{args, repo, NOW};
use super::room;
use crate::{Pane, State};
use csr_engine::companion::render::kitty;
use rune::Env;

const NARROW: (f32, f32) = (512., 979.);
const TALL: (f32, f32) = (390., 1160.);
const LONG_WAITING_TASK: &str = "Compare every release test against the saved results and report any missing proof before the next installation is approved";
const LONG_OFFER_REASON: &str = "Codex: 96% of its week left, the configured build worker has capacity and all required quota and consent checks are satisfied";

fn long_offer(s: &mut State) {
    s.pane.edition.map.room.helper_offer = Some((
        LONG_WAITING_TASK.into(),
        "sol".into(),
        LONG_OFFER_REASON.into(),
    ));
}

#[test]
#[ignore = "writes the two panel sizes to CSR_HELPER_SHOTS; run once in each look"]
fn export_load_balancer_card() {
    use rune::{
        render::{Offscreen, Renderer, OFFSCREEN_FORMAT},
        AppSpec, Gpu,
    };
    let folder = std::path::PathBuf::from(std::env::var_os("CSR_HELPER_SHOTS").unwrap());
    let look = std::env::var("CSR_RUNE_THEME").unwrap();
    csr_engine::companion::bridge_view::keep_room_reads(true);
    for (cols, rows, size) in [(35, 30, NARROW), (30, 40, TALL)] {
        let room = room("crew");
        kitty::set_cell_override(Some((26, 58)));
        let mut a = args("main", "sess-now", cols, rows);
        a.repo = repo();
        a.frame = false;
        let mut pane = Pane::new(room.paths.clone(), &a);
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, Some(NOW));
        let (fonts, families) = super::super::letters::faces();
        let mut rt = AppSpec {
            fonts,
            families,
            ..AppSpec::without_init("Self-Reflect", size, crate::view)
        }
        .with_state(state)
        .headless_runtime(size, Env::new(true, 2.));
        rt.frame(0.);
        rt.update(|s, _| s.key("g"));
        for _ in 0..60 {
            rt.frame(0.016);
        }
        let gpu = Gpu::headless();
        let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
        let (w, h) = ((size.0 * 2.) as u32, (size.1 * 2.) as u32);
        let target = Offscreen::new(&gpu.device, w, h);
        for part in ["top", "card"] {
            if part == "card" {
                for _ in 0..40 {
                    let all = rt.elements();
                    let card = all
                        .iter()
                        .find(|e| e.key.as_deref() == Some("load-balancer") && !e.exiting)
                        .unwrap()
                        .rect;
                    if card[1] >= 55. && card[1] + card[3] <= size.1 - 74. {
                        break;
                    }
                    rt.wheel_xy(size.0 / 2., size.1 / 2., 0., -40.);
                    for _ in 0..20 {
                        rt.frame(0.016);
                    }
                }
            }
            renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
            image::save_buffer(
                folder.join(format!("{cols}x{rows}-{look}-{part}.png")),
                &target.read(&gpu.device),
                w,
                h,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        }
        for _ in 0..40 {
            rt.wheel_xy(size.0 / 2., size.1 / 2., 0., 60.);
            for _ in 0..5 {
                rt.frame(0.016);
            }
        }
        rt.update(|s, _| long_offer(s));
        for _ in 0..20 {
            rt.frame(0.016);
        }
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, &mut rt);
        image::save_buffer(
            folder.join(format!("{cols}x{rows}-{look}-offer.png")),
            &target.read(&gpu.device),
            w,
            h,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
}
