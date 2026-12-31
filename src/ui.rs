//! Shared controls, layout and motion. See docs/DESIGN.md.

pub mod art;
mod chart;
pub use chart::{SmoothPlot, rate_plot, smooth_plot, sparkline};

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Context, ElementId, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, SpringAnimation, SpringConfig, StatefulInteractiveElement, Styled,
    Window, div, ease_out_quint, prelude::FluentBuilder, px, svg,
};
use gpui_component::{input::Input, scroll::ScrollableElement as _};

use crate::theme::Palette;

const CONTROL_HEIGHT: f32 = 36.;
const CONTROL_GAP: f32 = 8.;
const INSET: f32 = 32.;
const GROUP_GAP: f32 = 16.;
/// Radius for buttons, inputs and other shared controls.
pub const CONTROL_RADIUS: f32 = 10.;
/// Inset cells inside connected control tracks.
pub const SEGMENT_RADIUS: f32 = 8.;
/// Outer corners of framed lists, panels and grouped settings.
pub const GROUP_RADIUS: f32 = 16.;
/// Corner radius for compact inline badges and status chips (pill).
pub const BADGE_RADIUS: f32 = 999.;
/// Corner radius for raised cards, panels, and floating notices.
pub const CARD_RADIUS: f32 = 16.;
/// Corner radius for modal dialog surfaces.
pub const MODAL_RADIUS: f32 = 19.;
/// Corner radius for small square checkboxes.
pub const CHECKBOX_RADIUS: f32 = 4.;
/// Corner radius for slim horizontal progress bars.
pub const PROGRESS_RADIUS: f32 = 20.;
const SWITCH_WIDTH: f32 = 36.;
const SWITCH_HEIGHT: f32 = 21.;
const SWITCH_THUMB: f32 = 17.;
const CLOSE_ICON: &str = "icons/close.svg";

/// Soft raised treatment shared by secondary buttons and controls.
pub fn emboss_shadow(theme: &Palette) -> Vec<gpui::BoxShadow> {
    if theme.background.l < 0.5 {
        vec![
            gpui::BoxShadow::new(px(0.), px(1.), gpui::rgba(0x00000011).into()).blur_radius(px(3.)),
            gpui::BoxShadow::new(px(0.), px(1.), gpui::rgba(0xffffff0a).into()).inset(),
        ]
    } else {
        vec![
            gpui::BoxShadow::new(px(0.), px(1.), gpui::rgba(0x142d4810).into()).blur_radius(px(2.)),
            gpui::BoxShadow::new(px(0.), px(2.), gpui::rgba(0x142d4804).into()).blur_radius(px(5.)),
            gpui::BoxShadow::new(px(0.), px(1.), gpui::rgba(0xffffff50).into()).inset(),
        ]
    }
}

fn primary_fill(top: u32, bottom: u32) -> gpui::Background {
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(Hsla::from(gpui::rgba(top)), 0.),
        gpui::linear_color_stop(Hsla::from(gpui::rgba(bottom)), 1.),
    )
}

fn primary_shadow() -> Vec<gpui::BoxShadow> {
    vec![
        gpui::BoxShadow::new(px(0.), px(1.), gpui::rgba(0xffffff3d).into()).inset(),
        gpui::BoxShadow::new(px(0.), px(2.), gpui::rgba(0x0658c22a).into()).blur_radius(px(4.)),
    ]
}

// GPUI only paints an SVG if the SVG itself has a text color.
fn glyph(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

/// Non-shifting focus ring shared by custom interactive controls.
pub fn focus_ring(theme: &Palette) -> Vec<gpui::BoxShadow> {
    vec![
        gpui::BoxShadow::new(px(0.), px(0.), theme.ring.opacity(0.35)).spread_radius(px(2.)),
        gpui::BoxShadow::new(px(0.), px(0.), theme.ring).spread_radius(px(1.)),
    ]
}

// The shadow leaves both layout and the pointer target unchanged.
fn control(id: impl Into<ElementId>, theme: &Palette) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .h(px(CONTROL_HEIGHT))
        .rounded(px(CONTROL_RADIUS))
        .focus_visible(|style| style.shadow(focus_ring(theme)))
}

/// Critically-damped snappy spring (~130ms settle, zero bounce) for tabs,
/// segments, toggles, and row selection highlights.
pub const SNAPPY_SPRING: SpringConfig = SpringConfig::new(560.0, 47.4, 1.0);

/// Critically-damped smooth spring (zero bounce) for sidebar collapse,
/// progress bars and live gauge motion.
pub const SMOOTH_SPRING: SpringConfig = SpringConfig::new(240.0, 31.0, 1.0);

/// Smoothly interpolates two colors in sRGB without hue-wheel artifacts
/// or dark fringes when transitioning to or from transparency.
pub fn blend_color(from: Hsla, to: Hsla, phase: f32) -> Hsla {
    let t = phase.clamp(0.0, 1.0);
    if from.a <= 0.001 {
        return to.opacity(t);
    }
    if to.a <= 0.001 {
        return from.opacity(1.0 - t);
    }
    let a = from.to_rgb();
    let b = to.to_rgb();
    gpui::Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
    .into()
}

/// Cross-fade content without moving a control out from under the pointer.
pub fn fade_in_view<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(210)).with_easing(ease_out_quint()),
        |el, delta| el.opacity(0.30 + 0.70 * delta),
    )
}

