//! Updates from the project's GitHub Releases: the newest release's `Seek-setup.exe`, installed silently.
use serde::{Deserialize, Serialize};

const LATEST: &str = "https://api.github.com/repos/Aayush-shrma/seek/releases/latest";

#[derive(Serialize, Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub setup_url: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// "v0.10.2" → (0, 10, 2); anything unparsable counts as 0.
fn ver(v: &str) -> (u64, u64, u64) {
    let mut n = v.trim_start_matches('v').split(['.', '-']).map(|p| p.parse().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0), n.next().unwrap_or(0))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    ver(latest) > ver(current)
}

/// The latest release, whether or not it is newer than `current`.
pub fn latest() -> Result<Release, String> {
    let mut res = ureq::get(LATEST).header("User-Agent", "seek-updater").header("Accept", "application/vnd.github+json").call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => "No public release found (is the GitHub repository public yet?)".to_string(),
        e => format!("Couldn't reach GitHub: {e}"),
    })?;
    let r: GhRelease = serde_json::from_str(&res.body_mut().read_to_string().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(Release {
        version: r.tag_name.trim_start_matches('v').to_string(),
        notes: r.body,
        setup_url: r.assets.into_iter().find(|a| a.name.eq_ignore_ascii_case("Seek-setup.exe")).map(|a| a.browser_download_url),
    })
}

/// Download the installer, then hand over to a helper that waits for Seek to quit, installs silently and starts the new Seek.
/// The caller exits right after this returns Ok.
#[cfg(windows)]
pub fn install(r: &Release) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let url = r.setup_url.as_deref().ok_or("This release has no Seek-setup.exe")?;
    let setup = std::env::temp_dir().join(format!("Seek-setup-{}.exe", r.version));
    let mut res = ureq::get(url).header("User-Agent", "seek-updater").call().map_err(|e| format!("Download failed: {e}"))?;
    let bytes = res.body_mut().with_config().limit(200 << 20).read_to_vec().map_err(|e| format!("Download failed: {e}"))?;
    std::fs::write(&setup, bytes).map_err(|e| e.to_string())?;
    let exe = dirs::data_local_dir().ok_or("no LOCALAPPDATA")?.join("Seek").join("seek.exe");
    let q = |p: &std::path::Path| p.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Start-Sleep -Milliseconds 1500; Start-Process -Wait -FilePath '{}' -ArgumentList '/S'; Remove-Item '{}'; Start-Process -FilePath '{}' -ArgumentList '--hidden'",
        q(&setup),
        q(&setup),
        q(&exe)
    );
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(0x0800_0000 | 0x0000_0008) // CREATE_NO_WINDOW | DETACHED_PROCESS: outlives Seek
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
pub fn install(_: &Release) -> Result<(), String> {
    Err("Automatic install is Windows-only for now; get the new version from the Releases page.".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert!(super::is_newer("v0.10.0", "0.9.9"));
        assert!(super::is_newer("0.2.1", "0.2.0"));
        assert!(!super::is_newer("v0.2.0", "0.2.0"));
        assert!(!super::is_newer("garbage", "0.1.0"));
    }
}
