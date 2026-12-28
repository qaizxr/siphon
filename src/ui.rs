//! Shared controls, layout and motion. See docs/DESIGN.md.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Context, ElementId, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, SpringAnimation, SpringConfig, StatefulInteractiveElement, Styled,
    Window, div, ease_out_quint, prelude::FluentBuilder, px, svg,
};
use gpui_component::input::Input;

use crate::theme::Palette;

const CONTROL_HEIGHT: f32 = 32.;
const CONTROL_GAP: f32 = 8.;
const INSET: f32 = 16.;
const GROUP_GAP: f32 = 16.;
/// Corner radius for standard 32px controls: buttons, icon buttons, inputs,
/// selects, tabs, inline chips, and alert banners.
pub const CONTROL_RADIUS: f32 = 6.;
/// Keep hover fills flush with the surrounding group.
pub const SEGMENT_RADIUS: f32 = 5.;
/// Outer corners of framed lists, panels and grouped settings.
pub const GROUP_RADIUS: f32 = 8.;
/// Corner radius for compact inline badges and status chips.
pub const BADGE_RADIUS: f32 = 3.;
/// Corner radius for raised cards, modals, panels, and floating notices.
pub const CARD_RADIUS: f32 = GROUP_RADIUS;
/// Corner radius for small square checkboxes.
pub const CHECKBOX_RADIUS: f32 = 4.;
/// Corner radius for slim horizontal progress bars.
pub const PROGRESS_RADIUS: f32 = 2.;
const CLOSE_ICON: &str = "icons/close.svg";

// GPUI only paints an SVG if the SVG itself has a text color.
fn glyph(path: &'static str, size: f32, color: Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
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
        .focus_visible(|style| {
            style.shadow(vec![
                gpui::BoxShadow::new(px(0.), px(0.), theme.ring).spread_radius(px(3.)),
                gpui::BoxShadow::new(px(0.), px(0.), theme.background).spread_radius(px(1.)),
            ])
        })
}

/// Critically-damped snappy spring (~130ms settle, zero bounce) for tabs,
/// segments, toggles, and row selection highlights.
pub const SNAPPY_SPRING: SpringConfig = SpringConfig::new(560.0, 47.4, 1.0);

/// Critically-damped smooth spring (~220ms settle, zero bounce) for progress
/// bars and live gauge motion.
pub const SMOOTH_SPRING: SpringConfig = SpringConfig::new(240.0, 31.0, 1.0);

/// Smoothly interpolates two colors in sRGB without hue-wheel artifacts
/// or dark fringes when transitioning to or from transparency.
pub fn blend_color(from: Hsla, to: Hsla, phase: f32) -> Hsla {
    let t = phase.clamp(0.0, 1.0);
    if from.a <= 0.001 {
        return to.opacity(to.a * t);
    }
    if to.a <= 0.001 {
        return from.opacity(from.a * (1.0 - t));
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

/// Crisp opacity fade-in with zero positional movement, suitable for route and
/// section changes.
pub fn fade_in_view<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(115)).with_easing(ease_out_quint()),
        |el, delta| el.opacity(0.84 + 0.16 * delta),
    )
}

/// Crisp opacity fade-in for modal overlays and cards.
pub fn fade_in_modal<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(130)).with_easing(ease_out_quint()),
        |el, delta| el.opacity(delta),
    )
}

/// Optical vertical correction for single-line text alongside icons.
/// DM Sans's cap-height center sits within 0.1px of the line-box center at 13px.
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

/// Prefix icon centered on the text input's line.
pub fn input_icon(path: &'static str, size_px: f32, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(glyph(path, size_px, theme.muted_foreground))
}

pub fn page_frame(id: &'static str, theme: &Palette) -> gpui::Stateful<gpui::Div> {
    div()
        .flex()
        .flex_col()
        .gap(px(GROUP_GAP))
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .p(px(INSET))
        .text_size(px(13.))
        .id(id)
        .overflow_y_scroll()
        .text_color(theme.foreground)
}

/// Persistent command strip, separate from the scrolling list or form.
pub fn toolbar(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .flex_wrap()
        .gap(px(CONTROL_GAP))
        .min_w_0()
        .px(px(INSET))
        .py(px(CONTROL_GAP))
        .text_size(px(13.))
        .text_color(theme.foreground)
}

/// Compatibility spacer between control groups. No separator line.
pub fn divider(_theme: &Palette) -> gpui::Div {
    div().flex_shrink_0().w(px(0.))
}