/// Raise the dialog inside the scrim, keeping its available height constant.
pub fn fade_in_modal<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(230)).with_easing(ease_out_quint()),
        |el, delta| {
            let offset = 10. * (1. - delta);
            el.pt(px(INSET + offset))
                .pb(px(INSET - offset))
                .opacity(delta)
        },
    )
}

/// Optical vertical correction for single-line text alongside icons.
pub const TEXT_OPTICAL_OFFSET: f32 = 0.0;

pub fn text_offset() -> gpui::Pixels {
    px(TEXT_OPTICAL_OFFSET)
}

/// Single-line text optically centered alongside icons and controls.
pub fn label(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .min_w_0()
        .relative()
        .top(text_offset())
        .child(text.into())
}

/// Single-line label that reserves bold width so switching an active tab or
/// segment to bold text never shifts adjacent controls.
pub fn active_label(text: impl Into<SharedString>) -> gpui::Div {
    let text = text.into();
    div()
        .relative()
        .top(text_offset())
        .child(
            div()
                .opacity(0.)
                .font_weight(gpui::FontWeight::BOLD)
                .child(text.clone()),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(text),
        )
}

/// Prefix icon centered on the text input's line.
pub fn input_icon(path: &'static str, size_px: f32, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(glyph(path, size_px, theme.muted_foreground))
}

/// Place the thumb outside the scrollable content. An overlay inside a
/// padded list can enlarge its scroll range and move the thumb with the list.
pub fn with_scrollbar(
    mut frame: gpui::Stateful<gpui::Div>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Div {
    let id = frame
        .interactivity()
        .element_id
        .clone()
        .expect("page frame has an ID");
    let scroll = window
        .use_keyed_state(id, cx, |_, _| gpui::ScrollHandle::new())
        .read(cx)
        .clone();
    scroll_view(frame, &scroll)
}

pub fn scroll_view(frame: gpui::Stateful<gpui::Div>, scroll: &gpui::ScrollHandle) -> gpui::Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .size_full()
        .child(frame.track_scroll(scroll))
        .vertical_scrollbar(scroll)
}

pub fn page_inset(window: &Window, cx: &App) -> gpui::Pixels {
    let viewport = window.viewport_size();
    if viewport.height < px(640.) || crate::shell::workspace_width(window, cx) < px(720.) {
        px(16.)
    } else if viewport.width < px(994.) {
        px(24.)
    } else {
        px(32.)
    }
}

pub fn page_frame(id: impl Into<ElementId>, theme: &Palette) -> gpui::Stateful<gpui::Div> {
    div()
        .flex()
        .flex_col()
        .gap(px(GROUP_GAP))
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .p(px(INSET))
        .pt(px(20.))
        .pb(px(24.))
        .text_size(px(14.))
        .id(id)
        .overflow_y_scroll()
        .text_color(theme.foreground)
}

pub fn status_bar(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(CONTROL_GAP))
        .px(px(INSET))
        .min_h(px(CONTROL_HEIGHT))
        .text_size(px(13.))
        .text_color(theme.muted_foreground)
}

pub fn pane() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .text_size(px(14.))
}

/// Filled field with the native focus ring.
pub fn text_input(input: Input, theme: &Palette) -> Input {
    Styled::h(input, px(CONTROL_HEIGHT))
        .bg(theme.muted)
        .border_1()
        .border_color(theme.border)
        .rounded(px(CONTROL_RADIUS))
        .shadow(vec![
            gpui::BoxShadow::new(px(0.), px(1.), gpui::rgba(0x00000005).into()).inset(),
        ])
        .text_size(px(14.))
}

/// Inline state for list rows. Keep the wording legible without relying on color.
pub fn status_text(text: impl Into<SharedString>, color: Hsla) -> gpui::Div {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(px(12.))
        .text_color(color)
        .child(label(text.into()))
}

/// Leave short windows more room for the primary controls.
pub fn page_heading(
    window: &Window,
    title: &'static str,
    detail: impl Into<SharedString>,
    theme: &Palette,
) -> Option<gpui::Div> {
    (window.viewport_size().height >= px(640.)).then(|| {
        let detail = detail.into();
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(12.))
            .h(px(60.))
            .text_color(theme.foreground)
            .child(
                div()
                    .text_size(px(27.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when(!detail.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child(detail),
                )
            })
    })
}

/// Page header: title and trailing actions on one 60 px row.
pub fn page_header_row(
    title: &'static str,
    detail: impl Into<SharedString>,
    actions: impl IntoElement,
    theme: &Palette,
) -> gpui::Div {
    let detail = detail.into();
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(12.))
        .h(px(60.))
        .min_w_0()
        .text_color(theme.foreground)
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(27.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
        .when(!detail.is_empty(), |el| {
            el.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child(detail),
            )
        })
        .child(div().flex_1().min_w(px(4.)))
        .child(actions)
}

/// Tinted rounded square behind a row or section icon.
pub fn icon_badge(path: &'static str, side: f32, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(side))
        .rounded(px(side * 0.29))
        .bg(theme.selection)
        .child(
            svg()
                .path(path)
                .size(px(side * 0.56))
                .text_color(theme.accent_text),
        )
}

/// Solid opaque rounded-square icon tile with a crisp white glyph.
pub fn solid_icon_badge(path: &'static str, side: f32, bg: Hsla) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(side))
        .rounded(px(side * 0.29))
        .bg(bg.opacity(1.0))
        .child(
            svg()
                .path(path)
                .size(px(side * 0.56))
                .text_color(gpui::white()),
        )
}

