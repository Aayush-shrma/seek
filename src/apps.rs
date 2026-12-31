//! Installed applications: Start Menu shortcuts + Store apps on Windows, .desktop files on Linux.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct App {
    pub name: String,
    pub lname: String,
    /// .lnk / .desktop path, or `shell:AppsFolder\<AUMID>` for Store apps.
    pub target: String,
    /// What people type when they mean this app ("text" for Notepad), most typical first: keywords.txt, its exe name, .desktop keywords.
    pub kw: Vec<String>,
    /// Lowercase description from its shortcut.
    pub desc: String,
}

impl App {
    fn new(name: String, target: String) -> App {
        let lname = name.to_lowercase();
        App { kw: keywords(&lname), lname, name, target, desc: String::new() }
    }

    fn add_kw(&mut self, k: &str) {
        let k = k.trim().to_lowercase();
        if !k.is_empty() && k != self.lname && !self.kw.contains(&k) {
            self.kw.push(k);
        }
    }

    /// Best match of a lowercase query on the name or, failing a good one, on what the app is for.
    pub fn score(&self, q: &str) -> Option<i32> {
        let name = score(&self.lname, q);
        if name.is_some_and(|s| s >= 160) {
            return name;
        }
        name.max(self.meaning(q))
    }

    fn meaning(&self, q: &str) -> Option<i32> {
        if q.len() < 2 {
            return None;
        }
        if let Some(i) = self.kw.iter().position(|k| k == q) {
            // an app's most typical word beats other apps that merely contain it ("text": Notepad before "Add Text: Adobe…")
            return Some(if i == 0 { 140 } else { 115 });
        }
        if q.len() < 3 {
            return None;
        }
        if let Some(i) = self.kw.iter().position(|k| k.starts_with(q)) {
            return Some(if i == 0 { 105 } else { 95 });
        }
        // every typed word starts a word of the name, keywords or description: "edit photos", "email calendar"
        let starts = |text: &str, t: &str| text.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(t));
        let terms: Vec<&str> = q.split_whitespace().filter(|t| t.len() >= 3).collect();
        let known = |t: &str| starts(&self.lname, t) || self.kw.iter().any(|k| starts(k, t));
        if !terms.is_empty() && terms.iter().all(|t| known(t) || (t.len() >= 4 && starts(&self.desc, t))) {
            // one word found only in a description is a weak hint: 60 keeps it below real matches and good file hits
            return Some(if terms.len() > 1 || known(terms[0]) { 76 } else { 60 });
        }
        // misspelled keyword: "brwoser"
        let qc: Vec<char> = q.chars().collect();
        let max = if qc.len() >= 8 { 2 } else { 1 };
        (qc.len() >= 5 && self.kw.iter().any(|k| k.len().abs_diff(q.len()) <= max && edits(&qc, &k.chars().collect::<Vec<_>>()) <= max)).then_some(72)
    }
}

/// keywords.txt lines are `app name; other app | keyword, keyword`. A name also covers its versions ("python" → "python 3.14
/// (64-bit)"), but not other things named after it ("python 3.14 manuals", "steam support center").
fn keywords(lname: &str) -> Vec<String> {
    let version = |rest: &str| rest.is_empty() || (rest.starts_with(' ') && !rest.split('(').next().unwrap_or("").chars().any(char::is_alphabetic));
    let mut best: (usize, &str) = (0, "");
    for l in include_str!("keywords.txt").lines().filter(|l| !l.starts_with('#')) {
        let Some((names, kw)) = l.split_once('|') else { continue };
        for n in names.split(';').map(str::trim) {
            if n.len() > best.0 && lname.strip_prefix(n).is_some_and(version) {
                best = (n.len(), kw);
            }
        }
    }
    best.1.split(',').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect()
}

fn files_with_ext(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    jwalk::WalkDir::new(dir)
        .into_iter()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x))))
        .collect()
}

