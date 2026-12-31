//! Inter, SIL Open Font License (assets/fonts/OFL.txt).

use std::borrow::Cow;
use std::sync::OnceLock;

use gpui::App;

pub const FAMILY: &str = "Inter";

/// Native Windows caption glyph font when the system provides one.
///
/// Windows 11 ships Segoe Fluent Icons, while older Windows 10 installs expose
/// the same caption codepoints through Segoe MDL2 Assets. Rendering the
/// caption controls with these fonts keeps minimize/maximize/restore/close
/// pixel-identical to native windows; other platforms use bundled SVGs.
pub fn caption_icon_font() -> Option<&'static str> {
    static FONT: OnceLock<Option<&'static str>> = OnceLock::new();
    *FONT.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            let windir = std::env::var_os("WINDIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
            let fonts = windir.join("Fonts");
            if fonts.join("SegoeIcons.ttf").is_file() {
                return Some("Segoe Fluent Icons");
            }
            if fonts.join("segmdl2.ttf").is_file() {
                return Some("Segoe MDL2 Assets");
            }
        }
        None
    })
}

const INTER: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
];

/// Registers the bundled fonts with GPUI's text system. Returns whether they
/// were accepted; the app falls back to the system font when they are not.
pub fn load(cx: &App) -> bool {
    cx.text_system()
        .add_fonts(INTER.iter().map(|font| Cow::Borrowed(*font)).collect())
        .is_ok()
}
