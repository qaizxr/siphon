//! Light and dark desktop palettes shared by custom and GPUI controls.

use std::sync::OnceLock;

use gpui::{Hsla, hsla, px};

/// Converts an OKLCH color to GPUI's HSLA.
#[cfg(test)]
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

#[cfg(test)]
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

/// Mix two opaque colors in sRGB. Used for the subtly tinted footer strip.
fn mix_opaque(color: Hsla, toward: Hsla, amount: f32) -> Hsla {
    let a = color.to_rgb();
    let b = toward.to_rgb();
    rgb_to_hsla(
        a.r + (b.r - a.r) * amount,
        a.g + (b.g - a.g) * amount,
        a.b + (b.b - a.b) * amount,
        1.0,
    )
}

/// Surface, action and transfer colors for the active appearance.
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
    /// `primary_foreground` for legible action labels.
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    /// High-contrast tone for active text, icons, links, and progress.
    pub accent_text: Hsla,
    pub control_track: Hsla,
    pub control_selected: Hsla,
    pub sidebar: Hsla,
    pub sidebar_foreground: Hsla,
    pub sidebar_accent: Hsla,
    pub sidebar_accent_foreground: Hsla,
    pub sidebar_primary: Hsla,
    pub sidebar_primary_foreground: Hsla,
    pub chart_1: Hsla,
    pub chart_2: Hsla,
    pub chart_3: Hsla,
    pub chart_4: Hsla,
    pub chart_5: Hsla,
    /// Muted icon ink in the navigation sidebar.
    pub sidebar_icon: Hsla,
    /// Secondary label and accessory ink in the navigation sidebar.
    pub sidebar_dim: Hsla,
    /// Translucent blue selection wash over rows, nav items, and selected segments.
    pub selection: Hsla,
    /// Subtle hover wash over rows, nav items, and ghost controls.
    pub overlay: Hsla,
    /// Empty progress tracks.
    pub progress_track: Hsla,
    /// Off-state switch track.
    pub switch_off: Hsla,
    /// Paused progress bar fill.
    pub paused_bar: Hsla,
    /// Quietly tinted footer strip.
    pub footer: Hsla,
    /// Caption button ink (white on dark, near-black on light).
    pub caption_foreground: Hsla,
    /// Native translucent hover wash for minimize/maximize.
    pub caption_hover: Hsla,
    /// Native translucent pressed wash for minimize/maximize.
    pub caption_pressed: Hsla,
    /// Native Windows 11 close-button hover fill.
    pub caption_close_hover: Hsla,
    /// Pressed close-button fill.
    pub caption_close_pressed: Hsla,
    /// Glyph ink over the red close-button fill.
    pub caption_close_foreground: Hsla,
}

impl Palette {
    pub fn dark() -> Self {
        Self::new(true)
    }

    pub fn light() -> Self {
        Self::new(false)
    }

