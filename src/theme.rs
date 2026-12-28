//! Design tokens: OKLCH values and the dark palette.

use std::sync::OnceLock;

use gpui::{Hsla, hsla, px};

/// Converts an OKLCH color to GPUI's HSLA.
fn oklch(l: f32, c: f32, h_deg: f32, alpha: f32) -> Hsla {
    let h = h_deg.to_radians();
    let a = c * h.cos();
    let b = c * h.sin();

    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let linear_r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let linear_g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let linear_b = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;

    rgb_to_hsla(
        to_srgb(linear_r),
        to_srgb(linear_g),
        to_srgb(linear_b),
        alpha,
    )
}

fn to_srgb(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn rgb_to_hsla(r: f32, g: f32, b: f32, alpha: f32) -> Hsla {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    if delta <= f32::EPSILON {
        return hsla(0.0, 0.0, lightness, alpha);
    }
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    } / 6.0;
    hsla(hue, saturation, lightness, alpha)
}

fn brand_color(rgb: [u8; 3]) -> Hsla {
    let [r, g, b] = rgb.map(|v| f32::from(v) / 255.0);
    rgb_to_hsla(r, g, b, 1.0)
}

/// Neutral surfaces, sky actions, and distinct transfer states.
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub card: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub accent: Hsla,
    pub border: Hsla,
    pub control_border: Hsla,
    pub ring: Hsla,
    pub surface_hover: Hsla,
    pub destructive: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    /// Fill for primary actions. Pair with
    /// `primary_foreground`, never as text on a dark surface.
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    /// High-contrast tone for active text, icons, links, and progress.
    pub accent_text: Hsla,
    pub control_track: Hsla,
    pub control_selected: Hsla,
    pub control_off: Hsla,
    pub sidebar: Hsla,
    pub sidebar_foreground: Hsla,
    pub sidebar_accent: Hsla,
    pub sidebar_accent_foreground: Hsla,
    pub chart_1: Hsla,
    pub chart_2: Hsla,
    pub chart_3: Hsla,
    pub chart_4: Hsla,
}

impl Palette {
    pub fn dark() -> Self {
        let sky = brand_color(crate::brand::PRIMARY);
        let success = oklch(0.79, 0.135, 155.0, 1.0);
        let warning = oklch(0.85, 0.135, 78.0, 1.0);
        Self {
            background: brand_color([28; 3]),
            foreground: oklch(0.96, 0.0, 0.0, 1.0),
            card: brand_color([36; 3]),
            muted: brand_color([48; 3]),
            muted_foreground: brand_color([190; 3]),
            accent: brand_color([64; 3]),
            border: oklch(1.0, 0.0, 0.0, 0.08),
            control_border: oklch(1.0, 0.0, 0.0, 0.135),
            ring: sky,
            surface_hover: brand_color([56; 3]),
            destructive: oklch(0.785, 0.145, 22.0, 1.0),
            success,
            warning,
            primary: sky,
            primary_hover: brand_color([122, 200, 255]),
            primary_active: brand_color([53, 160, 237]),
            primary_foreground: brand_color(crate::brand::PRIMARY_FOREGROUND),
            accent_text: sky,
            control_track: brand_color([18; 3]),
            control_selected: brand_color([58; 3]),
            control_off: brand_color([128; 3]),
            sidebar: brand_color([0; 3]),
            sidebar_foreground: oklch(0.96, 0.0, 0.0, 1.0),
            sidebar_accent: oklch(0.268, 0.0, 0.0, 1.0),
            sidebar_accent_foreground: oklch(0.96, 0.0, 0.0, 1.0),
            chart_1: success,
            chart_2: sky,
            chart_3: oklch(0.81, 0.0, 0.0, 1.0),
            chart_4: warning,
        }
    }
}

pub fn palette() -> &'static Palette {
    static DARK: OnceLock<Palette> = OnceLock::new();
    DARK.get_or_init(Palette::dark)
}