pub fn status_bar(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(CONTROL_GAP))
        .px(px(INSET))
        .min_h(px(CONTROL_HEIGHT))
        .text_size(px(12.))
        .text_color(theme.muted_foreground)
}

pub fn pane() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .min_h_0()
        .text_size(px(13.))
}

/// Filled field with the native focus ring.
pub fn text_input(input: Input, theme: &Palette) -> Input {
    input
        .bg(theme.muted)
        .rounded(px(CONTROL_RADIUS))
        .h(px(CONTROL_HEIGHT))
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
                .text_size(px(13.))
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
    text: &'static str,
}
impl From<&'static str> for ActionLabel {
    fn from(text: &'static str) -> Self {
        Self { icon: None, text }
    }
}

pub fn icon_label(path: &'static str, text: &'static str) -> ActionLabel {
    ActionLabel {
        icon: Some(path),
        text,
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
    let (fg, fill, hover, pressed) = match tone {
        ButtonTone::Primary => (
            theme.primary_foreground,
            theme.primary,
            theme.primary_hover,
            theme.primary_active,
        ),
        ButtonTone::Secondary => (
            theme.foreground,
            theme.card,
            theme.surface_hover,
            theme.accent,
        ),
        ButtonTone::Stop => (
            theme.destructive,
            theme.destructive.opacity(0.11),
            theme.destructive.opacity(0.16),
            theme.destructive.opacity(0.19),
        ),
        ButtonTone::Destructive => (
            theme.primary_foreground,
            theme.destructive,
            theme.destructive.opacity(0.92),
            theme.destructive.opacity(0.84),
        ),
        ButtonTone::GhostDanger => (
            theme.muted_foreground,
            gpui::transparent_black(),
            theme.destructive.opacity(0.14),
            theme.destructive.opacity(0.19),
        ),
    };

    let hover_fg = if tone == ButtonTone::GhostDanger {
        theme.destructive
    } else {
        fg
    };

    control(id, theme)
        .role(gpui::Role::Button)
        .aria_label(label.text)
        .gap(px(6.))
        .whitespace_nowrap()
        .px(px(12.))
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .bg(fill)
        .when(tone == ButtonTone::Secondary, |el| {
            el.border_1().border_color(theme.control_border).px(px(11.))
        })
        .text_color(fg)
        .hover(move |style| {
            style
                .bg(hover)
                .text_color(hover_fg)
                .border_color(theme.control_border)
        })
        .active(|style| style.bg(pressed))
        .when_some(label.icon, |el, path| el.child(glyph(path, 16., fg)))
        .child(self::label(label.text))
}

/// A rounded-square icon action with an accessible name and a full-size pointer target.
pub fn icon_button(
    id: impl Into<ElementId>,
    path: &'static str,
    name: &'static str,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    control(id, theme)
        .role(gpui::Role::Button)
        .aria_label(name)
        .w(px(CONTROL_HEIGHT))
        .bg(theme.card)
        .border_1()
        .border_color(theme.control_border)
        .hover(|style| {
            style
                .bg(theme.surface_hover)
                .border_color(theme.control_border)
        })
        .active(|style| style.bg(theme.accent))
        .child(glyph(path, 16., theme.foreground))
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

// Compatibility for pages migrating independently to the single workspace.
// Remove these five items together when the last sidebar caller has moved.
#[allow(dead_code, reason = "legacy sidebar width")]
pub const SIDEBAR_WIDTH: f32 = 232.0;

#[allow(dead_code, reason = "legacy sidebar API during page migration")]
pub fn sidebar_shell(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .bg(theme.background)
}

#[allow(dead_code, reason = "legacy sidebar API during page migration")]
pub fn sidebar_heading(text: &'static str, theme: &Palette) -> gpui::Div {
    div()
        .pt(px(2.))
        .pb(px(5.))
        .px(px(2.))
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .child(text)
}

#[allow(dead_code, reason = "legacy sidebar API during page migration")]
pub fn sidebar_footer(_theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .min_h(px(48.))
        .px(px(12.))
        .py(px(8.))
}

/// Sidebar labels stay aligned when counts appear or change.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code, reason = "legacy sidebar API during page migration")]
pub fn sidebar_nav_row(
    id: impl Into<ElementId>,
    spring_id: impl Into<ElementId>,
    icon: Option<&'static str>,
    text: impl Into<SharedString>,
    trailing: Option<String>,
    active: bool,
    disabled: bool,
    theme: &Palette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    debug_selector: Option<&'static str>,
) -> impl IntoElement {
    let active_bg = theme.card;
    let fg_off = theme.muted_foreground;
    let fg_on = theme.foreground;
    let accent = theme.accent_text;
    let trailing = trailing.filter(|value| value != "0");
    let text = text.into();

    div()
        .id(id)
        .when_some(debug_selector, |el, sel| {
            el.debug_selector(move || sel.to_owned())
        })
        .role(gpui::Role::Tab)
        .aria_selected(active)
        .flex()
        .items_center()
        .justify_between()
        .w_full()
        .h(px(33.))
        .px(px(10.))
        .rounded(px(4.))
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(disabled, |el| el.cursor_default().opacity(0.55))
        .when(!disabled, |el| el.cursor_pointer())
        .when(!disabled && !active, |el| {
            el.hover(|style| {
                style
                    .bg(theme.card.opacity(0.65))
                    .text_color(theme.foreground)
            })
            .active(|style| style.bg(theme.muted.opacity(0.75)))
        })
        .when(!disabled, |el| el.on_click(on_click))
        .with_spring(
            spring_id,
            SpringAnimation::new(SNAPPY_SPRING).to(active),
            move |el, phase| {
                let p = phase.0.clamp(0.0, 1.0);
                el.bg(blend_color(active_bg.opacity(0.0), active_bg, p))
                    .text_color(blend_color(fg_off, fg_on, p))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .flex_1()
                            .gap(px(9.))
                            .when_some(icon, |el, path| {
                                el.child(glyph(path, 16., blend_color(fg_off, accent, p)))
                            })
                            .child(div().truncate().child(label(text.clone()))),
                    )
                    .when_some(trailing.clone(), |el, right| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .pl(px(8.))
                                .text_size(px(12.))
                                .text_color(blend_color(fg_off, fg_on, p))
                                .child(right),
                        )
                    })
            },
        )
}

