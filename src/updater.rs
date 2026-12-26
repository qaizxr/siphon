//! Siphon release discovery. The browser handles downloads after a user action.

use crate::{dependencies, prefs};
use semver::Version;
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

const RELEASE_API: &str = "https://api.github.com/repos/qaizxr/siphon/releases/latest";
const RELEASES: &str = "https://github.com/qaizxr/siphon/releases";
const MAX_RELEASE_BYTES: usize = 4 * 1024 * 1024;
const DISMISSED: &str = "dismissed-update";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Clone, Debug)]
pub struct Update {
    version: Version,
    url: String,
    installer: bool,
}

impl Update {
    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn has_installer(&self) -> bool {
        self.installer
    }

    /// Remember an explicit dismissal across launches, including opening the link.
    pub fn dismiss(&self) -> Result<(), String> {
        self.dismiss_to(&dismissed_path())
    }

    fn dismiss_to(&self, path: &Path) -> Result<(), String> {
        prefs::atomic_write_bytes(path, self.version.to_string().as_bytes())
    }

    /// Parse a GitHub release without trusting links from the response.
    pub fn from_metadata(body: &[u8]) -> Result<Option<Self>, String> {
        parse_release(body, env!("CARGO_PKG_VERSION"))
    }
}

fn parse_release(body: &[u8], installed: &str) -> Result<Option<Update>, String> {
    let release: Release = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let tag = &release.tag_name;
    let version =
        Version::parse(tag.strip_prefix('v').unwrap_or(tag)).map_err(|e| e.to_string())?;
    if release.draft || release.prerelease || !version.pre.is_empty() {
        return Err("Expected a stable Siphon release.".into());
    }
    let installed = Version::parse(installed).map_err(|e| e.to_string())?;
    if !version.cmp_precedence(&installed).is_gt() {
        return Ok(None);
    }

    // SemVer restricts the tag to a single safe path segment. Construct both
    // destinations locally and require an exact match for the installer.
    let name = format!("Siphon-{version}-Setup-x64.exe");
    let download = format!("{RELEASES}/download/{tag}/{name}");
    let installer = release
        .assets
        .iter()
        .any(|asset| asset.name == name && asset.browser_download_url == download);
    let url = if installer {
        download
    } else {
        format!("{RELEASES}/tag/{tag}")
    };
    Ok(Some(Update {
        version,
        url,
        installer,
    }))
}

fn dismissed_path() -> std::path::PathBuf {
    prefs::storage_dir().join(DISMISSED)
}

fn is_dismissed(path: &Path, version: &Version) -> bool {
    std::fs::read_to_string(path).is_ok_and(|saved| saved.trim() == version.to_string())
}

/// Returns a newer release and whether the user has already dismissed it.
pub async fn check_update() -> Result<Option<(Update, bool)>, String> {
    let response = reqwest::Client::builder()
        .user_agent(concat!("Siphon/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?
        .get(RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("GitHub returned {}", response.status()));
    }
    let body =
        dependencies::read_response_capped(response, MAX_RELEASE_BYTES, "Siphon release metadata")
            .await?;
    Ok(Update::from_metadata(&body)?.map(|update| {
        let dismissed = is_dismissed(&dismissed_path(), update.version());
        (update, dismissed)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const FILE: &str = "Siphon-2.10.0-Setup-x64.exe";
    const URL: &str =
        "https://github.com/qaizxr/siphon/releases/download/v2.10.0/Siphon-2.10.0-Setup-x64.exe";

    fn metadata(tag: &str) -> Value {
        json!({
            "tag_name": tag, "draft": false, "prerelease": false,
            "html_url": "https://example.com/ignored",
            "assets": [{"name": FILE, "browser_download_url": URL}]
        })
    }

    fn parse(data: &Value, installed: &str) -> Result<Option<Update>, String> {
        parse_release(&serde_json::to_vec(data).unwrap(), installed)
    }

    #[test]
    fn compares_semver_precedence_and_matches_only_the_exact_installer() {
        let update = parse(&metadata("v2.10.0"), "2.9.9").unwrap().unwrap();
        assert!(update.has_installer());
        assert_eq!(update.url(), URL);
        assert!(parse(&metadata("2.10.0"), "2.10.0-rc.1").unwrap().is_some());
        for tag in ["v2.9.99", "2.10.0", "v2.10.0+build.7"] {
            assert!(parse(&metadata(tag), "2.10.0").unwrap().is_none());
        }
    }

    #[test]
    fn rejects_drafts_prereleases_and_invalid_metadata() {
        for field in ["draft", "prerelease"] {
            let mut release = metadata("v2.10.0");
            release[field] = json!(true);
            assert!(parse(&release, "2.0.0").is_err());
        }
        for tag in [
            "",
            "vv2.1.0",
            "2.1",
            "2.10.0-beta",
            "v2.10.0/../../other",
            "v2.10.0?x",
        ] {
            assert!(parse(&metadata(tag), "2.0.0").is_err(), "{tag}");
        }
        assert!(parse_release(b"not JSON", "2.0.0").is_err());
        assert!(parse(&json!({"tag_name": "3.0.0"}), "2.0.0").is_err());
    }

    #[test]
    fn missing_or_untrusted_assets_use_the_official_tag_page() {
        let mut release = metadata("v2.10.0");
        for assets in [
            json!([]),
            json!([{"name":"Siphon-2.9.0-Setup-x64.exe", "browser_download_url": URL}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("github.com", "github.com.example.org")}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("qaizxr", "other")}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("v2.10.0", "v2.9.0")}]),
            json!([{"name":FILE, "browser_download_url": format!("{URL}?redirect=bad")}]),
            json!([{"name":FILE, "browser_download_url": URL.replace("https:", "http:")}]),
        ] {
            release["assets"] = assets;
            let update = parse(&release, "2.0.0").unwrap().unwrap();
            assert!(!update.has_installer());
            assert_eq!(
                update.url(),
                "https://github.com/qaizxr/siphon/releases/tag/v2.10.0"
            );
        }
    }

    #[test]
    fn dismissal_round_trips_and_only_suppresses_the_saved_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DISMISSED);
        let update = parse(&metadata("v2.10.0"), "2.0.0").unwrap().unwrap();
        let newer = Version::parse("2.11.0").unwrap();

        assert!(!is_dismissed(&path, update.version()));
        update.dismiss_to(&path).unwrap();
        assert!(is_dismissed(&path, update.version()));
        assert!(!is_dismissed(&path, &newer));

        std::fs::write(&path, "not a version\n").unwrap();
        assert!(!is_dismissed(&path, update.version()));
        assert!(!is_dismissed(&path, &newer));
    }
}
