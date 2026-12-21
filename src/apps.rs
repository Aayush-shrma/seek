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
    let in_order = q.chars().all(|qc| match chars.find(|(_, c)| *c == qc) {
        Some((i, _)) => {
            if let Some(l) = last {
                gaps += i - l - 1;
            }
            last = Some(i);
            true
        }
        None => false,
    });
    let fuzzy = (in_order && q.len() >= 3).then(|| 70 - gaps as i32 * 3).filter(|s| *s > 20);
    fuzzy.or_else(|| typo(name, &words, q))
}

/// A misspelled query ("turminal", "chorme", "spotfy"): within 1 edit of a word or the whole name (2 for long queries).
/// Also matches a word's start, so a half-typed misspelling ("turmin") still finds it.
fn typo(name: &str, words: &[&str], q: &str) -> Option<i32> {
    let q: Vec<char> = q.chars().collect();
    let max = match q.len() {
        0..=3 => return None,
        4..=7 => 1,
        _ => 2,
    };
    let mut best: Option<i32> = None;
    for cand in words.iter().copied().chain(std::iter::once(name)) {
        let c: Vec<char> = cand.chars().collect();
        // whole word, or its first |q| chars (±1 so an extra/missing letter still lines up)
        let full = edits(&q, &c);
        let prefix = (q.len().saturating_sub(1)..=q.len() + 1).filter(|&n| n < c.len()).map(|n| edits(&q, &c[..n])).min().unwrap_or(usize::MAX);
        let s = if full <= max { 90 - 8 * full as i32 } else if prefix <= max { 80 - 8 * prefix as i32 } else { continue };
        best = best.max(Some(s - name.len() as i32 / 8));
    }
    best
}

/// Optimal string alignment distance: insertions, deletions, substitutions and swapped neighbours each cost 1.
fn edits(a: &[char], b: &[char]) -> usize {
    let w = b.len() + 1;
    let mut d: Vec<usize> = (0..(a.len() + 1) * w).map(|k| if k < w { k } else if k % w == 0 { k / w } else { 0 }).collect();
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = (a[i - 1] != b[j - 1]) as usize;
            let mut v = (d[(i - 1) * w + j] + 1).min(d[i * w + j - 1] + 1).min(d[(i - 1) * w + j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[(i - 2) * w + j - 2] + 1);
            }
            d[i * w + j] = v;
        }
    }
    d[a.len() * w + b.len()]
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
    #[test]
    fn typos() {
        assert!(score("terminal", "turminal").unwrap() > 70, "one wrong letter");
        assert!(score("google chrome", "chorme").is_some(), "swapped letters");
        assert!(score("terminal", "turmin").is_some(), "half-typed misspelling");
        assert!(score("visual studio code", "visaul studoi").is_some(), "long query, 2 edits");
        assert!(score("terminal", "turminal") < score("terminal", "term"), "real prefix beats a typo");
        assert_eq!(score("notepad", "zzzz"), None);
        assert_eq!(score("paint", "pain"), Some(160 - 5 / 4), "exact paths untouched");
        assert_eq!(score("word", "wxd"), None, "short queries stay strict");
    }
}
#[cfg(test)]
#[test]
#[ignore]
fn list_apps() {
    for a in load() { println!("{} => {}", a.name, a.target); }
}
