//! Embeds the SVG icons and illustrations into the binary so `assets::Assets`
//! can serve them by path, without a hand-maintained icon list. On Windows
//! MSVC targets, also rasterizes Siphon's brand icon into a multi-size Win32
//! `.res` file so the native titlebar, taskbar, Alt+Tab, and Explorer show
//! the app icon without extra crates or external resource compilers.

use std::{env, fs, path::Path};

#[path = "src/brand.rs"]
mod brand;

fn main() {
    println!("cargo:rerun-if-changed=src/brand.rs");
    println!("cargo:rerun-if-env-changed=SIPHON_UPDATE_PUBLIC_KEY");
    let mut arms = String::new();
    for group in ["icons", "visuals"] {
        let dir = Path::new("assets").join(group);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut entries: Vec<_> = fs::read_dir(&dir)
            .expect("missing asset directory")
            .map(|entry| entry.expect("could not read asset").path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("svg"))
            .collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap().to_string_lossy();
            arms.push_str(&format!(
                "        \"{group}/{name}\" => Some(include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/assets/{group}/{name}\"))),\n"
            ));
        }
    }
    let generated = format!(
        "fn icon(path: &str) -> Option<&'static [u8]> {{\n    match path {{\n{arms}        _ => None,\n    }}\n}}\n"
    );
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR is set by Cargo");
    fs::write(Path::new(&out_dir).join("icons.rs"), generated)
        .expect("could not write the icon table");

    if env::var("CARGO_CFG_WINDOWS").is_ok()
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        embed_windows_icon(Path::new(&out_dir));
    }
}

fn embed_windows_icon(out_dir: &Path) {
    // Native 16px caption, 24px taskbar and 32px large icons at common Windows
    // scale factors, including 20/30/40 at 125% and 28/42/56 at 175%, plus
    // 18px for shell layouts that request it.
    const SIZES: &[u32] = &[
        16, 18, 20, 24, 28, 30, 32, 36, 40, 42, 48, 56, 60, 64, 72, 80, 96, 128, 256,
    ];
    let mut res = Vec::new();
    // Standard 32-byte empty header required at the start of every 32-bit .res file.
    for word in [0u32, 32, 0x0000_FFFF, 0x0000_FFFF, 0, 0, 0, 0] {
        res.extend_from_slice(&word.to_le_bytes());
    }

    let mut group = Vec::with_capacity(6 + SIZES.len() * 14);
    group.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    group.extend_from_slice(&1u16.to_le_bytes()); // idType (1 = icon)
    group.extend_from_slice(&(SIZES.len() as u16).to_le_bytes()); // idCount

    // Inno Setup needs an ICO file. Its directory uses offsets instead of resource IDs.
    let mut ico = group.clone();
    let mut images = Vec::new();
    let directory_len = 6 + SIZES.len() * 16;

    for (idx, &size) in SIZES.iter().enumerate() {
        let id = (idx + 1) as u16;
        let dib = render_icon_dib(size);
        write_res_entry(&mut res, 3, id, &dib); // RT_ICON = 3

        let dim = if size >= 256 { 0u8 } else { size as u8 };
        group.push(dim); // bWidth
        group.push(dim); // bHeight
        group.push(0); // bColorCount
        group.push(0); // bReserved
        group.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        group.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        group.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        ico.extend_from_slice(&group[group.len() - 12..]);
        ico.extend_from_slice(&((directory_len + images.len()) as u32).to_le_bytes());
        images.extend_from_slice(&dib);
        group.extend_from_slice(&id.to_le_bytes()); // nID
    }
    ico.extend_from_slice(&images);
    fs::write(out_dir.join("siphon.ico"), ico).expect("could not write installer icon");

    // Resource ID 1 matches gpui_platform_windows::load_icon() and Explorer's default icon.
    write_res_entry(&mut res, 14, 1, &group); // RT_GROUP_ICON = 14
    write_res_entry(&mut res, 16, 1, &version_info()); // RT_VERSION = 16

    let res_path = out_dir.join("siphon_icon.res");
    fs::write(&res_path, res).expect("could not write Windows icon resource");
    println!(
        "cargo:rustc-link-arg-bin=siphon-desktop={}",
        res_path.display()
    );
}