    fn new(dark: bool) -> Self {
        let tone = |day, night| Hsla::from(gpui::rgb(if dark { night } else { day }));
        let alpha = |day, night| Hsla::from(gpui::rgba(if dark { night } else { day }));
        let paper = tone(0xffffff, 0x191b21);
        let ink = tone(0x162031, 0xf4f6fa);
        let soft = tone(0xf3f5f8, 0x272b32);
        let sky = tone(0x125dc8, 0x78b9ff);
        let blue = tone(0x1878f6, 0x4ca2ff);
        let green = tone(0x0c6d4d, 0x65ddb0);
        let amber = tone(0x986016, 0xffbf61);
        let violet = tone(0x8257ea, 0xb498ff);
        let red = tone(0xb8203a, 0xffa8b4);
        let sidebar = tone(0xf4f4f5, 0x202124);
        let dim = tone(0x5f6773, 0x969da7);
        let card = alpha(0xffffffd9, 0x30343cf2);
        let selection = alpha(0x267df421, 0x5398ff30);
        let overlay = alpha(0x2357880c, 0xd8e7ff0e);
        Self {
            background: paper,
            foreground: ink,
            card,
            muted: soft,
            muted_foreground: tone(0x606d81, 0xaab3c1),
            accent: soft,
            border: alpha(0xe6e9efff, 0xffffff17),
            control_border: alpha(0xdce1e9ff, 0xffffff21),
            ring: sky,
            surface_hover: overlay,
            destructive: red,
            success: green,
            warning: amber,
            primary: tone(0x1269de, 0x146adf),
            primary_hover: gpui::rgb(0x1870e3).into(),
            primary_active: gpui::rgb(0x0c56c4).into(),
            primary_foreground: gpui::white(),
            accent_text: sky,
            control_track: tone(0xf3f5f8, 0x1e2128),
            control_selected: card,
            sidebar,
            sidebar_foreground: tone(0x2f343b, 0xe3e5e8),
            sidebar_accent: selection,
            sidebar_accent_foreground: sky,
            sidebar_primary: sky,
            sidebar_primary_foreground: paper,
            chart_1: green,
            chart_2: sky,
            chart_3: violet,
            chart_4: amber,
            chart_5: blue,
            sidebar_icon: tone(0x5d6571, 0xa3aab4),
            sidebar_dim: dim,
            selection,
            overlay,
            progress_track: tone(0xe9eef5, 0x343a45),
            switch_off: tone(0xa7b3c2, 0x434a57),
            paused_bar: tone(0x9daabc, 0x9daabc),
            footer: mix_opaque(soft, paper, 0.44),
            caption_foreground: tone(0x1a1a1a, 0xffffff),
            caption_hover: alpha(0x0000000f, 0xffffff0f),
            caption_pressed: alpha(0x0000001a, 0xffffff1a),
            caption_close_hover: tone(0xc42b1c, 0xc42b1c),
            caption_close_pressed: tone(0xb52619, 0xb52619),
            caption_close_foreground: gpui::white(),
        }
    }
}

// The application has one window. GPUI draws it and all overlays on the UI thread.
thread_local! {
    static DARK_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn dark_mode() -> bool {
    DARK_MODE.get()
}

pub fn set_dark_mode(enabled: bool, cx: &mut gpui::App) {
    DARK_MODE.set(enabled);
    sync_component_theme(cx);
    cx.refresh_windows();
}

pub fn palette() -> &'static Palette {
    static LIGHT: OnceLock<Palette> = OnceLock::new();
    static DARK: OnceLock<Palette> = OnceLock::new();
    if dark_mode() {
        DARK.get_or_init(Palette::dark)
    } else {
        LIGHT.get_or_init(Palette::light)
    }
}

/// Applies Siphon's tonal palette tokens to `gpui_component`'s
/// active theme so native components (`Input`, `Select`, popovers) match the
/// surrounding surfaces instead of falling back to built-in shadcn colors.
pub fn apply_palette_to_component_theme(cx: &mut gpui::App) {
    let p = palette();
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
        theme.colors.list_hover = p.overlay;
        theme.colors.list_active = p.selection;
        theme.colors.list_active_border = p.selection;
        theme.colors.list_highlight_foreground = p.foreground;
        theme.colors.muted = p.muted;
        theme.colors.muted_foreground = p.muted_foreground;
        theme.colors.accent = p.accent;
        theme.colors.accent_foreground = p.foreground;
        theme.colors.secondary = p.muted;
        theme.colors.secondary_foreground = p.foreground;
        theme.colors.secondary_hover = p.overlay;
        theme.colors.secondary_active = p.accent;
        theme.colors.border = p.border;
        theme.colors.input = p.control_border;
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
        theme.colors.selection = p.selection;
        theme.colors.link = p.accent_text;
        theme.colors.link_hover = p.foreground;
        theme.colors.link_active = p.accent_text;
        theme.colors.progress_bar = p.primary;
        theme.colors.drag_border = p.ring;
        theme.colors.drop_target = p.selection;
        theme.colors.switch = p.switch_off;
        theme.colors.switch_thumb = p.primary_foreground;
        theme.colors.slider_bar = p.primary;
        theme.colors.slider_thumb = p.foreground;
        theme.colors.info = p.accent_text;
        theme.colors.info_hover = p.chart_3;
        theme.colors.info_active = p.primary_active;
        theme.colors.info_foreground = p.background;
        theme.colors.button_info = p.muted;
        theme.colors.button_info_hover = p.overlay;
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
        theme.colors.table_active = p.selection;
        theme.colors.table_active_border = p.selection;
        theme.colors.table_hover = p.overlay;
        theme.colors.tab_active = p.control_selected;
        theme.colors.tab_active_foreground = p.foreground;
        theme.colors.chart_1 = p.chart_1;
        theme.colors.chart_2 = p.chart_2;
        theme.colors.chart_3 = p.chart_3;
        theme.colors.chart_4 = p.chart_4;
        theme.colors.chart_5 = p.chart_5;
        theme.colors.chart_bullish = p.success;
        theme.colors.chart_bearish = p.destructive;
        theme.colors.chart_grid = p.border;
        theme.colors.blue = p.accent_text;
        theme.colors.blue_light = p.chart_3;
        theme.colors.cyan = p.chart_3;
        theme.colors.cyan_light = p.chart_1;
        theme.colors.scrollbar_thumb = p.muted_foreground.opacity(0.45);
        theme.colors.scrollbar_thumb_hover = p.muted_foreground.opacity(0.7);
        theme.colors.title_bar = p.sidebar;
        theme.colors.title_bar_border = p.sidebar;
        theme.colors.sidebar = p.sidebar;
        theme.colors.sidebar_foreground = p.sidebar_foreground;
        theme.colors.sidebar_accent = p.sidebar_accent;
        theme.colors.sidebar_accent_foreground = p.sidebar_accent_foreground;
        theme.colors.sidebar_primary = p.sidebar_primary;
        theme.colors.sidebar_primary_foreground = p.sidebar_primary_foreground;
        theme.colors.sidebar_border = p.border;
    });
}