/// Boolean switch with a moving thumb.
pub fn toggle<T: 'static>(
    id: String,
    checked: bool,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> impl IntoElement {
    let spring_id = SharedString::from(format!("spring-{id}"));
    let track_off = theme.control_off;
    let track_on = theme.primary;
    let thumb_off = theme.foreground;
    let thumb_on = theme.primary_foreground;
    let name = id
        .strip_prefix("setting-")
        .or_else(|| id.strip_prefix("toggle-"))
        .unwrap_or(&id)
        .replace('-', " ");

    control(SharedString::from(id), theme)
        .role(gpui::Role::Switch)
        .aria_label(name)
        .aria_toggled(checked.into())
        .w(px(40.))
        .hover(|style| style.bg(theme.surface_hover))
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
        .with_spring(
            spring_id,
            SpringAnimation::new(SNAPPY_SPRING).to(checked),
            move |el, phase| {
                let p = phase.0.clamp(0.0, 1.0);
                el.child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            // Snap the track once. Derive the thumb from those same
                            // device pixels so both caps have identical padding.
                            let scale = window.scale_factor();
                            let snap = |v: gpui::Pixels| (v * scale).round() / scale;
                            let track =
                                gpui::Bounds::new(bounds.origin.map(snap), bounds.size.map(snap));
                            let inset = snap(px(4.));
                            let diameter = track.size.height - inset * 2.;
                            let travel = track.size.width - track.size.height;
                            let thumb = gpui::Bounds::new(
                                track.origin + gpui::point(inset + snap(travel * p), inset),
                                gpui::size(diameter, diameter),
                            );
                            let track_radius = track.size.height * 0.5;
                            let thumb_radius = diameter * 0.5;
                            window.paint_quad(
                                gpui::fill(track, blend_color(track_off, track_on, p))
                                    .corner_radii(track_radius),
                            );
                            window.paint_quad(
                                gpui::fill(thumb, blend_color(thumb_off, thumb_on, p))
                                    .corner_radii(thumb_radius),
                            );
                        },
                    )
                    .w_full()
                    .h(px(24.)),
                )
            },
        )
}