pub fn section_heading(
    label: &'static str,
    extra: Option<String>,
    theme: &Palette,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(8.))
        .child(
            div()
                .relative()
                .top(text_offset())
                .flex_shrink_0()
                .text_size(px(18.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(label),
        )
        .when_some(extra, |el, extra| {
            el.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(extra),
            )
        })
}

pub struct ActionLabel {
    icon: Option<&'static str>,
    text: SharedString,
}
impl From<&'static str> for ActionLabel {
    fn from(text: &'static str) -> Self {
        Self {
            icon: None,
            text: text.into(),
        }
    }
}

pub fn icon_label(path: &'static str, text: &'static str) -> ActionLabel {
    ActionLabel {
        icon: Some(path),
        text: text.into(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonTone {
    Primary,
    Secondary,
    Stop,
    Destructive,
    GhostDanger,
}

fn styled_action(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    tone: ButtonTone,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    let text = label.text.clone();
    let base = control(id, theme)
        .role(gpui::Role::Button)
        .aria_label(text.clone())
        .gap(px(7.))
        .whitespace_nowrap()
        .text_size(px(14.))
        .font_weight(gpui::FontWeight::MEDIUM);
    let el = match tone {
        ButtonTone::Primary => base
            .px(px(15.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .bg(primary_fill(0x308affff, 0x1270edff))
            .border_1()
            .border_color(Hsla::from(gpui::rgba(0x0964e4ff)))
            .shadow(primary_shadow())
            .text_color(theme.primary_foreground)
            .hover(|style| style.bg(primary_fill(0x3f95ffff, 0x1878f2ff)))
            .active(|style| style.bg(primary_fill(0x2a81f5ff, 0x0d67e2ff))),
        ButtonTone::Secondary => base
            .px(px(14.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.control_border)
            .shadow(emboss_shadow(theme))
            .text_color(theme.foreground)
            .hover(|style| style.bg(theme.muted))
            .active(|style| style.bg(theme.surface_hover)),
        ButtonTone::Stop => base
            .px(px(14.))
            .bg(theme.destructive.opacity(0.18))
            .text_color(theme.destructive)
            .hover(|style| style.bg(theme.destructive.opacity(0.2)))
            .active(|style| style.bg(theme.destructive.opacity(0.24))),
        ButtonTone::Destructive => base
            .px(px(14.))
            .bg(theme.destructive)
            .text_color(theme.background)
            .hover(|style| style.bg(theme.destructive.opacity(0.92)))
            .active(|style| style.bg(theme.destructive.opacity(0.84))),
        ButtonTone::GhostDanger => base
            .px(px(14.))
            .bg(gpui::transparent_black())
            .text_color(theme.muted_foreground)
            .hover(|style| {
                style
                    .bg(theme.destructive.opacity(0.14))
                    .text_color(theme.destructive)
            })
            .active(|style| style.bg(theme.destructive.opacity(0.19))),
    };
    let icon_color = match tone {
        ButtonTone::Primary => theme.primary_foreground,
        ButtonTone::Secondary => theme.foreground,
        ButtonTone::Destructive => theme.background,
        ButtonTone::Stop | ButtonTone::GhostDanger => theme.destructive,
    };
    el.when_some(label.icon, |el, path| {
        el.child(glyph(path, 16., icon_color))
    })
    .child(self::label(text))
}

/// Quiet text action used in toolbars and inspectors that also need the window.
pub fn window_plain_action_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    plain_action(id, label, theme)
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
}

fn plain_action(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    let text = label.text.clone();
    control(id, theme)
        .role(gpui::Role::Button)
        .aria_label(text.clone())
        .gap(px(7.))
        .px(px(9.))
        .whitespace_nowrap()
        .text_size(px(14.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .bg(gpui::transparent_black())
        .text_color(theme.muted_foreground)
        .hover(|style| style.bg(theme.overlay))
        .active(|style| style.bg(theme.overlay.opacity(0.18)))
        .when_some(label.icon, |el, path| {
            el.child(glyph(path, 15., theme.muted_foreground))
        })
        .child(self::label(text))
}

/// Small ghost icon action used by dialog headers.
fn small_ghost_icon_button(
    id: impl Into<ElementId>,
    path: &'static str,
    name: &'static str,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    control(id, theme)
        .role(gpui::Role::Button)
        .aria_label(name)
        .size(px(28.))
        .bg(gpui::transparent_black())
        .text_color(theme.muted_foreground)
        .hover(|style| {
            style
                .bg(theme.muted.opacity(0.5))
                .text_color(theme.foreground)
        })
        .active(|style| style.bg(theme.muted))
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(name).build(window, cx))
        .child(glyph(path, 12., theme.muted_foreground))
}

pub fn action_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    primary: bool,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    styled_action(
        id,
        label,
        if primary {
            ButtonTone::Primary
        } else {
            ButtonTone::Secondary
        },
        theme,
    )
    .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

/// Primary action button for starting, resuming, or accepting work.
pub fn start_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    styled_action(id, label, ButtonTone::Primary, theme)
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

/// Restrained crimson-tinted button for stopping, cancelling, or declining.
pub fn stop_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    styled_action(id, label, ButtonTone::Stop, theme)
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

/// Quiet row-level remove/forget button that reveals destructive tint on hover.
pub fn ghost_danger_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    styled_action(id, label, ButtonTone::GhostDanger, theme)
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

/// Solid destructive confirmation button for irreversible actions.
pub fn destructive_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    styled_action(id, label, ButtonTone::Destructive, theme)
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

fn icon_tool(
    id: impl Into<ElementId>,
    path: &'static str,
    name: &'static str,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    control(id, theme)
        .role(gpui::Role::Button)
        .aria_label(name)
        .w(px(37.))
        .bg(theme.card)
        .border_1()
        .border_color(theme.control_border)
        .shadow(emboss_shadow(theme))
        .hover(|style| style.bg(theme.muted))
        .active(|style| style.bg(theme.surface_hover))
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(name).build(window, cx))
        .child(glyph(path, 16., theme.foreground))
}

/// Compact 36 px square raised icon action for secondary row tools.
pub fn icon_tool_button<T: 'static>(
    id: impl Into<ElementId>,
    path: &'static str,
    name: &'static str,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    icon_tool(id, path, name, theme).on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

/// Like [`icon_tool_button`], for handlers that need the window.
pub fn window_icon_tool_button<T: 'static>(
    id: impl Into<ElementId>,
    path: &'static str,
    name: &'static str,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    icon_tool(id, path, name, theme)
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
}

/// Quiet 32 px square icon action that tints destructive on hover.
pub fn ghost_icon_button<T: 'static>(
    id: impl Into<ElementId>,
    path: &'static str,
    name: &'static str,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    control(id, theme)
        .role(gpui::Role::Button)
        .aria_label(name)
        .size(px(32.))
        .bg(gpui::transparent_black())
        .text_color(theme.muted_foreground)
        .hover(|style| {
            style
                .bg(theme.destructive.opacity(0.14))
                .text_color(theme.destructive)
        })
        .active(|style| style.bg(theme.destructive.opacity(0.19)))
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(name).build(window, cx))
        .child(glyph(path, 15., theme.muted_foreground))
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

/// Like [`action_button`], for handlers that also need the window (for
/// example to reset input state after saving).
pub fn window_action_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    primary: bool,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    styled_action(
        id,
        label,
        if primary {
            ButtonTone::Primary
        } else {
            ButtonTone::Secondary
        },
        theme,
    )
    .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
}

fn switch_canvas(track_off: Hsla, track_on: Hsla, phase: f32) -> impl IntoElement {
    let thumb_color: Hsla = gpui::white();
    let p = phase.clamp(0.0, 1.0);
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            // Work in whole device pixels so both caps keep identical
            // padding and the thumb stays circular at fractional scales.
            let scale = window.scale_factor();
            let left = (f32::from(bounds.origin.x) * scale).round();
            let top = (f32::from(bounds.origin.y) * scale).round();
            let width = (SWITCH_WIDTH * scale).round();
            let height = (SWITCH_HEIGHT * scale).round();
            let diameter = (SWITCH_THUMB * scale).round();
            let inset_x = (2. * scale).round();
            let travel = (width - diameter - inset_x * 2.).max(0.);
            let x = left + inset_x + (travel * p).round();
            let y = top + ((height - diameter) * 0.5).floor();
            let logical = |value: f32| px(value / scale);
            let track = gpui::Bounds::new(
                gpui::point(logical(left), logical(top)),
                gpui::size(logical(width), logical(height)),
            );
            let thumb = gpui::Bounds::new(
                gpui::point(logical(x), logical(y)),
                gpui::size(logical(diameter), logical(diameter)),
            );
            window.paint_quad(
                gpui::fill(track, blend_color(track_off, track_on, p))
                    .corner_radii(logical(height * 0.5)),
            );
            window.paint_quad(gpui::fill(thumb, thumb_color).corner_radii(logical(diameter * 0.5)));
        },
    )
    .w_full()
    .h(px(SWITCH_HEIGHT))
}

