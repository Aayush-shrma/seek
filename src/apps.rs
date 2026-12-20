//! Installed applications: Start Menu shortcuts + Store apps on Windows, .desktop files on Linux.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct App {
    pub name: String,
    pub lname: String,
    /// .lnk / .desktop path, or `shell:AppsFolder\<AUMID>` for Store apps.
    pub target: String,
}

fn files_with_ext(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    jwalk::WalkDir::new(dir)
        .into_iter()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x))))
        .collect()
}

#[cfg(windows)]
pub fn load() -> Vec<App> {
    use std::os::windows::process::CommandExt;
    let mut apps: Vec<App> = vec![];
    let mut dirs = vec![];
    if let Some(p) = std::env::var_os("ProgramData") {
        dirs.push(PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(p) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    for d in dirs {
        for p in files_with_ext(&d, &["lnk", "url", "appref-ms"]) {
            let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
            let l = name.to_lowercase();
            if l.contains("uninstall") || apps.iter().any(|a| a.lname == l) {
                continue;
            }
            apps.push(App { lname: l, name, target: p.to_string_lossy().into() });
        }
    }
    // Store/UWP apps (Calculator, Settings, ...) are not .lnk files; Get-StartApps lists them.
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-StartApps | ConvertTo-Json -Compress"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    if let Ok(out) = out {
        if let Ok(serde_json::Value::Array(list)) = serde_json::from_slice(&out.stdout) {
            for v in list {
                let (Some(name), Some(id)) = (v["Name"].as_str(), v["AppID"].as_str()) else { continue };
                let l = name.to_lowercase();
                if l.contains("uninstall") || apps.iter().any(|a| a.lname == l) || id.starts_with("http") {
                    continue;
                }
                apps.push(App { name: name.into(), lname: l, target: format!("shell:AppsFolder\\{id}") });
            }
        }
    }
    apps
}

#[cfg(not(windows))]
pub fn load() -> Vec<App> {
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(d) = dirs::data_local_dir() {
        dirs.push(d.join("applications"));
        dirs.push(d.join("flatpak/exports/share/applications"));
    }
    let xdg = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(xdg.split(':').map(|d| Path::new(d).join("applications")));
    dirs.push("/var/lib/flatpak/exports/share/applications".into());
    dirs.push("/var/lib/snapd/desktop/applications".into());

    let mut apps: Vec<App> = vec![];
    for d in dirs {
        for p in files_with_ext(&d, &["desktop"]) {
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let mut name = None;
            let mut hidden = false;
            let mut in_entry = false;
            for line in text.lines() {
                if line.starts_with('[') {
                    in_entry = line == "[Desktop Entry]";
                } else if in_entry {
                    if let Some(v) = line.strip_prefix("Name=") {
                        name.get_or_insert(v.to_string());
                    } else if line == "NoDisplay=true" || line == "Hidden=true" || line == "Type=Link" {
                        hidden = true;
                    }
                }
            }
            let Some(name) = name else { continue };
            let l = name.to_lowercase();
            if hidden || apps.iter().any(|a| a.lname == l) {
                continue;
            }
            apps.push(App { name, lname: l, target: p.to_string_lossy().into() });
        }
    }
    apps
}

/// Fuzzy score of an app name against a lowercase query; None = no match.
pub fn score(name: &str, q: &str) -> Option<i32> {
    if q.is_empty() {
        return None;
    }
    if name == q {
        return Some(200);
    }
    if name.starts_with(q) {
        return Some(160 - name.len() as i32 / 4);
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.iter().any(|w| w.starts_with(q)) {
        return Some(130 - name.len() as i32 / 4);
    }
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if initials.starts_with(q) && q.len() >= 2 {
        return Some(125);
    }
    if name.contains(q) {
        return Some(95 - name.len() as i32 / 4);
    }
    // all query chars appear in order; fewer gaps = better
    let mut chars = name.chars().enumerate();
    let mut gaps = 0;
    let mut last = None;
    for qc in q.chars() {
        let (i, _) = chars.find(|(_, c)| *c == qc)?;
        if let Some(l) = last {
            gaps += i - l - 1;
        }
        last = Some(i);
    }
    (q.len() >= 3).then(|| 70 - gaps as i32 * 3).filter(|s| *s > 20)
}

#[cfg(test)]
mod tests {
    use super::score;
    #[test]
    fn fuzzy() {
        assert!(score("visual studio code", "vsc").is_some());
        assert!(score("visual studio code", "code") > score("visual studio code", "vsc"));
        assert!(score("firefox", "fire") > score("firefox", "fx"));
        assert_eq!(score("notepad", "zzz"), None);
        assert!(score("google chrome", "chrome").unwrap() > 100);
    }
}
#[cfg(test)]
#[test]
#[ignore]
fn list_apps() {
    for a in load() { println!("{} => {}", a.name, a.target); }
}