/// Win32 version resource used by Explorer, Task Manager and file properties.
/// Without it Windows presents the binary as `siphon-desktop` with no publisher
/// or product name.
fn version_info() -> Vec<u8> {
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version
        .split('.')
        .map(|part| part.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let build = parts.next().unwrap_or(0);

    let fixed = version_fixed_info(major, minor, patch, build);
    let display_version = format!("{major}.{minor}.{patch}.{build}");
    let strings = [
        ("CompanyName", "Hammerscale"),
        ("FileDescription", "Siphon"),
        ("FileVersion", display_version.as_str()),
        ("InternalName", "Siphon"),
        ("LegalCopyright", "Copyright © 2026 Hammerscale"),
        ("OriginalFilename", "siphon-desktop.exe"),
        ("ProductName", "Siphon"),
        ("ProductVersion", display_version.as_str()),
    ];
    let mut table = Vec::new();
    for (key, value) in strings {
        let mut value_utf16: Vec<u16> = value.encode_utf16().collect();
        value_utf16.push(0);
        let value_bytes: Vec<u8> = value_utf16
            .iter()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        table.extend(version_block(
            key,
            &value_bytes,
            value_utf16.len() as u16,
            1,
            &[],
        ));
    }
    let table = version_block("040904B0", &[], 0, 1, &table);
    let string_info = version_block("StringFileInfo", &[], 0, 1, &table);

    // LangID 0x0409 (en-US), code page 0x04B0 (Unicode) as two little-endian WORDs.
    let translation = version_block("Translation", &[0x09, 0x04, 0xb0, 0x04], 4, 0, &[]);
    let var_info = version_block("VarFileInfo", &[], 0, 1, &translation);

    let mut children = string_info;
    children.extend(var_info);
    version_block("VS_VERSION_INFO", &fixed, 52, 0, &children)
}

fn version_fixed_info(major: u16, minor: u16, patch: u16, build: u16) -> [u8; 52] {
    let version_ms = (u32::from(major) << 16) | u32::from(minor);
    let version_ls = (u32::from(patch) << 16) | u32::from(build);
    let words: [u32; 13] = [
        0xFEEF_04BD, // dwSignature
        0x0001_0000, // dwStrucVersion
        version_ms,  // dwFileVersionMS
        version_ls,  // dwFileVersionLS
        version_ms,  // dwProductVersionMS
        version_ls,  // dwProductVersionLS
        0x0000_003F, // dwFileFlagsMask
        0,           // dwFileFlags
        0x0004_0004, // dwFileOS (VOS_NT_WINDOWS32)
        1,           // dwFileType (VFT_APP)
        0,           // dwFileSubtype
        0,           // dwFileDateMS
        0,           // dwFileDateLS
    ];
    let mut bytes = [0u8; 52];
    for (chunk, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

/// One DWORD-aligned VS_VERSIONINFO block. `value_len` is in WCHARs for string
/// values and in bytes for binary values, matching Windows' version structure.
fn version_block(
    key: &str,
    value: &[u8],
    value_len: u16,
    value_type: u16,
    children: &[u8],
) -> Vec<u8> {
    let mut block = Vec::new();
    block.extend_from_slice(&0u16.to_le_bytes()); // wLength, filled below
    block.extend_from_slice(&value_len.to_le_bytes());
    block.extend_from_slice(&value_type.to_le_bytes());
    for unit in key.encode_utf16() {
        block.extend_from_slice(&unit.to_le_bytes());
    }
    block.extend_from_slice(&0u16.to_le_bytes());
    while !block.len().is_multiple_of(4) {
        block.push(0);
    }
    block.extend_from_slice(value);
    while !block.len().is_multiple_of(4) {
        block.push(0);
    }
    block.extend_from_slice(children);
    while !block.len().is_multiple_of(4) {
        block.push(0);
    }
    let len = block.len() as u16;
    block[..2].copy_from_slice(&len.to_le_bytes());
    block
}

fn write_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Type ordinal marker
    out.extend_from_slice(&res_type.to_le_bytes()); // Type ID
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // Name ordinal marker
    out.extend_from_slice(&res_id.to_le_bytes()); // Name ID
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags (MOVEABLE|PURE|DISCARDABLE)
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId (en-US)
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn render_icon_dib(size: u32) -> Vec<u8> {
    let pixel_bytes = (size as usize) * (size as usize) * 4;
    let mask_stride = size.div_ceil(32) as usize * 4;
    let mask_bytes = mask_stride * (size as usize);
    let mut dib = Vec::with_capacity(40 + pixel_bytes + mask_bytes);

    // BITMAPINFOHEADER (40 bytes); biHeight is doubled for XOR + AND masks.
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let mut mask = vec![0u8; mask_bytes];
    let icon = BrandIcon::new(size);
    let sub: u32 = if size <= 64 { 8 } else { 4 };
    let inv_sub = 1.0 / sub as f64;
    let samples = (sub * sub) as f64;

    let bg = brand::PRIMARY.map(f64::from);
    let fg = brand::PRIMARY_FOREGROUND.map(f64::from);

    // DIB pixel rows are stored bottom-up.
    for row in (0..size).rev() {
        let mask_row_offset = (size - 1 - row) as usize * mask_stride;
        for col in 0..size {
            let mut sum_a = 0.0;
            let mut sum_r = 0.0;
            let mut sum_g = 0.0;
            let mut sum_b = 0.0;

            for sy in 0..sub {
                let py = row as f64 + (sy as f64 + 0.5) * inv_sub;
                for sx in 0..sub {
                    let px = col as f64 + (sx as f64 + 0.5) * inv_sub;
                    if icon.tile(px, py) {
                        sum_a += 1.0;
                        let color = if icon.mark(px, py) { fg } else { bg };
                        sum_r += color[0];
                        sum_g += color[1];
                        sum_b += color[2];
                    }
                }
            }

            let alpha_f = sum_a / samples;
            let (r, g, b, a) = if sum_a > 0.0 {
                (
                    (sum_r / sum_a).round().clamp(0.0, 255.0) as u8,
                    (sum_g / sum_a).round().clamp(0.0, 255.0) as u8,
                    (sum_b / sum_a).round().clamp(0.0, 255.0) as u8,
                    (alpha_f * 255.0).round().clamp(0.0, 255.0) as u8,
                )
            } else {
                (0, 0, 0, 0)
            };
            dib.extend_from_slice(&[b, g, r, a]);

            if a < 128 {
                let byte_idx = mask_row_offset + (col / 8) as usize;
                mask[byte_idx] |= 1u8 << (7 - (col % 8));
            }
        }
    }

    dib.extend_from_slice(&mask);
    dib
}

/// Pixel-hinted version of assets/icons/brand.svg. Snap the straight edges
/// before sampling so only the corners and diagonals need antialiasing.
struct BrandIcon {
    center: f64,
    margin: f64,
    inset: f64,
    half_gap: f64,
    shaft: f64,
}

impl BrandIcon {
    fn new(size: u32) -> Self {
        let unit = size as f64 / 24.0;
        Self {
            center: size as f64 / 2.0,
            margin: unit.round(),
            inset: (3.5 * unit).round(),
            half_gap: (1.25 * unit).round().max(1.0),
            shaft: (1.85 * unit).round().max(1.0),
        }
    }

    fn tile(&self, x: f64, y: f64) -> bool {
        let radius = (self.center - self.margin) / 2.0;
        let dx = ((x - self.center).abs() - radius).max(0.0);
        let dy = ((y - self.center).abs() - radius).max(0.0);
        dx * dx + dy * dy <= radius * radius
    }

    fn mark(&self, x: f64, y: f64) -> bool {
        // Rotate the lower arrow onto the upper one. Measure from the
        // bottom-left of the arrowhead, with positive y pointing up.
        let x = if y < self.center {
            x
        } else {
            2.0 * self.center - x
        };
        let x = x - self.inset;
        let y = (y - self.center).abs() - self.half_gap;
        let head = self.center - self.half_gap - self.inset;
        if x < 0.0 || y < 0.0 || y > head {
            return false;
        }

        if x >= head {
            // Horizontal shaft with a semicircular end.
            let r = self.shaft / 2.0;
            let dx = (x - (2.0 * (self.center - self.inset) - r)).max(0.0);
            return dx * dx + (y - r).powi(2) <= r * r;
        }

        // Round both ends of the 45-degree leading edge by measuring
        // distance to the inset diagonal segment from (r,r) to (head-r,head-r).
        let r = self.shaft / 3.0;
        if x >= r && y <= head - r && y <= x {
            return true;
        }
        let nearest = ((x + y) / 2.0).clamp(r, head - r);
        (x - nearest).powi(2) + (y - nearest).powi(2) <= r * r
    }
}