/// Non-focusable visual switch for rows that already own `Role::Switch` and
/// keyboard focus, avoiding duplicate tab stops and nested ARIA switches.
pub fn toggle_visual(id: String, checked: bool, theme: &Palette) -> impl IntoElement {
    let spring_id = SharedString::from(format!("spring-{id}"));
    let track_off = theme.switch_off;
    let track_on = theme.primary;
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(SWITCH_WIDTH))
        .h(px(SWITCH_HEIGHT))
        .rounded_full()
        .with_spring(
            spring_id,
            SpringAnimation::new(SNAPPY_SPRING).to(checked),
            move |el, phase| el.child(switch_canvas(track_off, track_on, phase.0)),
        )
}

/// Boolean switch row: the label and switch are one accessible, focusable
/// `Role::Switch` click target with a single tab stop.
#[allow(clippy::too_many_arguments)]
pub fn toggle_row<T: 'static>(
    id: impl Into<SharedString>,
    name: impl Into<SharedString>,
    label: Option<gpui::AnyElement>,
    tooltip: Option<SharedString>,
    checked: bool,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    let name: SharedString = name.into();
    let spring_id = format!("{id}-visual");
    div()
        .id(id)
        .role(gpui::Role::Switch)
        .aria_label(name)
        .aria_toggled(checked.into())
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .items_center()
        .min_h(px(28.))
        .gap(px(8.))
        .rounded(px(SEGMENT_RADIUS))
        .focus_visible(|style| style.shadow(focus_ring(theme)))
        .when_some(tooltip, |el, tip| {
            el.tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
        })
        .when_some(label, |el, label| {
            el.child(div().flex_1().min_w_0().child(label))
        })
        .child(toggle_visual(spring_id, checked, theme))
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}

