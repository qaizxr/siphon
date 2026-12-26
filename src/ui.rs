//! Small shared building blocks for the ported pages.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Context, ElementId, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, SpringAnimation, SpringConfig, StatefulInteractiveElement, Styled,
    Window, div, ease_out_quint, prelude::FluentBuilder, px, svg,
};
use gpui_component::input::Input;

use crate::theme::Palette;

/// Critically-damped snappy spring (~130ms settle, zero bounce) for tabs,
/// segments, toggles, and row selection highlights.
pub const SNAPPY_SPRING: SpringConfig = SpringConfig::new(560.0, 47.4, 1.0);

/// Critically-damped smooth spring (~220ms settle, zero bounce) for progress
/// bars and live gauge motion.
pub const SMOOTH_SPRING: SpringConfig = SpringConfig::new(240.0, 31.0, 1.0);

/// Smoothly interpolates two colors in linear RGB without hue-wheel artifacts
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
/// Inter has balanced ascent/descent metrics, so no vertical shift is needed.
pub const TEXT_OPTICAL_OFFSET: f32 = 0.0;

pub fn text_offset() -> gpui::Pixels {
    px(TEXT_OPTICAL_OFFSET)
}

/// Single-line text optically centered alongside icons and controls.
pub fn label(text: impl Into<SharedString>) -> gpui::Div {
    div().relative().top(text_offset()).child(text.into())
}

/// Prefix icon for `gpui_component::input::Input`, nudged to match the
/// internal input text's optical centerline on Windows.
pub fn input_icon(path: &'static str, size_px: f32, theme: &Palette) -> gpui::Div {
    div()
        .relative()
        .top(px(-TEXT_OPTICAL_OFFSET * 0.67))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(
            svg()
                .path(path)
                .size(px(size_px))
                .text_color(theme.muted_foreground),
        )
}

pub fn page_frame(id: &'static str, theme: &Palette) -> gpui::Stateful<gpui::Div> {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(16.))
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
        .gap(px(8.))
        .min_h(px(48.))
        .px(px(14.))
        .py(px(8.))
        .text_size(px(13.))
        .bg(theme.card.opacity(0.65))
        .border_b_1()
        .border_color(theme.border)
}

pub fn divider(theme: &Palette) -> gpui::Div {
    div()
        .flex_shrink_0()
        .w(px(1.))
        .h(px(16.))
        .mx(px(4.))
        .bg(theme.border)
}

pub fn status_bar(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(10.))
        .px(px(14.))
        .h(px(32.))
        .text_size(px(12.))
        .text_color(theme.muted_foreground)
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
}

pub fn pane() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .text_size(px(13.))
}

/// Filled field with the native focus ring.
pub fn text_input(input: Input, theme: &Palette) -> Input {
    input.bg(theme.background).rounded(px(6.)).h(px(31.))
}

/// Consistent page header with strong title hierarchy and optional subtitle + trailing actions.
pub fn page_header(
    title: &'static str,
    subtitle: Option<&'static str>,
    trailing: Option<gpui::AnyElement>,
    theme: &Palette,
) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .pb(px(14.))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .flex_1()
                .min_w(px(240.))
                .child(
                    div()
                        .text_size(px(18.))
                        .line_height(px(22.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(sub),
                    )
                }),
        )
        .when_some(trailing, |el, right| el.child(right))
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

