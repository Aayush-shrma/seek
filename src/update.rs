//! Updates from the project's GitHub Releases: the newest release's `Seek-setup.exe`, installed silently.
use serde::Serialize;

const RELEASES: &str = "https://github.com/Aayush-shrma/seek/releases";
const API: &str = "https://api.github.com/repos/Aayush-shrma/seek/releases";

/// Its private half is only on the owner's PC, so nobody who gets into GitHub can make an update Seek installs.
const KEY: &str = "RWTNiS9TncWaLVXu0ETYl8Hle7zZuLdgJJkZ4MipYxn/Zobhv/VjfhH6";

/// Is `setup` the installer the owner signed for `version`? sign-release.ps1 signs it under its versioned name, so an old
/// installer can't be passed off as a new one.
#[cfg(any(windows, test))]
fn signed(key: &str, setup: &[u8], sig: &str, version: &str) -> bool {
    let (Ok(key), Ok(sig)) = (minisign_verify::PublicKey::from_base64(key), minisign_verify::Signature::decode(sig)) else { return false };
    key.verify(setup, &sig, false).is_ok() && sig.trusted_comment().split('\t').any(|c| c == format!("file:Seek-setup-{version}.exe"))
}

#[derive(Serialize, Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes: String,
}

/// "v0.10.2" → (0, 10, 2); anything unparsable counts as 0.
fn ver(v: &str) -> (u64, u64, u64) {
    let mut n = v.trim_start_matches('v').split(['.', '-']).map(|p| p.parse().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0), n.next().unwrap_or(0))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    ver(latest) > ver(current)
}

/// ".../releases/tag/v0.3.2" → "0.3.2". None when there is no release (GitHub then redirects to the plain list).
fn version_in(location: &str) -> Option<&str> {
    location.rsplit_once("/releases/tag/v").map(|(_, v)| v).filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)))
}

/// The latest version, read from where the releases page redirects. The API allows only 60 requests an hour per IP
/// address, which people behind one VPN or office share, so checking there fails with a 403.
pub fn latest() -> Result<String, String> {
    let res = ureq::get(format!("{RELEASES}/latest")).config().max_redirects(0).max_redirects_will_error(false).build()
        .header("User-Agent", "seek-updater").call().map_err(|e| match e {
            ureq::Error::StatusCode(404) => "No public release found (is the GitHub repository public yet?)".to_string(),
            ureq::Error::StatusCode(403 | 429) => "GitHub is busy right now; try again later".to_string(),
            e => crate::lang::f("Couldn't reach GitHub: {0}", &[&e.to_string()]),
        })?;
    res.headers().get("location").and_then(|l| l.to_str().ok()).and_then(version_in).map(str::to_string).ok_or_else(|| "No release found on GitHub".to_string())
}

/// "What's new" for a version. Only the API has it, so it is empty when GitHub's rate limit is hit.
pub fn notes(version: &str) -> String {
    let get = || -> Option<String> {
        let mut res = ureq::get(format!("{API}/tags/v{version}")).header("User-Agent", "seek-updater").call().ok()?;
        let r: serde_json::Value = serde_json::from_str(&res.body_mut().read_to_string().ok()?).ok()?;
        Some(r["body"].as_str()?.to_string())
    };
    get().unwrap_or_default()
}

/// Download the installer and run it silently. The installer itself closes this Seek and, with `/R`, starts the new one,
/// so the caller must NOT exit: if the install fails, Seek keeps running instead of vanishing (the old PowerShell helper
/// could be killed along with Seek, leaving no Seek at all).
#[cfg(windows)]
pub fn install(r: &Release) -> Result<(), String> {
    // the tray, Settings and the hourly check can all ask for it, and they'd write the same file
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_one) = ONE.try_lock() else { return Err(crate::lang::t("The update is already being downloaded").into()) };
    use std::os::windows::process::CommandExt;
    let url = format!("{RELEASES}/download/v{}/Seek-setup.exe", r.version);
    let setup = std::env::temp_dir().join(format!("Seek-setup-{}.exe", r.version));
    // first, so an update that isn't signed (yet) isn't downloaded every hour
    let sig = ureq::get(format!("{url}.minisig")).header("User-Agent", "seek-updater").call().and_then(|mut r| r.body_mut().read_to_string());
    let sig = sig.map_err(|e| crate::lang::f("Couldn't get the update's signature: {0}", &[&e.to_string()]))?;
    let mut res = ureq::get(&url).header("User-Agent", "seek-updater").call().map_err(|e| crate::lang::f("Download failed: {0}", &[&e.to_string()]))?;
    let bytes = res.body_mut().with_config().limit(200 << 20).read_to_vec().map_err(|e| crate::lang::f("Download failed: {0}", &[&e.to_string()]))?;
    if !signed(KEY, &bytes, &sig, &r.version) {
        return Err(crate::lang::t("The update's signature is wrong, so it wasn't installed").into());
    }
    std::fs::write(&setup, bytes).map_err(|e| e.to_string())?;
    let run = |flags| std::process::Command::new(&setup).args(["/S", "/R", "/ARGS", "--hidden"]).creation_flags(flags).spawn();
    // DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB: outlive Seek even if it runs in a kill-on-close job; retry without breakaway where a job forbids it
    run(0x0000_0008 | 0x0100_0000).or_else(|_| run(0x0000_0008)).map(|_| ()).map_err(|e| e.to_string())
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

    #[test]
    fn version_from_redirect() {
        assert_eq!(super::version_in("https://github.com/Aayush-shrma/seek/releases/tag/v0.3.2"), Some("0.3.2"));
        assert_eq!(super::version_in("https://github.com/Aayush-shrma/seek/releases"), None);
        assert_eq!(super::version_in("https://github.com/x/releases/tag/v../../evil"), None);
    }

    #[test]
    fn only_signed_updates() {
        // made with a throwaway key
        let key = "RWQxYHMKS57PV6MvAFshi0kpbkIK//NNJvj80VnMlj34f5G0h1z1AZAI";
        let sig = "untrusted comment: signature from tauri secret key\nRUQxYHMKS57PV8t0vzGtOwAJYjYbAzEW/hgcisL7f4Jp1g4jnEQtFzkaVtTImvb/UReRbO4IkKVsdsC5XXt0xds8TNtyqx8JYw0=\ntrusted comment: timestamp:1798701010\tfile:Seek-setup-1.2.3.exe\nreSCIGBTzVEbNg7dBDWMJINBCWam08E23TPDL0fZDcRHBDpYiRpZ0Esa6WMy+b7XHh00Ko2k0fq/quXvFptIDg==\n";
        assert!(super::signed(key, b"fake installer", sig, "1.2.3"));
        assert!(!super::signed(key, b"fake installer", sig, "1.2.4"), "an old installer under a new version");
        assert!(!super::signed(key, b"Fake installer", sig, "1.2.3"), "changed");
        assert!(!super::signed(super::KEY, b"fake installer", sig, "1.2.3"), "someone else's key");
        assert!(!super::signed(key, b"fake installer", "Not Found", "1.2.3"));
        assert!(minisign_verify::PublicKey::from_base64(super::KEY).is_ok());
    }

    /// cargo test --release live_latest -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_latest() {
        println!("{:?}", super::latest().unwrap());
    }
}
