//! Small, layered illustrations for the empty workspaces. The outer bounds never
//! change, even during entrance animations or while the editor has focus.
use super::*;
use gpui::img;

pub enum Scene {
    Download { has_link: bool },
    Folder,
    Discovery { scanning: bool },
}

pub fn illustration(scene: Scene, scale: f32) -> gpui::Div {
    let layer = move |path: &'static str, width: f32, height: f32| {
        div()
            .absolute()
            .left(px((232. - width) * scale * 0.5))
            .top(px((200. - height) * scale * 0.5))
            .w(px(width * scale))
            .h(px(height * scale))
            .child(img(path).size_full())
    };
    let frame = div()
        .relative()
        .flex_shrink_0()
        .w(px(232. * scale))
        .h(px(200. * scale));
    let rise = |ms| Animation::new(Duration::from_millis(ms)).with_easing(ease_out_quint());
    match scene {
        Scene::Download { has_link } => frame
            .child(layer("visuals/tray.svg", 192., 180.).with_animation(
                "inbox-tray",
                rise(260),
                move |el, p| el.top(px((12. + 22. * (1. - p)) * scale)).opacity(p),
            ))
            .child(div().absolute().size_full().with_spring(
                "inbox-ready",
                SpringAnimation::new(SpringConfig::new(270., 20., 1.)).to(has_link),
                move |el, phase| {
                    el.top(px(9. * scale * phase.0)).child(
                        layer("visuals/arrow.svg", 96., 100.).with_animation(
                            "inbox-drop",
                            Animation::new(Duration::from_millis(480)),
                            move |el, t| {
                                let p = ((t - 0.09) / 0.91).clamp(0., 1.);
                                let offset = -24. * (1. - p).powi(3) * (p * 6.).cos();
                                el.top(px((14. + offset) * scale)).opacity((p * 4.).min(1.))
                            },
                        ),
                    )
                },
            )),
        Scene::Folder => frame
            .child(layer("visuals/folder-back.svg", 216., 172.))
            .child(layer("visuals/papers.svg", 216., 172.).with_animation(
                "papers",
                rise(380),
                move |el, p| el.top(px((14. + 44. * (1. - p)) * scale)),
            ))
            .child(layer("visuals/folder-front.svg", 216., 172.)),
        Scene::Discovery { scanning } => frame
            .when(scanning, |el| {
                el.children((0usize..2).map(move |i| {
                    // Three waves on entry, then settle. No idle animation timer.
                    div()
                        .absolute()
                        .rounded_full()
                        .border_1()
                        .border_color(crate::theme::palette().accent_text)
                        .with_animation(
                            ("discovery-wave", i),
                            Animation::new(Duration::from_secs(6)).with_max_fps(30.),
                            move |el, t| {
                                let p = (t * 3. + i as f32 * 0.5).fract();
                                let radius = scale * (46. + p * 66.);
                                el.left(px(116. * scale - radius))
                                    .top(px(100. * scale - radius))
                                    .size(px(radius * 2.))
                                    .opacity(0.33 * (1. - p) * (1. - t.powi(6)))
                            },
                        )
                }))
            })
            .child(layer("visuals/device.svg", 176., 132.).with_animation(
                "device-in",
                rise(280),
                move |el, p| el.top(px((34. + 18. * (1. - p)) * scale)).opacity(p),
            )),
    }
}