/// Applies Siphon's tonal palette tokens to `gpui_component`'s
/// active theme so native components (`Input`, `Select`, popovers) match the
/// surrounding surfaces instead of falling back to built-in shadcn colors.
pub fn apply_palette_to_component_theme(cx: &mut gpui::App) {
    let p = Palette::dark();
    gpui_component::Theme::update(cx, |theme| {
        theme.font_family = crate::fonts::FAMILY.into();
        theme.font_size = px(13.);
        theme.radius = px(crate::ui::CONTROL_RADIUS);
        theme.radius_lg = px(crate::ui::CARD_RADIUS);
        theme.shadow = true;
        theme.colors.background = p.background;
        theme.colors.foreground = p.foreground;
        theme.colors.popover = p.card;
        theme.colors.popover_foreground = p.foreground;
        theme.colors.list = p.card;
        theme.colors.list_even = p.card;
        theme.colors.list_head = p.card;
        theme.colors.list_hover = p.surface_hover;
        theme.colors.list_active = p.accent;
        theme.colors.list_active_border = p.accent;
        theme.colors.list_highlight_foreground = p.foreground;
        theme.colors.muted = p.muted;
        theme.colors.muted_foreground = p.muted_foreground;
        theme.colors.accent = p.accent;
        theme.colors.accent_foreground = p.foreground;
        theme.colors.secondary = p.muted;
        theme.colors.secondary_foreground = p.foreground;
        theme.colors.secondary_hover = p.surface_hover;
        theme.colors.secondary_active = p.accent;
        theme.colors.border = p.border;
        // GPUI Component gates its native focus ring on a bordered input.
        // Hide the resting stroke while retaining focus handling and geometry.
        theme.colors.input = gpui::transparent_black();
        theme.colors.primary = p.primary;
        theme.colors.primary_foreground = p.primary_foreground;
        theme.colors.primary_hover = p.primary_hover;
        theme.colors.primary_active = p.primary_active;
        theme.colors.button_primary = p.primary;
        theme.colors.button_primary_foreground = p.primary_foreground;
        theme.colors.button_primary_hover = p.primary_hover;
        theme.colors.button_primary_active = p.primary_active;
        theme.colors.ring = p.ring;
        theme.colors.caret = p.accent_text;
        theme.colors.selection = p.accent_text.opacity(0.24);
        theme.colors.link = p.accent_text;
        theme.colors.link_hover = p.foreground;
        theme.colors.link_active = p.accent_text;
        theme.colors.progress_bar = p.accent_text;
        theme.colors.drag_border = p.ring;
        theme.colors.drop_target = p.accent_text.opacity(0.12);
        theme.colors.switch = p.control_off;
        theme.colors.switch_thumb = p.foreground;
        theme.colors.slider_bar = p.primary;
        theme.colors.slider_thumb = p.foreground;
        theme.colors.info = p.accent_text;
        theme.colors.info_hover = p.primary_hover;
        theme.colors.info_active = p.primary_active;
        theme.colors.info_foreground = p.primary_foreground;
        theme.colors.button_info = p.muted;
        theme.colors.button_info_hover = p.surface_hover;
        theme.colors.button_info_active = p.accent;
        theme.colors.button_info_foreground = p.foreground;
        theme.colors.danger = p.destructive;
        theme.colors.danger_hover = p.destructive.opacity(0.92);
        theme.colors.danger_active = p.destructive.opacity(0.84);
        theme.colors.danger_foreground = p.background;
        theme.colors.success = p.success;
        theme.colors.success_hover = p.success.opacity(0.92);
        theme.colors.success_active = p.success.opacity(0.84);
        theme.colors.success_foreground = p.background;
        theme.colors.warning = p.warning;
        theme.colors.warning_hover = p.warning.opacity(0.92);
        theme.colors.warning_active = p.warning.opacity(0.84);
        theme.colors.warning_foreground = p.background;
        theme.colors.table_active = p.control_selected;
        theme.colors.table_active_border = p.control_selected;
        theme.colors.table_hover = p.surface_hover;
        theme.colors.tab_active = p.card;
        theme.colors.tab_active_foreground = p.foreground;
        theme.colors.chart_1 = p.chart_1;
        theme.colors.chart_2 = p.chart_2;
        theme.colors.chart_3 = p.chart_3;
        theme.colors.chart_4 = p.chart_4;
        theme.colors.chart_5 = p.muted_foreground;
        theme.colors.chart_bullish = p.success;
        theme.colors.chart_bearish = p.destructive;
        theme.colors.chart_grid = p.border;
        theme.colors.blue = p.accent_text;
        theme.colors.blue_light = p.primary_hover;
        theme.colors.cyan = p.chart_3;
        theme.colors.cyan_light = p.accent_text;
        theme.colors.scrollbar_thumb = p.muted_foreground.opacity(0.45);
        theme.colors.scrollbar_thumb_hover = p.muted_foreground.opacity(0.7);
        theme.colors.title_bar = p.sidebar;
        theme.colors.title_bar_border = p.sidebar;
        theme.colors.sidebar = p.sidebar;
        theme.colors.sidebar_foreground = p.sidebar_foreground;
        theme.colors.sidebar_accent = p.sidebar_accent;
        theme.colors.sidebar_accent_foreground = p.sidebar_accent_foreground;
        theme.colors.sidebar_primary = p.primary;
        theme.colors.sidebar_primary_foreground = p.primary_foreground;
        theme.colors.sidebar_border = p.sidebar;
    });
}

