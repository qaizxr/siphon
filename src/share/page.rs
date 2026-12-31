use super::*;
use crate::format::format_bytes;

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn file_badge(name: &str) -> (&'static str, &'static str) {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "heic" => (
            "badge-image",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="m21 15-4.5-4.5L7 20"/></svg>"#,
        ),
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" => (
            "badge-video",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2" y="4" width="20" height="16" rx="2"/><polygon points="10 9 15 12 10 15 10 9" fill="currentColor" stroke="none"/></svg>"#,
        ),
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" => (
            "badge-audio",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>"#,
        ),
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "zst" => (
            "badge-archive",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="5" rx="1"/><path d="M5 9v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V9"/><line x1="10" y1="13" x2="14" y2="13"/></svg>"#,
        ),
        "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "ppt" | "pptx" | "xls" | "xlsx" => (
            "badge-doc",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="8" y1="13" x2="16" y2="13"/><line x1="8" y1="17" x2="13" y2="17"/></svg>"#,
        ),
        "iso" | "img" | "dmg" | "exe" | "msi" => (
            "badge-disk",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5"/></svg>"#,
        ),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "json" | "toml" | "yaml" | "yml" | "html"
        | "css" => (
            "badge-code",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/></svg>"#,
        ),
        _ => (
            "badge-file",
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>"#,
        ),
    }
}

fn file_detail(name: &str, size: u64) -> String {
    let formatted_size = format_bytes(size);
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.trim())
        .filter(|ext| !ext.is_empty() && ext.len() <= 8 && ext.is_ascii())
    {
        Some(ext) => format!("{} · {}", ext.to_ascii_uppercase(), formatted_size),
        None => formatted_size,
    }
}

pub(super) fn render_page(token: &str, files: &[ShareFile]) -> String {
    let device = escape_html(&prefs::snapshot().device_name);
    let file_count = files.len();
    let total_size: u64 = files.iter().map(|f| f.size).sum();
    let files_summary = if file_count == 0 {
        "0 files".to_string()
    } else {
        format!(
            "{file_count} {} · {}",
            if file_count == 1 { "file" } else { "files" },
            format_bytes(total_size)
        )
    };
    let mut rows = String::new();
    if files.is_empty() {
        rows.push_str(&format!(
            r#"<div class="empty">
  <div class="empty-icon" aria-hidden="true"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg></div>
  <div class="empty-title">No files shared yet</div>
  <div class="empty-sub">Files shared from {device} will appear here.</div>
</div>"#
        ));
    } else {
        for file in files {
            let (badge_class, badge_svg) = file_badge(&file.name);
            rows.push_str(&format!(
                r#"<div class="row">
  <div class="file-badge {badge_class}">{badge_svg}</div>
  <div class="meta">
    <div class="name">{name}</div>
    <div class="size">{detail}</div>
  </div>
  <a class="btn" href="/s/{token}/download/{id}" download aria-label="Download {name}">
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>
    <span>Download</span>
  </a>
</div>"#,
                badge_class = badge_class,
                badge_svg = badge_svg,
                name = escape_html(&file.name),
                detail = escape_html(&file_detail(&file.name, file.size)),
                token = token,
                id = escape_html(&file.id),
            ));
        }
    }

    let upload_section = format!(
        include_str!("../../assets/share/upload.html"),
        device = device,
        token = token
    );

    format!(
        include_str!("../../assets/share/index.html"),
        style = include_str!("../../assets/share/style.css"),
        device = device,
        rows = rows,
        files_summary = files_summary,
        upload_section = upload_section
    )
}

#[test]
fn upload_approval_form_is_always_offered() {
    let html = render_page("sample", &[]);
    assert!(html.contains("/s/sample/request-upload"));
    assert!(html.contains("No files shared yet"));
    assert!(html.contains("0 files"));
}

#[test]
fn shared_file_links_identify_the_file() {
    let file = ShareFile {
        id: "123".into(),
        name: "notes & drafts.txt".into(),
        path: "notes & drafts.txt".into(),
        size: 128,
    };
    let html = render_page("sample", &[file]);
    assert!(html.contains(r#"href="/s/sample/download/123""#));
    assert!(html.contains(r#"aria-label="Download notes &amp; drafts.txt""#));
    assert!(html.contains("1 file · 128 B"));
    assert!(html.contains("TXT · 128 B"));
    assert!(html.contains("badge-doc"));
    assert!(!html.contains("No files shared yet"));
}