pub fn segment(
    id: impl Into<ElementId>,
    selected: bool,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    control(id, theme)
        .h(px(29.))
        .rounded(px(SEGMENT_RADIUS))
        .bg(gpui::transparent_black())
        .border_1()
        .border_color(gpui::transparent_black())
        .role(gpui::Role::RadioButton)
        .aria_toggled(selected.into())
        .gap(px(6.))
        .whitespace_nowrap()
        .px(px(12.))
        .text_size(px(13.5))
        .font_weight(if selected {
            gpui::FontWeight::BOLD
        } else {
            gpui::FontWeight::MEDIUM
        })
        .when(selected, |el| {
            el.bg(theme.control_selected)
                .border_color(theme.control_border)
                .shadow(emboss_shadow(theme))
                .text_color(theme.foreground)
        })
        .when(!selected, |el| {
            el.text_color(theme.muted_foreground).hover(|style| {
                style
                    .bg(theme.overlay)
                    .border_color(theme.border)
                    .text_color(theme.foreground)
            })
        })
}

/// Wraps a [`segment`] with a smooth spring color transition on selection
/// changes while preserving constant geometry and hover feedback.
pub fn animated_segment(
    el: gpui::Stateful<gpui::Div>,
    spring_id: impl Into<ElementId>,
    selected: bool,
    theme: &Palette,
) -> impl IntoElement {
    let resting_bg = gpui::transparent_black();
    let selected_bg = theme.control_selected;
    let resting_border = gpui::transparent_black();
    let selected_border = theme.control_border;
    let fg_off = theme.muted_foreground;
    let fg_on = theme.foreground;
    el.with_spring(
        spring_id,
        SpringAnimation::new(SNAPPY_SPRING).to(selected),
        move |el, phase| {
            let p = phase.0.clamp(0.0, 1.0);
            el.bg(blend_color(resting_bg, selected_bg, p))
                .border_color(blend_color(resting_border, selected_border, p))
                .text_color(blend_color(fg_off, fg_on, p))
        },
    )
}

/// A single option in a mutually exclusive group.
pub fn choice_button<T: 'static>(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    segment(id, selected, theme)
        .aria_label(label)
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
        .child(self::active_label(label))
}

/// Shared perimeter for tables, settings groups and connected controls.
pub fn group_frame(theme: &Palette) -> gpui::Div {
    div()
        .rounded(px(GROUP_RADIUS))
        .bg(theme.card)
        .border_1()
        .border_color(theme.control_border)
        .shadow(vec![
            gpui::BoxShadow::new(px(0.), px(2.), gpui::rgba(0x12294405).into()).blur_radius(px(4.)),
        ])
}

/// Segmented tab track: 35px tall with a 1px outline and 2px padding around 29px cells.
pub fn segment_strip(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .gap(px(1.))
        .p(px(2.))
        .rounded(px(10.))
        .bg(theme.control_track)
        .border_1()
        .border_color(theme.control_border)
        .shadow(vec![
            gpui::BoxShadow::new(px(0.), px(1.), gpui::rgba(0x00000009).into())
                .blur_radius(px(2.))
                .inset(),
        ])
}

/// Keep the list in the enclosing page's scroll region. Rows own their
/// interactive states and align directly with the enclosing section.
pub fn item_list(theme: &Palette, rows: impl IntoIterator<Item = gpui::AnyElement>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .min_w_0()
        .gap(px(CONTROL_GAP))
        .text_color(theme.foreground)
        .children(rows.into_iter().map(|row| div().min_w_0().child(row)))
}

/// Recognizable file types in the queue, history and library.
pub fn file_art(name: &str, fallback: &'static str, side: f32, theme: &Palette) -> gpui::Div {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let image = match (fallback, ext.as_str()) {
        ("icons/magnet.svg" | "icons/transfer.svg", _) => None,
        (_, "iso" | "img" | "dmg") => Some("visuals/type-disk.svg"),
        (_, "zip" | "rar" | "7z" | "tar" | "gz" | "xz") => Some("visuals/type-zip.svg"),
        (_, "jpeg" | "jpg" | "png" | "gif" | "svg" | "webp") => Some("visuals/type-image.svg"),
        (_, "mp3" | "m4a" | "flac" | "aac" | "wav" | "ogg" | "opus") => {
            Some("visuals/type-audio.svg")
        }
        (_, "pdf" | "doc" | "docx" | "txt" | "md") => Some("visuals/type-pdf.svg"),
        ("icons/clapperboard.svg", _) | (_, "mp4" | "avi" | "mov" | "mkv" | "webm") => {
            Some("visuals/type-film.svg")
        }
        ("icons/file.svg", _) | ("visuals/file.svg", _) => Some("visuals/type-file.svg"),
        _ => None,
    };
    let tile = div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(side));
    if let Some(path) = image {
        tile.child(gpui::img(path).size_full())
    } else {
        let (icon, tint) = match fallback {
            "icons/magnet.svg" => ("visuals/magnet.svg", theme.chart_3),
            "icons/transfer.svg" => ("visuals/transfer.svg", theme.success),
            _ => ("visuals/file.svg", theme.accent_text),
        };
        tile.rounded(px(side * 0.24))
            .bg(tint.opacity(0.1))
            .child(glyph(icon, side * 0.6, tint))
    }
}

pub fn row_icon(path: &'static str, theme: &Palette) -> gpui::Svg {
    glyph(path, 18., theme.muted_foreground)
}

/// An empty workspace can also provide an action after the explanation.
pub fn welcome(
    scene: art::Scene,
    compact: bool,
    title: &'static str,
    hint: &'static str,
    theme: &Palette,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .flex_shrink_0()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .py(px(12.))
        .child(art::illustration(scene, if compact { 0.48 } else { 0.62 }))
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_size(px(18.))
                .child(title),
        )
        .child(
            div()
                .max_w(px(450.))
                .text_center()
                .text_color(theme.muted_foreground)
                .text_size(px(14.))
                .line_height(px(21.))
                .child(hint),
        )
}

