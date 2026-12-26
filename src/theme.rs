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

/// Neutral window surfaces with blue actions and distinct transfer states.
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
    /// Readable blue for text, icons, links, and progress on neutral surfaces.
    pub accent_text: Hsla,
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
        Self {
            background: oklch(0.198, 0.009, 255.0, 1.0),
            foreground: oklch(0.955, 0.004, 250.0, 1.0),
            card: oklch(0.238, 0.010, 255.0, 1.0),
            muted: oklch(0.282, 0.011, 255.0, 1.0),
            muted_foreground: oklch(0.755, 0.014, 250.0, 1.0),
            accent: oklch(0.358, 0.015, 255.0, 1.0),
            border: oklch(1.0, 0.0, 0.0, 0.08),
            control_border: oklch(1.0, 0.0, 0.0, 0.135),
            ring: oklch(0.71, 0.145, 245.0, 1.0),
            surface_hover: oklch(0.326, 0.013, 255.0, 1.0),
            destructive: oklch(0.72, 0.165, 22.0, 1.0),
            success: oklch(0.76, 0.135, 155.0, 1.0),
            warning: oklch(0.81, 0.135, 78.0, 1.0),
            primary: brand_color(crate::brand::PRIMARY),
            primary_hover: oklch(0.75, 0.136, 245.0, 1.0),
            primary_active: oklch(0.64, 0.14, 245.0, 1.0),
            primary_foreground: brand_color(crate::brand::PRIMARY_FOREGROUND),
            accent_text: oklch(0.785, 0.125, 242.0, 1.0),
            control_selected: oklch(0.305, 0.042, 246.0, 1.0),
            control_off: oklch(0.46, 0.014, 252.0, 1.0),
            sidebar: oklch(0.165, 0.008, 255.0, 1.0),
            sidebar_foreground: oklch(0.955, 0.004, 250.0, 1.0),
            sidebar_accent: oklch(0.268, 0.045, 246.0, 1.0),
            sidebar_accent_foreground: oklch(0.955, 0.004, 250.0, 1.0),
            chart_1: oklch(0.76, 0.135, 155.0, 1.0),
            chart_2: oklch(0.75, 0.14, 242.0, 1.0),
            chart_3: oklch(0.76, 0.125, 294.0, 1.0),
            chart_4: oklch(0.81, 0.135, 78.0, 1.0),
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
        theme.radius = px(6.);
        theme.radius_lg = px(10.);
        theme.shadow = true;
        theme.colors.background = p.card;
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
        theme.colors.input = p.control_border;
        theme.colors.primary = p.primary;
        theme.colors.primary_foreground = p.primary_foreground;
        theme.colors.primary_hover = p.primary_hover;
        theme.colors.primary_active = p.primary_active;
        theme.colors.ring = p.ring;
        theme.colors.caret = p.accent_text;
        theme.colors.selection = p.accent_text.opacity(0.28);
        theme.colors.link = p.accent_text;
        theme.colors.link_hover = p.foreground;
        theme.colors.link_active = p.accent_text;
        theme.colors.danger = p.destructive;
        theme.colors.danger_foreground = p.background;
        theme.colors.success = p.success;
        theme.colors.warning = p.warning;
        theme.colors.scrollbar_thumb = p.muted_foreground.opacity(0.45);
        theme.colors.scrollbar_thumb_hover = p.muted_foreground.opacity(0.7);
        theme.colors.title_bar = p.sidebar;
        theme.colors.title_bar_border = p.sidebar;
        theme.colors.sidebar = p.sidebar;
        theme.colors.sidebar_foreground = p.sidebar_foreground;
        theme.colors.sidebar_accent = p.sidebar_accent;
        theme.colors.sidebar_accent_foreground = p.sidebar_accent_foreground;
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
    fn surfaces_step_up_from_navigation_to_controls() {
        let p = Palette::dark();
        assert!(p.sidebar.l < p.background.l);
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
            (p.muted_foreground, p.muted),
            (p.sidebar_accent_foreground, p.sidebar_accent),
            (p.destructive, p.background),
            (p.muted_foreground, p.control_selected),
            (p.accent_text, p.control_selected),
            (p.success, p.control_selected),
            (p.warning, p.control_selected),
            (p.destructive, p.control_selected),
        ] {
            assert!((luminance(lighter) + 0.05) / (luminance(darker) + 0.05) >= 4.5);
        }
    }
}
