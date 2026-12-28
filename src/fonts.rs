//! Bundled DM Sans font files (SIL Open Font License, see
//! `assets/fonts/DMSans-OFL.txt`).

use std::borrow::Cow;

use gpui::App;

pub const FAMILY: &str = "DM Sans";

const DM_SANS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/DMSans-Regular.ttf"),
    include_bytes!("../assets/fonts/DMSans-Medium.ttf"),
    include_bytes!("../assets/fonts/DMSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/DMSans-Bold.ttf"),
];

/// Registers the bundled fonts with GPUI's text system. Returns whether they
/// were accepted; the app falls back to the system font when they are not.
pub fn load(cx: &App) -> bool {
    cx.text_system()
        .add_fonts(DM_SANS.iter().map(|font| Cow::Borrowed(*font)).collect())
        .is_ok()
}