pub fn empty_state(title: &'static str, hint: &'static str, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(140.))
        .items_center()
        .justify_center()
        .gap(px(8.))
        .px(px(24.))
        .py(px(20.))
        .child(
            div()
                .text_size(px(16.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(title),
        )
        .when(!hint.is_empty(), |el| {
            el.child(
                div()
                    .max_w(px(380.))
                    .text_center()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
        })
}

pub fn card(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(12.))
        .rounded(px(CARD_RADIUS))
        .bg(theme.card)
        .border_1()
        .border_color(theme.control_border)
        .shadow(vec![
            gpui::BoxShadow::new(px(0.), px(2.), gpui::rgba(0x12294405).into()).blur_radius(px(4.)),
        ])
        .p(px(20.))
}

/// Modal dialog surface shared by download flows.
pub fn modal_card(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .min_w(px(0.))
        .gap(px(12.))
        .rounded(px(MODAL_RADIUS))
        .bg(theme.background)
        .border_1()
        .border_color(theme.control_border)
        .shadow(vec![
            gpui::BoxShadow::new(px(0.), px(25.), gpui::rgba(0x06162535).into())
                .blur_radius(px(80.)),
            gpui::BoxShadow::new(px(0.), px(4.), gpui::rgba(0x06162520).into())
                .blur_radius(px(18.)),
        ])
        .p(px(20.))
        .px(px(24.))
        .pb(px(24.))
}

/// Shared modal scrim for the current page.
pub fn modal_overlay(id: impl Into<ElementId>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .role(gpui::Role::Dialog)
        .tab_group()
        .absolute()
        .top(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .left(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .p(px(INSET))
        .bg(gpui::hsla(
            0.61,
            0.42,
            0.1,
            if crate::theme::dark_mode() { 0.64 } else { 0.3 },
        ))
}

/// Consistent modal header with optional subtitle and close button.
pub fn modal_header<T: 'static>(
    close_id: impl Into<ElementId>,
    title: &'static str,
    subtitle: Option<String>,
    theme: &Palette,
    cx: &mut Context<T>,
    on_close: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(CONTROL_GAP))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(sub),
                    )
                }),
        )
        .child(
            small_ghost_icon_button(close_id, CLOSE_ICON, "Close", theme)
                .debug_selector(|| "modal-close".to_string())
                .on_click(cx.listener(move |this, _, window, cx| on_close(this, window, cx))),
        )
}

/// The enclosing modal supplies the gap above its actions.
pub fn modal_footer(_theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .justify_end()
        .gap(px(CONTROL_GAP))
}

pub fn error_line(message: SharedString, theme: &Palette) -> impl IntoElement {
    div()
        .id("error-line")
        .role(gpui::Role::Alert)
        .aria_label(message.clone())
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(CONTROL_RADIUS))
        .bg(theme.destructive.opacity(0.15))
        .px(px(8.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(theme.destructive)
        .child(glyph("icons/alert.svg", 14., theme.destructive))
        .child(label(message))
}

pub fn muted(text: String, size: f32, theme: &Palette) -> impl IntoElement {
    div()
        .text_size(px(size))
        .text_color(theme.muted_foreground)
        .child(text)
}

pub use siphon_core::format::format_bytes;

pub fn format_speed(bytes_per_second: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_second))
}

pub fn format_when(when: u64) -> String {
    if when == 0 {
        return "—".into();
    }
    let datetime = chrono::DateTime::<chrono::Local>::from(
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(when),
    );
    datetime.format("%b %e, %H:%M").to_string()
}