/// Where installers put an app's shortcut.
#[cfg(windows)]
fn folders() -> Vec<PathBuf> {
    ["ProgramData", "APPDATA"].iter().filter_map(std::env::var_os).map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs")).collect()
}

/// Load the apps now, and again shortly after one is installed or removed. Never returns.
pub fn keep_fresh(mut got: impl FnMut(Vec<App>)) {
    use notify::Watcher;
    use std::time::Duration;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut w = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
        if e.is_ok_and(|e| !e.kind.is_access()) {
            let _ = tx.send(());
        }
    });
    if let Ok(w) = &mut w {
        folders().iter().for_each(|d| { let _ = w.watch(d, notify::RecursiveMode::Recursive); });
    }
    loop {
        got(load());
        // Store apps leave no shortcut to notice, so look once in a while too
        match rx.recv_timeout(Duration::from_secs(6 * 3600)) {
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_secs(6 * 3600)),
            // an installer writes several files: wait until it's quiet
            _ => while rx.recv_timeout(Duration::from_secs(5)).is_ok() {},
        }
    }
}

#[cfg(windows)]
pub fn load() -> Vec<App> {
    use std::os::windows::process::CommandExt;
    let mut apps: Vec<App> = vec![];
    for d in folders() {
        for p in files_with_ext(&d, &["lnk", "url", "appref-ms"]) {
            let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
            let l = name.to_lowercase();
            if l.contains("uninstall") || apps.iter().any(|a| a.lname == l) {
                continue;
            }
            apps.push(App::new(name, p.to_string_lossy().into()));
        }
    }
    // Store/UWP apps (Calculator, Settings, ...) are not .lnk files; Get-StartApps lists them.
    // The shortcuts' exe names and descriptions make "winword" and "email" findable.
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", "[Console]::OutputEncoding=[Text.Encoding]::UTF8; $w=New-Object -ComObject WScript.Shell; $links=@(foreach($r in $env:ProgramData,$env:APPDATA){ Get-ChildItem (Join-Path $r 'Microsoft\\Windows\\Start Menu\\Programs') -Recurse -Filter *.lnk -ErrorAction SilentlyContinue | ForEach-Object { $k=$w.CreateShortcut($_.FullName); [pscustomobject]@{p=$_.FullName;t=$k.TargetPath;a=$k.Arguments;d=$k.Description} } }); @{apps=@(Get-StartApps);links=$links} | ConvertTo-Json -Compress -Depth 3"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    if let Ok(out) = out {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
            for k in v["links"].as_array().into_iter().flatten() {
                let Some(a) = apps.iter_mut().find(|a| k["p"] == a.target.as_str()) else { continue };
                // with arguments the exe is a host for something else (a browser opening one site, cmd running a script)
                if k["a"].as_str().unwrap_or("").is_empty() {
                    if let Some(exe) = k["t"].as_str().map(Path::new).filter(|t| t.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))).and_then(|t| t.file_stem()) {
                        a.add_kw(&exe.to_string_lossy());
                    }
                }
                a.desc = k["d"].as_str().unwrap_or("").to_lowercase();
            }
            for v in v["apps"].as_array().into_iter().flatten() {
                let (Some(name), Some(id)) = (v["Name"].as_str(), v["AppID"].as_str()) else { continue };
                let l = name.to_lowercase();
                if l.contains("uninstall") || apps.iter().any(|a| a.lname == l) || id.starts_with("http") {
                    continue;
                }
                apps.push(App::new(name.into(), format!("shell:AppsFolder\\{id}")));
            }
        }
    }
    apps
}

#[cfg(not(windows))]
fn folders() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(d) = dirs::data_local_dir() {
        dirs.push(d.join("applications"));
        dirs.push(d.join("flatpak/exports/share/applications"));
    }
    let xdg = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(xdg.split(':').map(|d| Path::new(d).join("applications")));
    dirs.push("/var/lib/flatpak/exports/share/applications".into());
    dirs.push("/var/lib/snapd/desktop/applications".into());
    dirs
}

