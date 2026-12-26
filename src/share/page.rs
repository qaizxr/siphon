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

pub(super) fn render_page(token: &str, files: &[ShareFile], allow_upload: bool) -> String {
    let device = escape_html(&prefs::snapshot().device_name);
    let file_count = files.len();
    let mut rows = String::new();
    if files.is_empty() {
        rows.push_str(r#"<div class="empty">No files shared yet</div>"#);
    } else {
        for file in files {
            rows.push_str(&format!(
                r#"<div class="row">
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>
  <div class="meta">
    <div class="name">{}</div>
    <div class="size">{}</div>
  </div>
  <a class="btn" href="/s/{}/download/{}" aria-label="Download {0}">Download</a>
</div>"#,
                escape_html(&file.name),
                format_bytes(file.size),
                token,
                escape_html(&file.id),
            ));
        }
    }

    let upload_section = if allow_upload {
        format!(
            include_str!("../../assets/share/upload.html"),
            device = device,
            token = token
        )
    } else {
        String::new()
    };

    format!(
        include_str!("../../assets/share/index.html"),
        style = include_str!("../../assets/share/style.css"),
        device = device,
        rows = rows,
        file_count = file_count,
        upload_section = upload_section
    )
}

#[test]
fn upload_form_is_optional() {
    let html = render_page("sample", &[], true);
    assert!(html.contains("/s/sample/request-upload"));
    assert!(!render_page("sample", &[], false).contains("/request-upload"));
}

#[test]
fn shared_file_links_identify_the_file() {
    let file = ShareFile {
        id: "123".into(),
        name: "notes & drafts.txt".into(),
        path: "notes & drafts.txt".into(),
        size: 128,
    };
    let html = render_page("sample", &[file], false);
    assert!(html.contains(r#"href="/s/sample/download/123""#));
    assert!(html.contains(r#"aria-label="Download notes &amp; drafts.txt""#));
    assert!(!html.contains("No files shared yet"));
}