#[allow(dead_code)]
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
    Start,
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
    let icon_color = match tone {
        ButtonTone::Primary => theme.primary_foreground,
        ButtonTone::Start => theme.success,
        ButtonTone::Stop => theme.destructive,
        ButtonTone::Destructive => theme.background,
        ButtonTone::Secondary => theme.foreground,
        ButtonTone::GhostDanger => theme.muted_foreground,
    };
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.text)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(30.))
        .flex_shrink_0()
        .whitespace_nowrap()
        .px(px(11.))
        .rounded(px(6.))
        .border_1()
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(tone == ButtonTone::Primary, |el| {
            el.bg(theme.primary)
                .border_color(theme.primary)
                .text_color(theme.primary_foreground)
                .hover(|style| {
                    style
                        .bg(theme.primary_hover)
                        .border_color(theme.primary_hover)
                })
                .active(|style| {
                    style
                        .bg(theme.primary_active)
                        .border_color(theme.primary_active)
                })
        })
        .when(tone == ButtonTone::Start, |el| {
            el.bg(theme.success.opacity(0.12))
                .border_color(theme.success.opacity(0.36))
                .text_color(theme.success)
                .hover(|style| {
                    style
                        .bg(theme.success.opacity(0.18))
                        .border_color(theme.success.opacity(0.55))
                })
                .active(|style| style.bg(theme.success.opacity(0.22)))
        })
        .when(tone == ButtonTone::Stop, |el| {
            el.bg(theme.destructive.opacity(0.11))
                .border_color(theme.destructive.opacity(0.34))
                .text_color(theme.destructive)
                .hover(|style| {
                    style
                        .bg(theme.destructive.opacity(0.16))
                        .border_color(theme.destructive.opacity(0.52))
                })
                .active(|style| style.bg(theme.destructive.opacity(0.19)))
        })
        .when(tone == ButtonTone::Destructive, |el| {
            el.bg(theme.destructive)
                .border_color(theme.destructive)
                .text_color(theme.background)
                .hover(|style| style.opacity(0.92))
                .active(|style| style.opacity(0.84))
        })
        .when(tone == ButtonTone::GhostDanger, |el| {
            el.bg(gpui::transparent_black())
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .hover(|style| {
                    style
                        .bg(theme.destructive.opacity(0.14))
                        .border_color(theme.destructive.opacity(0.45))
                        .text_color(theme.destructive)
                })
                .active(|style| style.bg(theme.destructive.opacity(0.19)))
        })
        .when(tone == ButtonTone::Secondary, |el| {
            el.bg(theme.muted)
                .border_color(theme.control_border)
                .text_color(theme.foreground)
                .hover(|style| {
                    style
                        .bg(theme.surface_hover)
                        .border_color(theme.muted_foreground.opacity(0.3))
                })
                .active(|style| style.bg(theme.accent))
        })
        .when_some(label.icon, |el, path| {
            el.child(
                svg()
                    .path(path)
                    .size(px(14.))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
        })
        .child(self::label(label.text))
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

/// Tinted emerald action button for starting, resuming, or accepting work.
pub fn start_button<T: 'static>(
    id: impl Into<ElementId>,
    label: impl Into<ActionLabel>,
    theme: &Palette,
    cx: &mut Context<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    styled_action(id, label, ButtonTone::Start, theme)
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

/// Unified width for every left sidebar across pages so switching tabs never
/// shifts the vertical divider.
pub const SIDEBAR_WIDTH: f32 = 232.0;

pub fn sidebar_shell(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .bg(theme.sidebar)
        .border_r_1()
        .border_color(theme.border)
}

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

pub fn sidebar_footer(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .min_h(px(48.))
        .px(px(12.))
        .py(px(8.))
        .border_t_1()
        .border_color(theme.border)
}

/// Sidebar labels stay aligned when counts appear or change.
#[allow(clippy::too_many_arguments)]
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
                                el.child(
                                    svg()
                                        .path(path)
                                        .size(px(15.))
                                        .flex_shrink_0()
                                        .text_color(blend_color(fg_off, accent, p)),
                                )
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
    let track_off = theme.muted;
    let track_on = theme.primary;
    let border_off = theme.control_off.opacity(0.55);
    let border_on = theme.primary;
    let thumb_off = theme.foreground.opacity(0.68);
    let thumb_on = theme.primary_foreground;
    div()
        .id(SharedString::from(id))
        .role(gpui::Role::Switch)
        .cursor_pointer()
        .relative()
        .flex()
        .items_center()
        .w(px(36.))
        .h(px(20.))
        .flex_shrink_0()
        .rounded(px(99.))
        .border_1()
        .hover(|style| style.border_color(theme.muted_foreground.opacity(0.55)))
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
        .with_spring(
            spring_id,
            SpringAnimation::new(SNAPPY_SPRING).to(checked),
            move |el, phase| {
                let p = phase.0.clamp(0.0, 1.0);
                let thumb_x = 2.0 + 16.0 * p;
                el.bg(blend_color(track_off, track_on, p))
                    .border_color(blend_color(border_off, border_on, p))
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .left(px(thumb_x))
                            .size(px(14.))
                            .rounded(px(99.))
                            .bg(blend_color(thumb_off, thumb_on, p)),
                    )
            },
        )
}

