//! Embeds every SVG in `assets/icons` into the binary so `assets::Assets`
//! can serve them by path, without a hand-maintained icon list. On Windows
//! MSVC targets, also rasterizes Siphon's brand icon into a multi-size Win32
//! `.res` file so the native titlebar, taskbar, Alt+Tab, and Explorer show
//! the app icon without extra crates or external resource compilers.

use std::{env, fs, path::Path};

#[path = "src/brand.rs"]
mod brand;

fn main() {
    println!("cargo:rerun-if-changed=src/brand.rs");
    println!("cargo:rerun-if-changed=assets/icons");
    let icons_dir = Path::new("assets/icons");
    let mut entries: Vec<_> = fs::read_dir(icons_dir)
        .expect("assets/icons is missing")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("svg"))
        .collect();
    entries.sort();

    let mut arms = String::new();
    for path in entries {
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy())
            .unwrap_or_default();
        arms.push_str(&format!(
            "        concat!(\"icons/\", \"{stem}\", \".svg\") => Some(include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/assets/icons/{stem}.svg\"))),\n"
        ));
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
    const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];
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

    let res_path = out_dir.join("siphon_icon.res");
    fs::write(&res_path, res).expect("could not write Windows icon resource");
    println!(
        "cargo:rustc-link-arg-bin=siphon-desktop={}",
        res_path.display()
    );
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
    let scale = 512.0 / size as f64;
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
                let py = (row as f64 + (sy as f64 + 0.5) * inv_sub) * scale;
                for sx in 0..sub {
                    let px = (col as f64 + (sx as f64 + 0.5) * inv_sub) * scale;
                    if in_rounded_rect(px, py) {
                        sum_a += 1.0;
                        let gx = (px - 52.0) / 17.0;
                        let gy = (py - 52.0) / 17.0;
                        let color = if in_brand_glyph(gx, gy) { fg } else { bg };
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

/// Rounded square matching `<rect x="24" y="24" width="464" height="464" rx="112"/>`.
fn in_rounded_rect(x: f64, y: f64) -> bool {
    let qx = (x - 256.0).abs() - (232.0 - 112.0);
    let qy = (y - 256.0).abs() - (232.0 - 112.0);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) <= 112.0
}

/// Exact Siphon brand glyph in its 24×24 coordinate space (Minkowski offset r=0.75).
fn in_brand_glyph(x: f64, y: f64) -> bool {
    in_upper_arrow(x, y) || in_upper_arrow(24.0 - x, 24.0 - y)
}

fn in_upper_arrow(x: f64, y: f64) -> bool {
    let seg_dist = dist_to_segment(x, y, 4.0, 10.0, 20.0, 10.0);
    if seg_dist <= 0.75 {
        return true;
    }
    let a = (9.5, 4.0);
    let b = (4.0, 10.0);
    let c = (9.5, 10.0);
    if point_in_triangle(x, y, a, b, c) {
        return true;
    }
    dist_to_segment(x, y, a.0, a.1, b.0, b.1) <= 0.75
        || dist_to_segment(x, y, b.0, b.1, c.0, c.1) <= 0.75
        || dist_to_segment(x, y, c.0, c.1, a.0, a.1) <= 0.75
}

fn point_in_triangle(px: f64, py: f64, a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> bool {
    let s1 = (px - b.0) * (a.1 - b.1) - (a.0 - b.0) * (py - b.1);
    let s2 = (px - c.0) * (b.1 - c.1) - (b.0 - c.0) * (py - c.1);
    let s3 = (px - a.0) * (c.1 - a.1) - (c.0 - a.0) * (py - a.1);
    let has_neg = s1 < 0.0 || s2 < 0.0 || s3 < 0.0;
    let has_pos = s1 > 0.0 || s2 > 0.0 || s3 > 0.0;
    !(has_neg && has_pos)
}

fn dist_to_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq > 0.0 {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (ax + t * vx);
    let dy = py - (ay + t * vy);
    (dx * dx + dy * dy).sqrt()
}