/// Forces the dark `gpui_component` theme and syncs Siphon's tonal palette
/// tokens on top of it.
pub fn sync_component_theme(cx: &mut gpui::App) {
    gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
    apply_palette_to_component_theme(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_white_and_black_round_trip() {
        let white = oklch(1.0, 0.0, 0.0, 1.0);
        assert!((white.l - 1.0).abs() < 0.001);
        assert!((white.s - 0.0).abs() < 0.001);

        let black = oklch(0.0, 0.0, 0.0, 1.0);
        assert!((black.l - 0.0).abs() < 0.001);
    }

    #[test]
    fn oklch_matches_known_srgb_conversion() {
        // oklch(0.63683 0.20785 25.331) is Tailwind red-500 (#ef4444),
        // which in HSL is hsl(0, 84.2%, 60.2%): G and B are equal.
        let red = oklch(0.636_83, 0.207_85, 25.331, 1.0);
        // Hue wraps: 0.99999 and 0.0 are the same angle.
        assert!(red.h.min(1.0 - red.h) < 0.002, "hue {}", red.h);
        assert!((red.s - 0.842).abs() < 0.01, "sat {}", red.s);
        assert!((red.l - 0.602).abs() < 0.01, "light {}", red.l);
    }

    #[test]
    fn surfaces_step_up_from_shell_to_controls() {
        let p = Palette::dark();
        assert_eq!(p.sidebar, brand_color([0; 3]));
        assert_eq!(p.background, brand_color([28; 3]));
        assert_eq!(p.primary, brand_color([83, 183, 255]));
        assert_eq!(p.primary_foreground, brand_color([10, 18, 26]));
        assert!(p.primary_active.l < p.primary.l && p.primary.l < p.primary_hover.l);
        assert!(p.sidebar.l < p.control_track.l);
        assert!(p.control_track.l < p.background.l);
        assert!(p.background.l < p.card.l);
        assert!(p.card.l < p.muted.l);
        assert!(p.muted.l < p.surface_hover.l);
    }

    #[test]
    fn button_labels_and_secondary_text_have_sufficient_contrast() {
        fn luminance(color: Hsla) -> f32 {
            let c = color.to_rgb();
            let linear = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        }
        let p = Palette::dark();
        for (lighter, darker) in [
            (p.primary, p.primary_foreground),
            (p.primary_active, p.primary_foreground),
            (p.primary_hover, p.primary_foreground),
            (p.foreground, p.background),
            (p.foreground, p.control_track),
            (p.muted_foreground, p.control_track),
            (p.accent_text, p.control_track),
            (p.foreground, p.card),
            (p.muted_foreground, p.muted),
            (p.muted_foreground, p.accent),
            (p.sidebar_accent_foreground, p.sidebar_accent),
            (p.destructive, p.background),
            (p.destructive, p.accent),
            (p.muted_foreground, p.control_selected),
            (p.accent_text, p.control_selected),
            (p.accent_text, p.card),
            (p.ring, p.background),
            (p.ring, p.muted),
            (p.warning, p.primary_foreground),
            (p.success, p.primary_foreground),
            (p.destructive, p.primary_foreground),
            (p.foreground, p.muted),
            (p.foreground, p.surface_hover),
            (p.foreground, p.accent),
            (p.chart_2, p.card),
            (p.chart_3, p.card),
            (p.success, p.control_selected),
            (p.warning, p.control_selected),
            (p.destructive, p.control_selected),
        ] {
            assert!((luminance(lighter) + 0.05) / (luminance(darker) + 0.05) >= 4.5);
        }

        for (lighter, darker) in [(p.foreground, p.control_off), (p.control_off, p.card)] {
            assert!((luminance(lighter) + 0.05) / (luminance(darker) + 0.05) >= 3.);
        }

        // Alpha-composited tinted semantic buttons (Start / Stop / GhostDanger)
        // must remain WCAG AA legible over card and background in every state.
        let composite = |fg: Hsla, alpha: f32, bg: Hsla| -> Hsla {
            let f = fg.to_rgb();
            let b = bg.to_rgb();
            rgb_to_hsla(
                f.r * alpha + b.r * (1.0 - alpha),
                f.g * alpha + b.g * (1.0 - alpha),
                f.b * alpha + b.b * (1.0 - alpha),
                1.0,
            )
        };
        for surface in [p.background, p.card] {
            for alpha in [0.11, 0.14, 0.16, 0.19] {
                let tinted = composite(p.destructive, alpha, surface);
                let ratio = (luminance(p.destructive) + 0.05) / (luminance(tinted) + 0.05);
                assert!(ratio >= 4.5, "destructive tint alpha {alpha}: {ratio:.2}");
            }
            for alpha in [0.12, 0.18, 0.22] {
                let tinted = composite(p.success, alpha, surface);
                let ratio = (luminance(p.success) + 0.05) / (luminance(tinted) + 0.05);
                assert!(ratio >= 4.5, "success tint alpha {alpha}: {ratio:.2}");
            }
        }
    }

    #[gpui::test]
    async fn component_theme_maps_neutral_and_chart_tokens(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            sync_component_theme(cx);
            let theme = gpui_component::Theme::global(cx);
            let colors = theme.colors;
            let p = palette();
            assert_eq!(theme.radius, px(crate::ui::CONTROL_RADIUS));
            assert_eq!(theme.radius_lg, px(crate::ui::CARD_RADIUS));
            assert_eq!(colors.background, p.background);
            assert_eq!(colors.title_bar, p.sidebar);
            assert_eq!(colors.input.a, 0.);
            assert_eq!(colors.button_primary_foreground, p.primary_foreground);
            assert_eq!(colors.button_primary_hover, p.primary_hover);
            assert_eq!(colors.button_primary_active, p.primary_active);
            for color in [
                colors.primary,
                colors.button_primary,
                colors.ring,
                colors.caret,
                colors.link,
                colors.progress_bar,
                colors.drag_border,
                colors.info,
                colors.slider_bar,
                colors.chart_2,
                colors.blue,
            ] {
                assert_eq!(color, p.primary);
            }
            assert_eq!(colors.selection, p.primary.opacity(0.24));
            assert_eq!(colors.drop_target, p.primary.opacity(0.12));
            assert_eq!(colors.switch, p.control_off);
            assert_eq!(colors.switch_thumb, p.foreground);
        });
    }

    #[test]
    fn neutral_surfaces_and_controls_have_zero_saturation() {
        let p = Palette::dark();
        for (name, color) in [
            ("sidebar", p.sidebar),
            ("background", p.background),
            ("card", p.card),
            ("muted", p.muted),
            ("surface_hover", p.surface_hover),
            ("accent", p.accent),
            ("control_track", p.control_track),
            ("control_selected", p.control_selected),
            ("control_off", p.control_off),
            ("sidebar_accent", p.sidebar_accent),
            ("foreground", p.foreground),
            ("muted_foreground", p.muted_foreground),
            ("sidebar_foreground", p.sidebar_foreground),
            ("sidebar_accent_foreground", p.sidebar_accent_foreground),
            ("border", p.border),
            ("control_border", p.control_border),
            ("chart_3", p.chart_3),
        ] {
            assert!(
                color.s <= 0.001,
                "{name} has non-zero saturation {}",
                color.s
            );
            let rgb = color.to_rgb();
            let max_delta = (rgb.r - rgb.g)
                .abs()
                .max((rgb.g - rgb.b).abs())
                .max((rgb.r - rgb.b).abs());
            assert!(
                max_delta <= 0.002,
                "{name} is tinted in sRGB: ({}, {}, {})",
                rgb.r,
                rgb.g,
                rgb.b
            );
        }
    }
}