#[cfg(not(windows))]
pub fn load() -> Vec<App> {
    let mut apps: Vec<App> = vec![];
    for d in folders() {
        for p in files_with_ext(&d, &["desktop"]) {
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let mut name = None;
            let (mut kw, mut desc) = (vec![], String::new());
            let mut hidden = false;
            let mut in_entry = false;
            for line in text.lines() {
                if line.starts_with('[') {
                    in_entry = line == "[Desktop Entry]";
                } else if in_entry {
                    if let Some(v) = line.strip_prefix("Name=") {
                        name.get_or_insert(v.to_string());
                    } else if let Some(v) = line.strip_prefix("Keywords=").or_else(|| line.strip_prefix("GenericName=")) {
                        kw.extend(v.split(';').map(str::to_string));
                    } else if let Some(v) = line.strip_prefix("Comment=") {
                        desc = v.to_lowercase();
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
            let mut a = App { desc, ..App::new(name, p.to_string_lossy().into()) };
            kw.iter().for_each(|k| a.add_kw(k));
            apps.push(a);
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
        if q.len() > c.len() + max {
            continue; // can't be within `max`; a long pasted text would take seconds
        }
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
    use super::{score, App};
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
        assert!(score("terminal", "terminalxx").is_some() && score("terminal", "terminalxxx").is_none(), "2 letters too many at most");
    }
    #[test]
    fn meaning() {
        let app = |n: &str| App::new(n.into(), String::new());
        let notepad = app("Notepad");
        assert!(notepad.score("text") > app("Add Text: Adobe Express Photos").score("text"));
        assert!(app("Text Editor").score("text") > notepad.score("text"), "a name starting with it still wins");
        assert!(app("Google Chrome").score("browser").unwrap() > 100);
        assert!(app("Google Chrome").score("brwoser").unwrap() > 70, "misspelled keyword");
        assert_eq!(app("Notepad").score("browser"), None);
        assert!(!app("Python 3.14 (64-bit)").kw.is_empty() && app("Python 3.14 Manuals (64-bit)").kw.is_empty());
        let mut outlook = app("Outlook (classic)");
        outlook.desc = "manage your email, schedules, contacts, and to-dos.".into();
        assert!(outlook.score("schedules").is_some(), "found by its description");
        let mut word = app("Word");
        word.add_kw("WINWORD");
        assert!(word.score("winword").is_some(), "found by its exe name");
    }
    #[test]
    fn keyword_file_is_valid() {
        let mut seen = std::collections::HashSet::new();
        for l in include_str!("keywords.txt").lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            assert_eq!(l.matches('|').count(), 1, "{l}");
            assert_eq!(l, l.to_lowercase(), "lowercase only");
            l.split('|').next().unwrap().split(';').for_each(|n| assert!(seen.insert(n.trim()), "listed twice: {n}"));
        }
    }
}
#[cfg(test)]
#[test]
#[ignore]
fn list_apps() {
    // cargo test --release list_apps -- --ignored --nocapture
    let t = std::time::Instant::now();
    let apps = load();
    println!("{} apps in {:?}", apps.len(), t.elapsed());
    for q in "text;browser;brwoser;email;music;video;photo;edit photos;code;coding;terminal;turminal;cmd;taskmgr;winword;spreadsheet;excell;presentation;screenshot;record screen;calculator;math;chat;games;notes;files;clean disk;antivirus;password;wifi;draw;time;ai;t;te".split(';') {
        let t = std::time::Instant::now();
        let mut hits: Vec<_> = apps.iter().filter_map(|a| a.score(q).map(|s| (s, &a.name))).collect();
        let took = t.elapsed();
        hits.sort_by_key(|h| -h.0);
        println!("{q:>14} {took:>9.1?}  {}", hits.iter().take(5).map(|(s, n)| format!("{n} {s}")).collect::<Vec<_>>().join(" | "));
    }
}
