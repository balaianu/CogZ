//! Download and verification helpers for self-update: release
//! metadata fetch, asset selection, file download, and SHA256SUMS
//! parsing.

use std::path::Path;

use serde::Deserialize;

use super::UpdateError;
use crate::net::{api_agent, download_agent};

const GITHUB_API: &str = "https://api.github.com/repos/balaianu/CogZ/releases/latest";

/// GitHub release response (partial).
#[derive(Debug, Deserialize)]
pub(super) struct Release {
    pub(super) tag_name: String,
    pub(super) assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Asset {
    pub(super) name: String,
    pub(super) browser_download_url: String,
}

/// Fetch the latest release record once. The same JSON carries the
/// tag for the version check and the asset URLs for the download —
/// a second fetch could race a republished release.
pub(super) fn fetch_latest_release() -> Result<Release, UpdateError> {
    let resp = api_agent()
        .get(GITHUB_API)
        .header("User-Agent", "cogz-self-update")
        .call()
        .map_err(|e| UpdateError::Network(e.to_string()))?;

    resp.into_body()
        .read_json()
        .map_err(|e| UpdateError::Network(e.to_string()))
}

/// Detect the current platform's asset name.
/// Returns None for unsupported platforms — the caller should fail
/// with a clear error rather than downloading a wrong-arch binary.
pub(super) fn platform_asset_name() -> Option<&'static str> {
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    match (os, arch) {
        ("linux", "x86_64") => Some("cogz-x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("cogz-aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Some("cogz-aarch64-apple-darwin"),
        ("windows", "x86_64") => Some("cogz-x86_64-pc-windows-msvc.exe"),
        _ => None,
    }
}

/// Find the download URL for the current platform's binary.
pub(super) fn find_asset_url(release: &Release) -> Option<&str> {
    let target = platform_asset_name()?;
    release
        .assets
        .iter()
        .find(|a| a.name == target)
        .map(|a| a.browser_download_url.as_str())
}

/// Find the checksum URL.
pub(super) fn find_checksum_url(release: &Release) -> Option<&str> {
    release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS")
        .map(|a| a.browser_download_url.as_str())
}

/// Download a file to a temporary path.
pub(super) fn download_file(url: &str, dest: &Path) -> Result<(), UpdateError> {
    let resp = download_agent()
        .get(url)
        .header("User-Agent", "cogz-self-update")
        .call()
        .map_err(|e| UpdateError::Network(e.to_string()))?;

    let mut file = std::fs::File::create(dest)?;
    let mut reader = resp.into_body().into_reader();
    std::io::copy(&mut reader, &mut file)?;
    file.sync_all()?;
    Ok(())
}

/// Compute SHA-256 of a file.
pub(super) fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    use sha2::{Digest, Sha256};
    let data = std::fs::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&data);
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect())
}

/// Parse a SHA256SUMS file and find the checksum for the target asset.
pub(super) fn find_checksum(sums_content: &str, asset_name: &str) -> Option<String> {
    for line in sums_content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        // GNU/BSD sha256sum emits `hash  name`, but the Windows
        // Git-bash build marks binary mode with a `*` prefix:
        // `hash *name`. Both are the same entry.
        let name = parts.get(1).map(|n| n.strip_prefix('*').unwrap_or(n));
        if parts.len() == 2 && name == Some(asset_name) {
            return Some(parts[0].to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_checksum_matches_correct_asset() {
        let sums =
            "abc123  cogz-x86_64-unknown-linux-gnu\ndef456  cogz-aarch64-unknown-linux-gnu\n";
        assert_eq!(
            find_checksum(sums, "cogz-x86_64-unknown-linux-gnu"),
            Some("abc123".to_string())
        );
        assert_eq!(
            find_checksum(sums, "cogz-aarch64-unknown-linux-gnu"),
            Some("def456".to_string())
        );
    }

    #[test]
    fn find_checksum_returns_none_for_missing_asset() {
        let sums = "abc123  cogz-x86_64-unknown-linux-gnu\n";
        assert_eq!(find_checksum(sums, "cogz-windows-x86_64.exe"), None);
    }

    #[test]
    fn find_checksum_handles_empty_file() {
        assert_eq!(find_checksum("", "any-asset"), None);
    }

    #[test]
    fn find_checksum_handles_malformed_lines() {
        let sums = "not-a-valid-line\nabc123  cogz-x86_64-unknown-linux-gnu\n";
        assert_eq!(
            find_checksum(sums, "cogz-x86_64-unknown-linux-gnu"),
            Some("abc123".to_string())
        );
    }

    #[test]
    fn find_checksum_tolerates_windows_binary_mode_star() {
        // Real v0.6.13 SHA256SUMS: the Windows line carries the
        // binary-mode `*` prefix Git-bash sha256sum emits.
        let sums =
            "abc123  cogz-x86_64-unknown-linux-gnu\ndef456  *cogz-x86_64-pc-windows-msvc.exe\n";
        assert_eq!(
            find_checksum(sums, "cogz-x86_64-pc-windows-msvc.exe"),
            Some("def456".to_string())
        );
        // And the plain entry still matches exactly.
        assert_eq!(
            find_checksum(sums, "cogz-x86_64-unknown-linux-gnu"),
            Some("abc123".to_string())
        );
    }
}