/// GPUI honors this switch for both time-based animations and springs.
#[cfg(windows)]
pub fn sync_motion(cx: &mut gpui::App) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled: i32 = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one Win32 BOOL to this local.
    let read = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
    };
    if read != 0 {
        cx.set_reduce_motion(enabled == 0);
    }
}

pub fn sync_component_theme(cx: &mut gpui::App) {
    #[cfg(windows)]
    sync_motion(cx);
    use gpui_component::ThemeMode;
    gpui_component::Theme::change(
        if dark_mode() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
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

    fn composite(fg: Hsla, bg: Hsla) -> Hsla {
        let f = fg.to_rgb();
        let b = bg.to_rgb();
        let a = fg.a;
        rgb_to_hsla(
            f.r * a + b.r * (1.0 - a),
            f.g * a + b.g * (1.0 - a),
            f.b * a + b.b * (1.0 - a),
            1.0,
        )
    }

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

    fn ratio_of(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn sidebar_surface_is_neutral() {
        for p in [Palette::light(), Palette::dark()] {
            let rgb = p.sidebar.to_rgb();
            let spread = rgb.r.max(rgb.g).max(rgb.b) - rgb.r.min(rgb.g).min(rgb.b);
            assert!(spread < 0.02, "sidebar has a color tint: {rgb:?}");
            assert_ne!(p.sidebar, p.background);
        }
    }

    #[test]
    fn hierarchy_and_interactive_states() {
        let p = Palette::dark();
        assert_eq!(p.ring, p.accent_text);
        assert_eq!(p.sidebar_primary, p.accent_text);
        assert_eq!(p.chart_2, p.accent_text);
        assert_ne!(p.chart_2, p.chart_3);
        assert!(p.primary_active.l < p.primary.l && p.primary.l < p.primary_hover.l);
        assert_ne!(p.sidebar, p.background);
        assert!(p.background.l < p.control_track.l);
        assert!(p.background.l < p.card.l);
        assert!(p.muted.l < p.card.l);
        assert_ne!(p.muted, p.surface_hover);
        assert!(p.surface_hover.a < 1.0);
        assert!(p.switch_off.l > p.card.l && p.switch_off.l < 0.35);
        assert!(p.switch_off.l < Palette::light().switch_off.l);
    }

    #[test]
    fn button_labels_and_secondary_text_have_sufficient_contrast() {
        for p in [Palette::dark(), Palette::light()] {
            let paper = p.background;
            let card = composite(p.card, paper);
            let surface_hover = composite(p.surface_hover, paper);
            let control_selected = composite(p.control_selected, card);
            let sidebar_accent = composite(p.sidebar_accent, p.sidebar);
            for (index, (lighter, darker)) in [
                (p.primary, p.primary_foreground),
                (p.primary_active, p.primary_foreground),
                (p.primary_hover, p.primary_foreground),
                (p.foreground, p.background),
                (p.foreground, p.control_track),
                (p.muted_foreground, p.control_track),
                (p.accent_text, p.control_track),
                (p.foreground, card),
                (p.muted_foreground, p.muted),
                (p.muted_foreground, p.accent),
                (p.sidebar_accent_foreground, sidebar_accent),
                (p.destructive, p.background),
                (p.destructive, p.accent),
                (p.muted_foreground, control_selected),
                (p.accent_text, control_selected),
                (p.accent_text, card),
                (p.warning, p.background),
                (p.success, p.background),
                (p.foreground, p.muted),
                (p.foreground, surface_hover),
                (p.foreground, p.accent),
                (p.chart_2, card),
                (p.chart_3, card),
                (p.sidebar_primary, p.sidebar_primary_foreground),
                (p.muted_foreground, p.sidebar),
                (p.muted_foreground, surface_hover),
                (p.success, control_selected),
                (p.warning, control_selected),
                (p.destructive, control_selected),
            ]
            .into_iter()
            .enumerate()
            {
                let ratio = ratio_of(lighter, darker);
                assert!(ratio >= 4.5, "contrast pair {index}: {ratio:.2}");
            }

            for (lighter, darker) in [(p.ring, p.background), (p.ring, p.muted), (p.chart_3, card)]
            {
                assert!(ratio_of(lighter, darker) >= 3.);
            }

            // Alpha-composited tinted semantic buttons (Start / Stop / GhostDanger)
            // must remain WCAG AA legible over card and background in every state.
            let tint = |fg: Hsla, alpha: f32, bg: Hsla| -> Hsla {
                let f = fg.to_rgb();
                let b = bg.to_rgb();
                rgb_to_hsla(
                    f.r * alpha + b.r * (1.0 - alpha),
                    f.g * alpha + b.g * (1.0 - alpha),
                    f.b * alpha + b.b * (1.0 - alpha),
                    1.0,
                )
            };
            for surface in [paper, card] {
                for alpha in [0.11, 0.14, 0.18, 0.19, 0.2] {
                    let tinted = tint(p.destructive, alpha, surface);
                    let ratio = ratio_of(p.destructive, tinted);
                    assert!(ratio >= 4.5, "destructive tint alpha {alpha}: {ratio:.2}");
                }
                for alpha in [0.12, 0.18, 0.22] {
                    let tinted = tint(p.success, alpha, surface);
                    let ratio = ratio_of(p.success, tinted);
                    assert!(ratio >= 4.5, "success tint alpha {alpha}: {ratio:.2}");
                }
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
            assert_eq!(colors.input, p.control_border);
            assert_eq!(colors.button_primary_foreground, p.primary_foreground);
            assert_eq!(colors.button_primary_hover, p.primary_hover);
            assert_eq!(colors.button_primary_active, p.primary_active);
            for color in [
                colors.primary,
                colors.button_primary,
                colors.progress_bar,
                colors.slider_bar,
            ] {
                assert_eq!(color, p.primary);
            }
            assert_eq!(colors.chart_5, p.chart_5);
            assert_eq!(colors.ring, p.ring);
            for color in [
                colors.caret,
                colors.link,
                colors.info,
                colors.chart_2,
                colors.blue,
                colors.sidebar_primary,
            ] {
                assert_eq!(color, p.accent_text);
            }
            assert_eq!(colors.info_foreground, p.background);
            assert_eq!(colors.danger_foreground, p.background);
            assert_eq!(colors.selection, p.selection);
            assert_eq!(colors.drop_target, p.selection);
            assert_eq!(colors.switch, p.switch_off);
            assert_eq!(colors.switch_thumb, p.primary_foreground);
            assert_eq!(colors.sidebar, p.sidebar);
            assert_eq!(colors.sidebar_border, p.border);
        });
    }

    #[test]
    fn selection_and_hover_have_distinct_surfaces() {
        let p = Palette::dark();
        let selected = composite(p.control_selected, p.background);
        let hovered = composite(p.surface_hover, p.background);
        assert!(luminance(selected) > luminance(hovered));
        assert_ne!(selected, hovered);
        assert_ne!(composite(p.sidebar_accent, p.sidebar), p.sidebar);
        assert!(p.border.a < p.control_border.a);
    }
}