/// Reloads page state when one of the named backend events fires.
///
/// Survives `broadcast::error::RecvError::Lagged` by invoking `on_event`
/// with `Value::Null` so snapshot-based pages resync instead of silently
/// dropping all future updates.
pub fn subscribe_events<T: 'static>(
    cx: &mut Context<T>,
    names: &'static [&'static str],
    mut on_event: impl FnMut(&mut T, serde_json::Value, &mut Context<T>) + 'static,
) {
    let mut events = siphon_core::events::subscribe();
    cx.spawn(async move |this, cx| {
        loop {
            match events.recv().await {
                Ok((name, payload)) => {
                    if !names.contains(&name) {
                        continue;
                    }
                    if this
                        .update(cx, |state, cx| on_event(state, payload, cx))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if this
                        .update(cx, |state, cx| on_event(state, serde_json::Value::Null, cx))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
    .detach();
}

/// Like [`subscribe_events`], for handlers that also need the window (for
/// example to switch routes, restore focus, or open a modal dialog).
pub fn subscribe_events_in<T: 'static>(
    window: &Window,
    cx: &mut Context<T>,
    names: &'static [&'static str],
    mut on_event: impl FnMut(&mut T, serde_json::Value, &mut Window, &mut Context<T>) + 'static,
) {
    let mut events = siphon_core::events::subscribe();
    cx.spawn_in(window, async move |this, cx| {
        loop {
            match events.recv().await {
                Ok((name, payload)) => {
                    if !names.contains(&name) {
                        continue;
                    }
                    if this
                        .update_in(cx, |state, window, cx| on_event(state, payload, window, cx))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if this
                        .update_in(cx, |state, window, cx| {
                            on_event(state, serde_json::Value::Null, window, cx)
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
    .detach();
}

/// Runs an async backend call from a click handler and applies its result.
/// The future runs on the Tokio runtime (backend work needs its reactor);
/// only the result is applied back on the UI thread.
pub fn run_async<T: 'static, R: Send + 'static>(
    cx: &mut Context<T>,
    future: impl std::future::Future<Output = R> + Send + 'static,
    apply: impl FnOnce(&mut T, R, &mut Context<T>) + 'static,
) -> bool {
    let Some(task) = siphon_core::async_rt::try_spawn(future) else {
        // No backend runtime (unit tests): nothing to run.
        return false;
    };
    cx.spawn(async move |this, cx| {
        if let Ok(result) = task.await {
            this.update(cx, |state, cx| apply(state, result, cx)).ok();
        }
    })
    .detach();
    true
}

/// Like [`run_async`], for handlers that need the window again when the
/// result arrives (for example to reset input state after adding links).
pub fn run_async_in<T: 'static, R: Send + 'static>(
    window: &Window,
    cx: &mut Context<T>,
    future: impl std::future::Future<Output = R> + Send + 'static,
    apply: impl FnOnce(&mut T, &mut Window, R, &mut Context<T>) + 'static,
) {
    let Some(task) = siphon_core::async_rt::try_spawn(future) else {
        return;
    };
    cx.spawn_in(window, async move |this, cx| {
        if let Ok(result) = task.await {
            this.update_in(cx, |state, window, cx| apply(state, window, result, cx))
                .ok();
        }
    })
    .detach();
}

#[allow(dead_code)]
pub fn noop(_: &mut Window, _: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AssetSource as _, DevicePixels, Render, SvgRenderer, SvgSize, TestAppContext,
        VisualTestContext, size,
    };

    #[test]
    fn embedded_close_glyph_has_two_visible_diagonals() {
        let bytes = crate::assets::Assets.load(CLOSE_ICON).unwrap().unwrap();
        let renderer = SvgRenderer::new(std::sync::Arc::new(crate::assets::Assets));
        let svg = renderer.parse_svg(&bytes).unwrap();
        for edge in [16, 20] {
            let side = DevicePixels(edge);
            let image = renderer
                .render_parsed(&svg, SvgSize::ExactSize(size(side, side)))
                .unwrap();
            let pixels = image.as_bytes(0).unwrap();
            let alpha = |x: i32, y: i32| pixels[((y * edge + x) * 4 + 3) as usize];
            let near = edge / 4;
            let far = edge - 1 - near;
            for x in [near, far] {
                for y in [near, far] {
                    assert!(alpha(x, y) > 128, "missing X stroke at ({x}, {y})");
                }
            }
            assert_eq!(alpha(near, edge / 2), 0);
        }
    }

    #[test]
    fn translucent_highlights_reach_the_requested_alpha() {
        let tint = crate::theme::palette().accent_text.opacity(0.16);
        let clear = gpui::transparent_black();
        assert_eq!(blend_color(clear, tint, 1.), tint);
        assert_eq!(blend_color(tint, clear, 0.5).a, 0.08);
    }

    struct Header(usize);

    impl Render for Header {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            card(crate::theme::palette()).w_full().child(modal_header(
                "close-history",
                "History",
                Some("long subtitle ".repeat(100)),
                crate::theme::palette(),
                cx,
                |this, _, _| this.0 += 1,
            ))
        }
    }

    #[gpui::test]
    fn modal_close_keeps_its_target_and_accepts_keyboard_and_pointer(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(760.), px(520.)), |_, _| Header(0));
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_scale_factor_change(1.25);
        let header = window.root(&mut cx).unwrap();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.focus_next(cx);
            window.draw(cx).clear(cx);
            let keystroke = gpui::Keystroke::parse("enter").unwrap();
            window.dispatch_keystroke(keystroke.clone(), cx);
            window.dispatch_event(
                gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
                cx,
            );
        });
        header.read_with(&cx, |header, _| assert_eq!(header.0, 1));
        let target = cx.debug_bounds("modal-close").unwrap();
        assert_eq!(target.size, size(px(28.), px(28.)));
        assert!(target.right() <= px(760.));
        cx.simulate_click(
            target.center() + gpui::point(px(10.), px(0.)),
            Default::default(),
        );
        header.read_with(&cx, |header, _| assert_eq!(header.0, 2));
    }

    struct Switch(bool);

    impl Render for Switch {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().flex().p(px(11.)).child(toggle_row(
                "test-toggle",
                "Test toggle",
                Some(label("Test toggle").into_any_element()),
                None,
                self.0,
                crate::theme::palette(),
                cx,
                |_, _| {},
            ))
        }
    }

    #[gpui::test]
    fn toggle_thumb_has_equal_device_pixel_insets_on_both_ends(cx: &mut TestAppContext) {
        for checked in [false, true] {
            let window = cx.add_window(move |_, _| Switch(checked));
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            for scale in [1., 1.25, 1.33, 1.5, 1.75, 2.] {
                cx.simulate_scale_factor_change(scale);
                let quads = cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    assert_eq!(window.scale_factor(), scale);
                    window.painted_quads()
                });
                let track_quad = quads
                    .iter()
                    .find(|q| {
                        q.bounds.size.width.0 == (SWITCH_WIDTH * scale).round()
                            && q.bounds.size.height.0 == (SWITCH_HEIGHT * scale).round()
                            && q.corner_radii.top_left.0 > 0.
                    })
                    .unwrap_or_else(|| {
                        panic!("no rounded track quad at scale={scale}: {quads:#?}")
                    });
                let track = track_quad.bounds;
                let thumb_quad = quads
                    .iter()
                    .find(|q| {
                        q.bounds.size.width == q.bounds.size.height
                            && track.contains(&q.bounds.center())
                            && q.corner_radii.top_left.0 > 0.
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "no circular thumb at checked={checked}, scale={scale}, track={track:?}: {quads:#?}"
                        )
                    });
                let thumb = thumb_quad.bounds;
                assert_eq!(
                    thumb.size.width.0,
                    (SWITCH_THUMB * scale).round(),
                    "thumb diameter at scale={scale}"
                );
                let horizontal = if checked {
                    track.right() - thumb.right()
                } else {
                    thumb.left() - track.left()
                };
                let expected_h = (scale * 2.).round();
                assert_eq!(horizontal.0, expected_h, "checked={checked}, scale={scale}");
                let expected_v = (track.size.height.0 - thumb.size.height.0) * 0.5;
                assert!(
                    ((thumb.top() - track.top()).0 - expected_v).abs() <= 0.5,
                    "top inset at scale={scale}"
                );
                assert!(
                    ((track.bottom() - thumb.bottom()).0 - expected_v).abs() <= 0.5,
                    "bottom inset at scale={scale}"
                );
                assert_eq!(
                    track_quad.corner_radii.top_left.0,
                    track.size.height.0 * 0.5,
                    "track should be a pill at scale={scale}"
                );
                assert_eq!(
                    thumb_quad.corner_radii.top_left.0,
                    thumb.size.height.0 * 0.5,
                    "thumb should be circular at scale={scale}"
                );
            }
        }
    }

    struct ToggleRowFixture(bool);

    impl Render for ToggleRowFixture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().flex().p(px(11.)).child(
                toggle_row(
                    "test-toggle-row",
                    "Enable feature",
                    Some(label("Enable feature").into_any_element()),
                    None,
                    self.0,
                    crate::theme::palette(),
                    cx,
                    |this, cx| {
                        this.0 = !this.0;
                        cx.notify();
                    },
                )
                .debug_selector(|| "test-toggle-row".into()),
            )
        }
    }

    #[gpui::test]
    fn toggle_row_label_is_part_of_the_click_target(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(760.), px(520.)), |_, _| ToggleRowFixture(false));
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let row = window.root(&mut cx).unwrap();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = cx.debug_bounds("test-toggle-row").unwrap();
        assert!(
            bounds.size.width > px(SWITCH_WIDTH + 8. + 20.),
            "label collapsed so only the switch fit: {bounds:?}"
        );
        cx.simulate_click(
            gpui::point(bounds.left() + px(10.), bounds.center().y),
            Default::default(),
        );
        row.read_with(&cx, |row, _| assert!(row.0));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_click(
            gpui::point(bounds.left() + px(10.), bounds.center().y),
            Default::default(),
        );
        row.read_with(&cx, |row, _| assert!(!row.0));
    }

    struct SegmentedFixture;

    impl Render for SegmentedFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = crate::theme::palette();
            div()
                .flex()
                .size_full()
                .p(px(16.))
                .bg(theme.background)
                .child(
                    div().flex().items_start().child(
                        segment_strip(theme)
                            .debug_selector(|| "seg-track".into())
                            .child(
                                segment("seg-a", true, theme)
                                    .debug_selector(|| "seg-a".into())
                                    .child(label("Alpha")),
                            )
                            .child(
                                segment("seg-b", false, theme)
                                    .debug_selector(|| "seg-b".into())
                                    .child(label("Beta")),
                            ),
                    ),
                )
        }
    }

    #[gpui::test]
    fn connected_segments_have_inset_cells_and_one_pixel_dividers(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(760.), px(520.)), |_, _| SegmentedFixture);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for width in [760., 1180.] {
            cx.simulate_resize(size(px(width), px(520.)));
            let (scale, quads) = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                (window.scale_factor(), window.painted_quads())
            });
            let track = cx.debug_bounds("seg-track").unwrap();
            let a = cx.debug_bounds("seg-a").unwrap();
            let b = cx.debug_bounds("seg-b").unwrap();
            assert!(track.left() < a.left() && b.right() < track.right());
            assert!(track.top() < a.top() && a.bottom() < track.bottom());
            assert_eq!(a.top(), b.top());
            assert_eq!(b.left() - a.right(), px(1.));
            assert_eq!(a.left() - track.left(), px(3.));
            assert_eq!(track.right() - b.right(), px(3.));
            assert_eq!(track.size.height, px(35.));
            assert_eq!(a.size.height, px(29.));
            let theme = crate::theme::palette();
            assert!(quads.iter().any(|q| {
                q.background == theme.control_track.into()
                    && q.bounds.left().0 == f32::from(track.left()) * scale
            }));
            assert!(quads.iter().any(|q| {
                q.border_color == theme.control_border
                    && q.border_widths.top.0 > 0.
                    && q.bounds.left().0 == f32::from(track.left()) * scale
            }));
            assert!(quads.iter().any(|q| {
                q.background == theme.control_selected.into()
                    && q.bounds.left().0 == f32::from(a.left()) * scale
                    && q.corner_radii.top_left.0 == SEGMENT_RADIUS * scale
            }));
            assert!(quads.iter().any(|q| {
                q.border_color == theme.control_border
                    && q.border_widths.top.0 > 0.
                    && q.bounds.left().0 == f32::from(a.left()) * scale
            }));
        }
    }
}
