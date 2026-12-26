//! Bundled Inter font files (SIL Open Font License, see
//! `assets/fonts/OFL.txt`).

use std::borrow::Cow;

use gpui::App;

pub const FAMILY: &str = "Inter";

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