pub fn segment(
    id: impl Into<ElementId>,
    selected: bool,
    theme: &Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(26.))
        .flex_shrink_0()
        .whitespace_nowrap()
        .px(px(10.))
        .rounded(px(5.))
        .border_1()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(selected, |el| {
            el.bg(theme.control_selected)
                .border_color(theme.accent_text.opacity(0.32))
                .text_color(theme.foreground)
        })
        .when(!selected, |el| {
            el.border_color(gpui::transparent_black())
                .text_color(theme.muted_foreground)
                .hover(|style| {
                    style
                        .bg(theme.surface_hover.opacity(0.75))
                        .text_color(theme.foreground)
                })
                .active(|style| style.bg(theme.accent))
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
    let selected_bg = theme.control_selected;
    let selected_border = theme.accent_text.opacity(0.32);
    let fg_off = theme.muted_foreground;
    let fg_on = theme.foreground;
    el.with_spring(
        spring_id,
        SpringAnimation::new(SNAPPY_SPRING).to(selected),
        move |el, phase| {
            let p = phase.0.clamp(0.0, 1.0);
            el.bg(blend_color(selected_bg.opacity(0.0), selected_bg, p))
                .border_color(blend_color(
                    selected_border.opacity(0.0),
                    selected_border,
                    p,
                ))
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
        .on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
        .child(self::label(label))
}

/// Recessed segmented control track for a set of [`choice_button`]s.
pub fn segmented_group(theme: &Palette, controls: impl IntoElement) -> impl IntoElement {
    segment_strip(theme).child(controls)
}

pub fn segment_strip(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(7.))
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
}

/// Group related rows without giving each entry its own border and shadow.
pub fn item_list(theme: &Palette, rows: impl IntoIterator<Item = gpui::AnyElement>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .children(rows.into_iter().enumerate().map(|(index, row)| {
            div()
                .when(index > 0, |item| {
                    item.border_t_1().border_color(theme.border)
                })
                .child(row)
        }))
}

pub fn row_icon(path: &'static str, theme: &Palette) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(20.))
        .flex_shrink_0()
        .text_color(theme.muted_foreground)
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
        .py(px(36.))
        .child(
            div()
                .text_size(px(15.))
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
        .gap(px(12.))
        .rounded(px(10.))
        .bg(theme.card)
        .border_1()
        .border_color(theme.border)
        .p(px(16.))
}

/// Shared modal scrim for the current page.
pub fn modal_overlay(id: impl Into<ElementId>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .absolute()
        .top(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .left(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .bg(gpui::hsla(0., 0., 0., 0.68))
}

/// Consistent modal header with optional subtitle, bottom hairline, and close button.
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
        .gap(px(12.))
        .pb(px(14.))
        .border_b_1()
        .border_color(theme.border)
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
            div()
                .id(close_id)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .size(px(28.))
                .flex_shrink_0()
                .rounded(px(6.))
                .bg(theme.muted.opacity(0.7))
                .border_1()
                .border_color(theme.control_border)
                .text_color(theme.muted_foreground)
                .hover(|style| {
                    style
                        .bg(theme.surface_hover)
                        .border_color(theme.muted_foreground.opacity(0.45))
                        .text_color(theme.foreground)
                })
                .active(|style| style.bg(theme.accent))
                .on_click(cx.listener(move |this, _, window, cx| on_close(this, window, cx)))
                .child(svg().path("icons/close.svg").size(px(13.))),
        )
}

/// Consistent modal footer with subtle top hairline separator.
pub fn modal_footer(theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .pt(px(12.))
        .border_t_1()
        .border_color(theme.border)
}

pub fn error_line(message: SharedString, theme: &Palette) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(5.))
        .bg(theme.destructive.opacity(0.12))
        .border_1()
        .border_color(theme.destructive.opacity(0.45))
        .px(px(12.))
        .py(px(9.))
        .text_size(px(13.))
        .text_color(theme.destructive)
        .child(
            svg()
                .path("icons/close.svg")
                .size(px(14.))
                .flex_shrink_0()
                .text_color(theme.destructive),
        )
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
