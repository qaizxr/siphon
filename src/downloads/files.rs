use crate::prefs;
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};
fn split_header_params(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(value[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(value[start..].trim());
    parts
}

pub(super) fn filename_from_headers(headers: &reqwest::header::HeaderMap, url: &str) -> String {
    if let Some(value) = headers
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
    {
        let mut fallback = None;
        for part in split_header_params(value) {
            let Some((key, raw_val)) = part.split_once('=') else {
                continue;
            };
            let key = key.trim();
            if key.eq_ignore_ascii_case("filename*") {
                let rest = raw_val.trim().trim_matches('"');
                if let Some((_, after_charset)) = rest.split_once('\'')
                    && let Some((_, encoded)) = after_charset.split_once('\'')
                {
                    let decoded = percent_decode(encoded);
                    if !decoded.is_empty() {
                        return decoded;
                    }
                }
            } else if key.eq_ignore_ascii_case("filename") && fallback.is_none() {
                let name = raw_val.trim().trim_matches('"').trim();
                if !name.is_empty() {
                    fallback = Some(name.to_string());
                }
            }
        }
        if let Some(name) = fallback {
            return name;
        }
    }
    let path_str = reqwest::Url::parse(url)
        .ok()
        .map(|parsed| parsed.path().to_string());
    let last = match path_str.as_deref() {
        Some(path) => path.trim_end_matches('/').rsplit('/').next().unwrap_or(""),
        None => {
            let without_query = url.split(['?', '#']).next().unwrap_or(url);
            without_query
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("")
        }
    };
    let decoded = percent_decode(last);
    if decoded.is_empty() {
        "download".to_string()
    } else {
        decoded
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(crate) fn escape_windows_reserved(name: String) -> String {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(&name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved { format!("_{name}") } else { name }
}

/// One path component, safe to store on Windows: illegal characters become
/// `_`, trailing spaces/dots are trimmed, and reserved device names escaped.
pub(crate) fn clean_component(part: &str) -> String {
    let cleaned: String = part
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    escape_windows_reserved(cleaned.trim().trim_end_matches([' ', '.']).to_string())
}

pub(super) fn sanitize_filename(name: &str) -> String {
    let mut cleaned = clean_component(name);
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        cleaned = "download".to_string();
    }
    if cleaned.len() > 180 {
        let extension = Path::new(&cleaned)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() < 179)
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let end = cleaned.floor_char_boundary(180 - extension.len());
        cleaned.truncate(end);
        cleaned = format!("{}{}", cleaned.trim_end_matches([' ', '.']), extension);
    }
    cleaned
}

pub(super) fn normalize_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a URL to download".to_string());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = reqwest::Url::parse(&candidate).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only http and https URLs can be downloaded".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("URL is missing a host".to_string());
    }
    Ok(candidate)
}

pub(crate) fn publish_file(
    mut partial: tempfile::TempPath,
    target: &Path,
    policy: prefs::ConflictPolicy,
) -> std::io::Result<(PathBuf, bool)> {
    use prefs::ConflictPolicy;
    if policy == ConflictPolicy::Replace {
        partial.persist(target).map_err(|e| e.error)?;
        return Ok((target.to_owned(), false));
    }
    let mut candidate = target.to_owned();
    for index in 1..=10_000 {
        match partial.persist_noclobber(&candidate) {
            Ok(()) => return Ok((candidate, false)),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                partial = e.path;
                if policy == ConflictPolicy::Skip {
                    partial.close()?;
                    return Ok((candidate, true));
                }
                let stem = target.file_stem().unwrap_or_default().to_string_lossy();
                let ext = target
                    .extension()
                    .map(|s| format!(".{}", s.to_string_lossy()))
                    .unwrap_or_default();
                candidate = target.with_file_name(format!("{stem} ({index}){ext}"));
            }
            Err(e) => return Err(e.error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "No available filename",
    ))
}

const MAX_USER_ZIP_ENTRIES: usize = 100_000;
const MAX_USER_ZIP_BYTES: u64 = 20 * 1024 * 1024 * 1024;

pub(super) fn extract_zip_archive(archive: &Path) -> Result<PathBuf, String> {
    use std::io::Read;

    let file = File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    if zip.len() > MAX_USER_ZIP_ENTRIES {
        return Err(format!(
            "ZIP archive contains too many entries ({} > {MAX_USER_ZIP_ENTRIES})",
            zip.len()
        ));
    }
    let parent = archive.parent().unwrap_or_else(|| Path::new("."));
    let stem = archive
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".to_string());
    let staging = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let mut total_extracted: u64 = 0;
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|e| e.to_string())?;
        let enclosed = entry.enclosed_name().ok_or("Invalid path in ZIP archive")?;
        if entry.is_symlink()
            || enclosed
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(format!("Unsupported ZIP entry: {}", enclosed.display()));
        }
        let mut sanitized = PathBuf::new();
        for component in enclosed.components() {
            match component {
                std::path::Component::Normal(os_part) => {
                    let raw = os_part.to_string_lossy();
                    let cleaned = clean_component(&raw);
                    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
                        return Err(format!("Unsupported ZIP entry: {}", enclosed.display()));
                    }
                    sanitized.push(cleaned);
                }
                std::path::Component::CurDir => {}
                _ => return Err(format!("Unsupported ZIP entry: {}", enclosed.display())),
            }
        }
        if sanitized.as_os_str().is_empty() {
            continue;
        }
        let out_path = staging.path().join(sanitized);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let remaining = MAX_USER_ZIP_BYTES.saturating_sub(total_extracted);
        let mut out = File::create_new(&out_path).map_err(|e| e.to_string())?;
        let copied = std::io::copy(&mut entry.take(remaining.saturating_add(1)), &mut out)
            .map_err(|e| e.to_string())?;
        if copied > remaining {
            return Err("ZIP archive exceeds maximum allowed extracted size".to_string());
        }
        total_extracted += copied;
        out.flush().map_err(|e| e.to_string())?;
    }
    for index in 0..10_000 {
        let name = if index == 0 {
            stem.clone()
        } else {
            format!("{stem} ({index})")
        };
        let candidate = parent.join(name);
        if candidate.symlink_metadata().is_ok() {
            continue;
        }
        match fs::rename(staging.path(), &candidate) {
            Ok(()) => {
                let _ = staging.keep();
                return Ok(candidate);
            }
            Err(_) if candidate.symlink_metadata().is_ok() => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("No available extraction folder".into())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::Write;
    pub(crate) fn write_test_zip(path: &Path, entries: &[&str]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for name in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(b"data").unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn extraction_preserves_existing_folders_and_cleans_up_on_error() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("release.v1.zip");
        write_test_zip(&archive, &["folder/file"]);
        let first = extract_zip_archive(&archive).unwrap();
        assert_eq!(first, root.path().join("release.v1"));
        fs::write(first.join("folder/file"), b"original").unwrap();
        let next = extract_zip_archive(&archive).unwrap();
        assert_eq!(next, root.path().join("release.v1 (1)"));
        assert_eq!(fs::read(first.join("folder/file")).unwrap(), b"original");
        assert_eq!(fs::read(next.join("folder/file")).unwrap(), b"data");
        write_test_zip(&archive, &["file", "file/child"]);
        assert!(extract_zip_archive(&archive).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 3);
    }

    #[test]
    fn extraction_rejects_or_sanitizes_ads_and_windows_reserved_components() {
        let root = tempfile::tempdir().unwrap();
        // zip 9.10's enclosed_name() rejects Windows reserved device names and
        // NTFS alternate data streams outright on Windows; clean_component
        // provides defense-in-depth if any reserved/colon name slips through.
        let reserved = root.path().join("reserved.zip");
        write_test_zip(&reserved, &["CON/NUL.txt"]);
        match extract_zip_archive(&reserved) {
            Ok(out) => assert!(out.join("_CON/_NUL.txt").is_file()),
            Err(err) => assert!(err.contains("Invalid path") || err.contains("Unsupported")),
        }

        let ads = root.path().join("ads.zip");
        write_test_zip(&ads, &["normal:stream.txt"]);
        match extract_zip_archive(&ads) {
            Ok(out) => assert!(out.join("normal_stream.txt").is_file()),
            Err(err) => assert!(err.contains("Invalid path") || err.contains("Unsupported")),
        }

        assert_eq!(clean_component("CON"), "_CON");
        assert_eq!(clean_component("NUL.txt"), "_NUL.txt");
        assert_eq!(clean_component("normal:stream.txt"), "normal_stream.txt");
    }
}