pub fn segment(
    id: impl Into<ElementId>,
    selected: bool,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    control(id, theme)
        .rounded(px(SEGMENT_RADIUS))
        .bg(theme.control_track)
        .role(gpui::Role::RadioButton)
        .aria_toggled(selected.into())
        .gap(px(6.))
        .whitespace_nowrap()
        .px(px(12.))
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(selected, |el| {
            el.bg(theme.control_selected).text_color(theme.accent_text)
        })
        .when(!selected, |el| {
            el.text_color(theme.muted_foreground)
                .hover(|style| style.bg(theme.card).text_color(theme.foreground))
                .active(|style| style.bg(theme.muted))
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
    let resting_bg = theme.control_track;
    let selected_bg = theme.control_selected;
    let fg_off = theme.muted_foreground;
    let fg_on = theme.accent_text;
    el.with_spring(
        spring_id,
        SpringAnimation::new(SNAPPY_SPRING).to(selected),
        move |el, phase| {
            let p = phase.0.clamp(0.0, 1.0);
            el.bg(blend_color(resting_bg, selected_bg, p))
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
        .child(self::label(label))
}

/// Shared perimeter for tables, settings groups and connected controls.
pub fn group_frame(theme: &Palette) -> gpui::Div {
    div()
        .rounded(px(GROUP_RADIUS))
        .border_1()
        .border_color(theme.control_border)
}

/// A narrow inset keeps hover and selected fills inside the perimeter.
pub fn segment_strip(theme: &Palette) -> gpui::Div {
    group_frame(theme)
        .flex()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .gap(px(1.))
        .p(px(1.))
        .bg(theme.control_track)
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

pub fn row_icon(path: &'static str, theme: &Palette) -> gpui::Svg {
    glyph(path, 20., theme.muted_foreground)
}

pub fn empty_state(title: &'static str, hint: &'static str, theme: &Palette) -> gpui::Div {
    empty_state_with_icon(title, hint, None, theme)
}

pub fn empty_state_with_icon(
    title: &'static str,
    hint: &'static str,
    icon: Option<&'static str>,
    theme: &Palette,
) -> gpui::Div {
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
        .when_some(icon, |el, path| {
            el.child(glyph(path, 54., theme.primary).mb(px(5.)))
        })
        .child(
            div()
                .text_size(px(17.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(title),
        )
        .when(!hint.is_empty(), |el| {
            el.child(
                div()
                    .max_w(px(380.))
                    .text_center()
                    .text_size(px(13.))
                    .line_height(px(19.))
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
        .gap(px(GROUP_GAP))
        .rounded(px(CARD_RADIUS))
        .bg(theme.card)
        .border_1()
        .border_color(theme.border)
        .p(px(INSET - 1.))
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
        .bg(gpui::hsla(0., 0., 0., 0.68))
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
                        .text_size(px(16.))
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
            icon_button(close_id, CLOSE_ICON, "Close", theme)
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
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(CONTROL_RADIUS))
        .bg(theme.destructive.opacity(0.12))
        .px(px(12.))
        .py(px(9.))
        .text_size(px(13.))
        .text_color(theme.destructive)
        .child(glyph(CLOSE_ICON, 16., theme.destructive))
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
) {
    let Some(task) = siphon_core::async_rt::try_spawn(future) else {
        // No backend runtime (unit tests): nothing to run.
        return;
    };
    cx.spawn(async move |this, cx| {
        if let Ok(result) = task.await {
            this.update(cx, |state, cx| apply(state, result, cx)).ok();
        }
    })
    .detach();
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
        assert_eq!(target.size, size(px(32.), px(32.)));
        assert!(target.right() <= px(760.));
        cx.simulate_click(
            target.center() + gpui::point(px(13.), px(0.)),
            Default::default(),
        );
        header.read_with(&cx, |header, _| assert_eq!(header.0, 2));
    }

    struct Switch(bool);

    impl Render for Switch {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().flex().p(px(11.)).child(toggle(
                "test-toggle".into(),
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
                        q.bounds.size.width.0 == (40. * scale).round()
                            && q.bounds.size.height.0 == (24. * scale).round()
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
                    .unwrap();
                let thumb = thumb_quad.bounds;
                let inset = (4. * scale).round();
                let horizontal = if checked {
                    track.right() - thumb.right()
                } else {
                    thumb.left() - track.left()
                };
                assert_eq!(horizontal.0, inset, "checked={checked}, scale={scale}");
                assert_eq!((thumb.top() - track.top()).0, inset);
                assert_eq!((track.bottom() - thumb.bottom()).0, inset);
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
            assert_eq!(a.left() - track.left(), px(2.));
            assert_eq!(track.right() - b.right(), px(2.));
            let theme = crate::theme::palette();
            for (bounds, color) in [(a, theme.control_selected), (b, theme.control_track)] {
                assert!(quads.iter().any(|q| q.background == color.into()
                    && q.bounds.left().0 == f32::from(bounds.left()) * scale
                    && q.corner_radii.top_left.0 == SEGMENT_RADIUS * scale));
            }
        }
    }
}
