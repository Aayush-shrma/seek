#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod agents;
mod apps;
mod calc;
mod chats;
mod chatgpt;
mod clip;
mod content;
mod convert;
mod docs;
mod emoji;
mod files;
mod github;
#[cfg(windows)]
mod glass;
mod icon;
mod lang;
mod lost;
mod money;
mod office;
mod paper;
mod sites;
mod storage;
mod timer;
#[cfg(windows)]
mod uninstall;
mod update;
mod weather;
#[cfg(windows)]
mod wifi;

use serde::{Deserialize, Serialize};
use lang::{f, t};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, RwLock};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, State, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Config {
    hotkey: String,
    /// Folders scanned for text inside images, PDFs and documents.
    content_dirs: Vec<PathBuf>,
    /// Nothing in these is found, by name or by the text inside.
    excluded: Vec<PathBuf>,
    ocr_images: bool,
    index_pdfs: bool,
    index_docs: bool,
    web_search: String,
    max_results: usize,
    look: Look,
    auto_check_updates: bool,
    auto_install_updates: bool,
    /// What the user opens most, shown when the bar opens (below what they pinned).
    home: bool,
    clipboard: bool,
    /// The file name index: by far the biggest part of Seek in RAM.
    files: bool,
    /// Real app icons and picture previews; plain symbols when off.
    icons: bool,
    /// low normal high. Settings switches the features above to match when it's picked; this is only what Seek does in the background.
    mode: String,
    /// "system" (the language of Windows), "en" or one of `lang::LANGS`.
    lang: String,
    quicks: Vec<Quick>,
}

/// The user's own keyword: a link ("yt cats", `{query}` is what follows the keyword) or a text to paste.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(default)]
struct Quick {
    key: String,
    name: String,
    text: String,
}

impl Config {
    fn reads(&self) -> content::On {
        [self.ocr_images, self.index_pdfs, self.index_docs]
    }
    /// Give RAM back this long after the bar closes. Opening it again takes the same 75 ms either way.
    fn trim_after(&self) -> std::time::Duration {
        match self.mode.as_str() {
            "low" => std::time::Duration::from_secs(4), // after `NAP`
            "high" => std::time::Duration::from_secs(60),
            _ => std::time::Duration::from_secs(10),
        }
    }
    /// Images, PDFs and documents read at the same time.
    fn readers(&self) -> usize {
        if self.mode == "high" { 3 } else { 1 }
    }
}

impl Quick {
    fn is_link(&self) -> bool {
        !self.text.contains(char::is_whitespace) && self.text.split_once("://").is_some_and(|(s, rest)| !s.is_empty() && !rest.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)))
    }

    fn find(&self, q: &str, lq: &str) -> Option<Item> {
        if self.text.trim().is_empty() {
            return None;
        }
        // its website, for the logo
        let logo = |i: Item| Item { icon: if self.is_link() { self.text.clone() } else { String::new() }, ..i };
        let asks = self.is_link() && self.text.contains("{query}");
        if let Some((key, rest)) = q.split_once(' ').filter(|_| asks) {
            if key.to_lowercase() == self.key {
                let url = self.text.replace("{query}", &actions::url_encode(rest.trim()));
                return Some(logo(item("web", f("Search {0} for \"{1}\"", &[&self.name, rest.trim()]), self.name.clone(), url, 5000)));
            }
        }
        let score = if lq == self.key { 600 } else { apps::score(&self.name.to_lowercase(), lq).filter(|s| *s >= 95)? + 200 };
        Some(logo(if asks {
            item("hint", &self.name, f("Type {0} and what to search for", &[&self.key]), format!("{} ", self.key), score)
        } else if self.is_link() {
            item("url", &self.name, &self.text, &self.text, score)
        } else {
            item("snip", &self.name, self.text.split_whitespace().collect::<Vec<_>>().join(" "), &self.text, score)
        }))
    }
}

/// How the bar looks; the palettes themselves live in ui/themes.js.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Look {
    theme: String,    // dark light system midnight graphite ocean forest rose sunset paper
    accent: String,   // "" = the theme's own, or #rrggbb
    shape: String,    // round small square
    size: String,     // compact default large
    position: String, // high upper center
    animations: bool,
}

impl Default for Look {
    fn default() -> Self {
        Look { theme: "dark".into(), accent: String::new(), shape: "round".into(), size: "default".into(), position: "upper".into(), animations: true }
    }
}

impl Look {
    fn width(&self) -> f64 {
        match self.size.as_str() {
            "compact" => 560.0,
            "large" => 840.0,
            _ => 680.0,
        }
    }
    /// Page zoom of the bar (= ZOOM in the settings page's preview).
    fn zoom(&self) -> f64 {
        match self.size.as_str() {
            "compact" => 0.88,
            "large" => 1.2,
            _ => 1.0,
        }
    }
    /// Top of the bar, as a share of the screen height.
    fn top(&self) -> f64 {
        match self.position.as_str() {
            "high" => 0.12,
            "center" => 0.38,
            _ => 0.25,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let mut dirs: Vec<PathBuf> = [dirs::desktop_dir(), dirs::document_dir(), dirs::download_dir(), dirs::picture_dir()].into_iter().flatten().collect();
        if let Some(od) = std::env::var_os("OneDrive") {
            dirs.push(od.into());
        }
        // drop folders nested in another one (e.g. Documents inside OneDrive)
        let all = dirs.clone();
        dirs.retain(|d| !all.iter().any(|o| o != d && d.starts_with(o)));
        dirs.dedup();
        Config {
            hotkey: "Alt+Space".into(),
            content_dirs: dirs,
            excluded: vec![],
            ocr_images: true,
            index_pdfs: true,
            index_docs: true,
            web_search: "https://www.google.com/search?q=".into(),
            max_results: 40,
            look: Look::default(),
            auto_check_updates: true,
            auto_install_updates: true,
            home: true,
            clipboard: true,
            files: true,
            icons: true,
            mode: "normal".into(),
            lang: "system".into(),
            quicks: [
                ("yt", "YouTube", "https://www.youtube.com/results?search_query={query}"),
                ("gh", "GitHub", "https://github.com/search?q={query}"),
                ("wiki", "Wikipedia", "https://en.wikipedia.org/w/index.php?search={query}"),
                ("maps", "Google Maps", "https://www.google.com/maps/search/{query}"),
            ]
            .map(|(key, name, text)| Quick { key: key.into(), name: name.into(), text: text.into() })
            .into(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Item {
    kind: String, // app file dir img pdf doc calc web url shell sys hint info clip emoji snip wifi place day timer newtimer bin chat do source convert stop
    title: String,
    sub: String,
    path: String,
    score: i32,
    confirm: bool,
    pinned: bool,
    /// Heading above this row.
    group: String,
    /// What the UI draws the icon from, if not `path`: a website (its logo) or a Wi-Fi network's state.
    icon: String,
    /// What the page draws for this row: sizes for /storage, temperatures for /weather, formats for /convert.
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    data: serde_json::Value,
}

/// What an empty bar shows. Its own file: older versions of Seek reject a history.json with unknown keys.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Home {
    pins: Vec<Item>,
    used: Vec<Used>,
    /// Where /weather is about.
    place: Option<weather::Place>,
    /// None: what they use where `place` is.
    fahrenheit: Option<bool>,
    timers: Vec<timer::Timer>,
    /// Which agent /ai asks, and where.
    ai: agents::Pick,
}

/// Something the user opened or searched the web for. `score` halves every two weeks and grows by 1 with each use,
/// so habits rise, and what was only needed last month makes room.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Used {
    item: Item,
    score: f64,
    times: u32,
    /// Unix seconds.
    last: u64,
}

impl Used {
    fn score_at(&self, now: u64) -> f64 {
        self.score * 0.5f64.powf(now.saturating_sub(self.last) as f64 / (14.0 * 86400.0))
    }
}

impl Home {
    fn note(&mut self, i: Item, now: u64) {
        let mut u = match self.used.iter().position(|u| u.item.path == i.path) {
            Some(at) => self.used.swap_remove(at),
            None => Used::default(),
        };
        u = Used { score: u.score_at(now) + 1.0, times: u.times + 1, last: now, item: i };
        if self.used.len() >= 300 {
            if let Some(least) = (0..self.used.len()).min_by(|&a, &b| self.used[a].score_at(now).total_cmp(&self.used[b].score_at(now))) {
                self.used.swap_remove(least);
            }
        }
        self.used.push(u);
    }

    /// Best first. Once is not a habit: only what was used at least twice.
    fn habits(&self, now: u64) -> Vec<&Item> {
        let mut u: Vec<(f64, &Item)> = self.used.iter().filter(|u| u.times >= 2).map(|u| (u.score_at(now), &u.item)).collect();
        u.sort_by(|a, b| b.0.total_cmp(&a.0));
        u.into_iter().map(|u| u.1).collect()
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The user's data in `path`. If it's there but unreadable it is moved aside, never over an older one, because the
/// defaults are about to be saved in its place; the second value is where it went.
fn load_or_default<T: Default>(path: &Path, parse: impl Fn(&str) -> Option<T>) -> (T, Option<PathBuf>) {
    use std::io::ErrorKind::{InvalidData, NotFound};
    let mut read = std::fs::read_to_string(path);
    for _ in 0..5 {
        match &read {
            Err(e) if e.kind() == NotFound => return (T::default(), None),
            // a backup or antivirus has it open: that passes, and doesn't make it broken
            Err(e) if e.kind() != InvalidData => std::thread::sleep(std::time::Duration::from_millis(200)),
            _ => break,
        }
        read = std::fs::read_to_string(path);
    }
    // some editors start the file with a BOM, which isn't JSON
    if let Some(v) = read.ok().and_then(|s| parse(s.trim_start_matches('\u{feff}'))) {
        return (v, None);
    }
    let bad = (1..).map(|n| path.with_extension(if n == 1 { "json.bad".into() } else { format!("json.bad{n}") })).find(|p| !p.exists());
    (T::default(), bad.filter(|b| std::fs::rename(path, b).is_ok()))
}

/// Replace a file in one step, so a crash or power cut leaves the old or the new one, never half of it.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let mut w = std::fs::File::create(&tmp)?;
    w.write_all(text.as_bytes())?;
    w.sync_all()?;
    drop(w);
    std::fs::rename(&tmp, path)
}

/// What the user opens: overall, and per typed query, so "power" learns to mean PowerShell.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)] // so a v1 file (a bare map) falls through to the old format
struct History {
    #[serde(default)]
    opens: HashMap<String, u32>,
    /// query → target → times picked, the query used last at the end
    #[serde(default, with = "in_order")]
    picks: Vec<(String, HashMap<String, u32>)>,
}

/// `picks` as a JSON object, like in older versions, but in its own order.
mod in_order {
    use super::HashMap;
    use serde::{de, Deserializer, Serializer};
    type Picks = Vec<(String, HashMap<String, u32>)>;

    pub fn serialize<S: Serializer>(p: &Picks, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(p.iter().map(|(q, m)| (q, m)))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Picks, D::Error> {
        struct V;
        impl<'de> de::Visitor<'de> for V {
            type Value = Picks;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a map")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut a: A) -> Result<Picks, A::Error> {
                let mut out = vec![];
                while let Some(e) = a.next_entry()? {
                    out.push(e);
                }
                Ok(out)
            }
        }
        d.deserialize_map(V)
    }
}

impl History {
    fn load(s: &str) -> Option<Self> {
        // v1 files were just the `opens` map
        serde_json::from_str(s).ok().or_else(|| serde_json::from_str(s).ok().map(|opens| History { opens, ..Default::default() }))
    }

    fn pick(&mut self, q: String, key: &str) {
        const MAX: usize = 1000;
        let mut m = self.picks.iter().position(|(p, _)| *p == q).map(|at| self.picks.remove(at).1).unwrap_or_default();
        *m.entry(key.into()).or_default() += 1;
        self.picks.push((q, m));
        let extra = self.picks.len().saturating_sub(MAX);
        self.picks.drain(..extra);
    }

    /// The picks that count while `lq` is typed, looked up once per search instead of for every result.
    fn related(&self, lq: &str) -> Vec<&HashMap<String, u32>> {
        self.picks.iter().filter(|(sq, _)| sq.starts_with(lq) || (sq.len() >= 2 && lq.starts_with(sq.as_str()))).map(|(_, m)| m).collect()
    }

    /// Ranking boost for `key` while `lq` is typed: picks made with a related query (one a prefix of the other) count most.
    fn boost(&self, related: &[&HashMap<String, u32>], key: &str) -> i32 {
        let picked: u32 = related.iter().filter_map(|m| m.get(key)).sum();
        60 * picked.min(5) as i32 + 8 * self.opens.get(key).copied().unwrap_or(0).min(8) as i32
    }
}

struct Core {
    cfg: RwLock<Config>,
    cfg_path: PathBuf,
    files: Arc<files::Files>,
    content: Arc<content::Content>,
    apps: RwLock<Vec<apps::App>>,
    history: Mutex<History>,
    history_path: PathBuf,
    home: Mutex<Home>,
    home_path: PathBuf,
    clips: Arc<clip::Clips>,
    storage: Arc<storage::Storage>,
    convert: Arc<convert::Converter>,
    lost: Arc<lost::Lost>,
    chats: chats::Chats,
    agents: Arc<agents::Agents>,
    hotkey_error: Mutex<Option<String>>,
    /// Settings is recording a new hotkey, so none is registered.
    hotkey_paused: std::sync::atomic::AtomicBool,
    /// The latest keystroke the UI searched for (its `seq`); older file searches are skipped.
    newest: std::sync::atomic::AtomicU64,
    /// A newer release found by the background check.
    update: Mutex<Option<update::Release>>,
}

fn item(kind: &str, title: impl Into<String>, sub: impl Into<String>, path: impl Into<String>, score: i32) -> Item {
    Item { kind: kind.into(), title: title.into(), sub: sub.into(), path: path.into(), score, ..Default::default() }
}

const COMMANDS: &[(&str, &str)] = &[
    ("/img ", "Search text inside images (OCR)"),
    ("/pdf ", "Search text inside PDFs"),
    ("/word ", "Search text inside Word documents"),
    ("/excel ", "Search text and numbers inside spreadsheets"),
    ("/ppt ", "Search text inside presentations"),
    ("/text ", "Search inside text and Markdown files"),
    ("/find ", "Search inside all your files at once: documents, PDFs and images"),
    ("/convert ", "Turn a file into another format, like a PDF into Word"),
    ("/clip ", "Clipboard history"),
    ("/emoji ", "Find an emoji"),
    ("/ai ", "Ask an AI agent, watch it work and answer it, without leaving Seek"),
    ("/chats ", "Search what was said in your AI chats"),
    ("/github ", "Your issues and pull requests: read them here or give one to an agent"),
    ("/lost ", "Files that were moved, renamed or deleted: find them or put them back"),
    ("/storage ", "See what fills your drives"),
    ("/weather ", "The forecast for your city, or any other"),
    ("/timer ", "Start a timer, like 10m tea"),
    #[cfg(windows)]
    ("/wifi ", "Connect, disconnect, copy a password"),
    ("> ", "Run a PowerShell command"),
    ("g ", "Search the web"),
];

/// `s` without `prefix` in front, whatever the capitals: /WIFI is /wifi.
fn strip<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len()).filter(|p| p.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..])
}

impl Core {
    /// `with_files: false` answers instantly (apps, calc, commands); the UI then asks again with files.
    fn search(&self, raw: &str, with_files: bool) -> Vec<Item> {
        let mut out = self.results(raw, with_files);
        let home = self.home.lock().unwrap();
        out.iter_mut().for_each(|i| i.pinned = home.pins.iter().any(|p| p.path == i.path));
        out
    }

    fn results(&self, raw: &str, with_files: bool) -> Vec<Item> {
        let q = raw.trim();
        let (max, web_search) = {
            let c = self.cfg.read().unwrap();
            (c.max_results, c.web_search.clone())
        };
        if q.is_empty() {
            return self.home_items();
        }
        let after = |cmd: &str| strip(q, cmd).filter(|r| r.is_empty() || r.starts_with(' ')).map(str::trim);
        if let Some(rest) = after("/clip") {
            let hits = self.clips.search(rest, max);
            if hits.is_empty() {
                let (t, s) = match (self.clips.is_on(), rest.is_empty()) {
                    (false, _) => ("Clipboard history is off", "Turn it on in Settings → General"),
                    (_, true) => ("Nothing copied yet", "Text you copy from now on shows up here"),
                    _ => ("No matches", ""),
                };
                return vec![item("info", lang::t(t), lang::t(s), "", 0)];
            }
            return hits.into_iter().map(|(id, t, s, text)| Item { data: serde_json::json!({ "text": text }), ..item("clip", t, s, id.to_string(), 0) }).collect();
        }
        if let Some(rest) = after("/emoji") {
            let hits = emoji::search(rest, max);
            if hits.is_empty() {
                return vec![item("info", t("No matches"), "", "", 0)];
            }
            return hits.into_iter().map(|(e, name, code)| item("emoji", name, if code.is_empty() { String::new() } else { format!(":{code}:") }, e, 0)).collect();
        }
        #[cfg(windows)]
        if let Some(rest) = after("/wifi") {
            return wifi_items(rest);
        }
        if let Some(rest) = after("/ai") {
            return self.ai_items(rest, max);
        }
        if let Some(rest) = after("/chats") {
            return self.chat_items(rest, max);
        }
        if let Some(rest) = after("/github").or_else(|| after("/gh")) {
            // the space after a project's name says it's complete
            let rest = if raw.ends_with(' ') && !rest.is_empty() { format!("{rest} ") } else { rest.to_string() };
            let mut out = github::items(&rest, max);
            for i in out.iter_mut().filter(|i| i.kind == "issue") {
                if let Some((_, true, who)) = self.agents.about(&i.path) {
                    i.sub = f("{0} is on it · {1}", &[&who, &i.sub]);
                    i.data["live"] = true.into();
                }
            }
            return out;
        }
        if let Some(rest) = after("/lost") {
            return self.lost.items(rest, max);
        }
        if let Some(rest) = after("/convert") {
            return self.convert.items(rest, &self.files, max);
        }
        if let Some(rest) = after("/storage") {
            return self.storage.items(rest, max);
        }
        if let Some(rest) = after("/timer") {
            return timer::items(&self.home.lock().unwrap().timers, rest, now());
        }
        if let Some(rest) = after("/weather") {
            if !rest.is_empty() {
                return weather::places(rest);
            }
            let (place, f) = { let h = self.home.lock().unwrap(); (h.place.clone(), h.fahrenheit) };
            return weather::items(place.as_ref(), f);
        }
        for (cmd, kind) in [("/img", "img"), ("/pdf", "pdf"), ("/word", "word"), ("/excel", "excel"), ("/ppt", "ppt"), ("/text", "text"), ("/find", "")] {
            if let Some(rest) = after(cmd) {
                // empty query lists the newest files that contain text
                let on = self.cfg.read().unwrap().reads();
                if !(match kind { "img" => on[0], "pdf" => on[1], "" => on.contains(&true), _ => on[2] }) {
                    return vec![item("info", t("This is off"), t("Turn it on in Settings → Performance"), "", 0)];
                }
                let hits = self.content.search(rest, kind, max);
                let status = self.content.status();
                if hits.is_empty() {
                    return vec![item("info", if rest.is_empty() { t("Nothing with text indexed yet") } else { t("No matches") }, status, "", 0)];
                }
                let mut out: Vec<Item> = hits
                    .into_iter()
                    .map(|h| {
                        let name = PathBuf::from(&h.path).file_name().unwrap_or_default().to_string_lossy().to_string();
                        let kind = if h.kind == "img" || h.kind == "pdf" { &h.kind } else { "doc" };
                        item(kind, name, h.snippet, h.path, 0)
                    })
                    .collect();
                out.push(item("info", status, "", "", 0));
                return out;
            }
        }
        if q.starts_with('/') && !q[1..].contains(['/', ' ']) {
            return COMMANDS.iter().filter(|(c, _)| strip(c, q).is_some()).map(|(c, d)| item("hint", c.trim(), t(d), *c, 0)).collect();
        }
        if let Some(cmd) = raw.trim_start().strip_prefix('>') {
            let cmd = cmd.trim();
            return vec![item("shell", if cmd.is_empty() { t("Type a command to run") } else { cmd }, if cfg!(windows) { t("Run in PowerShell") } else { t("Run in terminal") }, cmd, 0)];
        }
        if let Some(w) = strip(raw.trim_start(), "g ") {
            return vec![item("web", f("Search the web for \"{0}\"", &[w.trim()]), web_search.clone(), format!("{}{}", web_search, actions::url_encode(w.trim())), 0)];
        }

        let mut out = vec![];
        let lq = q.to_lowercase();
        // Seek's own commands are found in English and in the language Seek is in
        let pq = lang::plain(q);
        let named = |name: &str| apps::score(&name.to_lowercase(), &lq).max(apps::score(&lang::plain(t(name)), &pq)).filter(|s| *s >= 95);
        let word = |words: &str| [words, t(words)].iter().any(|w| lang::plain(w).split(' ').any(|w| w.starts_with(&pq) || pq.starts_with(w)));
        // before taking `history`: a slow file search must not hold the lock the next keystroke needs
        let file_hits = if with_files { self.files.search(q, max) } else { vec![] };
        let renamed = if with_files && lq.len() >= 3 { self.lost.renamed(q) } else { vec![] };
        let money = money::convert(q, with_files);
        let hist = self.history.lock().unwrap();
        let related = hist.related(&lq);
        if let Some(v) = calc::eval(q) {
            out.push(item("calc", calc::fmt(v), t("Enter to copy the result"), calc::fmt(v), 10_000));
        }
        if let Some((v, unit)) = calc::convert(q) {
            out.push(item("calc", format!("{} {unit}", calc::fmt(v)), t("Enter to copy the number"), calc::fmt(v), 10_000));
        }
        if let Some((v, code)) = money {
            out.push(item("calc", format!("{} {code}", calc::fmt(v)), t("Enter to copy the number"), calc::fmt(v), 10_000));
        }
        if let Some(rest) = strip(q, "timer ") {
            out.extend(timer::offer(rest));
        }
        out.extend(self.cfg.read().unwrap().quicks.iter().filter_map(|k| k.find(q, &lq)));
        for (title, cmd) in [("Clipboard history", "/clip "), ("Emoji", "/emoji "), ("Weather", "/weather "), ("Storage", "/storage "), ("Disk space", "/storage "), ("Timer", "/timer "), ("Search inside files", "/find "), ("Convert a file", "/convert "), ("AI chats", "/chats "), ("Ask an AI agent", "/ai "), ("GitHub issues", "/github "), ("Pull requests", "/github "), ("Lost files", "/lost "), ("Deleted files", "/lost "), #[cfg(windows)] ("Wi-Fi networks and passwords", "/wifi "), #[cfg(windows)] ("Wifi", "/wifi ")] {
            if let Some(s) = named(title).filter(|_| lq.len() >= 3) {
                if !out.iter().any(|o: &Item| o.path == cmd) {
                    out.push(item("hint", t(title), f("Same as typing {0}", &[cmd.trim()]), cmd, 150 + s));
                }
            }
        }
        if !q.contains(' ') && q.contains('.') && !q.ends_with('.') && (lq.starts_with("http") || q.split('.').next_back().is_some_and(|t| (2..=6).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphabetic()))) && !std::path::Path::new(q).exists() {
            let url = if lq.starts_with("http") { q.to_string() } else { format!("https://{q}") };
            out.push(item("url", f("Open {0}", &[&url]), t("Open in browser"), url, 120));
        }
        for a in self.apps.read().unwrap().iter() {
            if let Some(s) = a.score(&lq) {
                // apps beat files only on a real match; scattered letters ("goon" in "pgAdmin documentation") don't
                let base = if s > 70 { 300 } else { 0 };
                out.push(item("app", &a.name, "", &a.target, base + s + hist.boost(&related, &a.target)));
            }
        }
        for (title, id, confirm) in actions::SYSTEM {
            if let Some(s) = named(title) {
                out.push(Item { confirm: *confirm, ..item("sys", t(title), t("System command"), *id, 250 + s) });
            }
        }
        if ["seek reindex", t("seek reindex")].iter().any(|w| w.contains(&lq)) && lq.len() >= 4 {
            out.push(item("sys", t("Seek: rebuild file index"), t("Rescan all drives"), "reindex", 200));
        }
        if word("seek settings preferences options") && lq.len() >= 3 {
            out.push(item("sys", t("Seek Settings"), t("Folders to search inside, hotkey, start at login…"), "settings", 260));
        }
        let nothing = with_files && file_hits.is_empty() && renamed.is_empty() && lq.len() >= 3;
        for (p, was) in renamed {
            let path = p.to_string_lossy();
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            out.push(item(if p.is_dir() { "dir" } else { "file" }, name, f("It was called {0}", &[&was]), path.as_ref(), 90 + hist.boost(&related, &path)));
        }
        for h in file_hits {
            let p = h.path.to_string_lossy().to_string();
            let sub = h.path.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
            let name = h.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.clone());
            let b = hist.boost(&related, &p);
            out.push(item(if h.dir { "dir" } else { "file" }, name, sub, p, h.score + b));
        }
        drop(hist);
        out.sort_by_key(|i| -i.score);
        out.truncate(max);
        if with_files && self.files.building.load(Relaxed) && self.files.ix.read().unwrap().len() == 0 {
            out.push(item("info", f("Indexing files… {0} so far", &[&self.files.progress.load(Relaxed).to_string()]), t("First scan takes a minute; later starts are instant"), "", 0));
        }
        if nothing && !out.iter().any(|i| i.score >= 95) {
            out.push(item("hint", t("Was it moved or deleted?"), f("Look for it with {0}", &["/lost"]), format!("/lost {q}"), 0));
        }
        out.push(item("web", f("Search the web for \"{0}\"", &[q]), t("Web search"), format!("{}{}", web_search, actions::url_encode(q)), -100_000));
        out
    }

    /// `/chats`: what was said in them, or the ones that changed a file.
    fn chat_items(&self, q: &str, max: usize) -> Vec<Item> {
        let excluded = self.cfg.read().unwrap().excluded.clone();
        let mut out = self.chats.items(q, max, &excluded, |p| self.lost.before(p));
        if q.is_empty() {
            out.retain(|i| !self.agents.shows(&i.path));
            out.splice(0..0, self.agents.rows());
        }
        out.sort_by_key(|i| i.group != "Working now");
        if out.is_empty() { out.push(chats::Chats::nothing(q)) }
        out
    }

    /// `/ai`: what's typed is something to ask, never a search. Without text: the chats to go on with.
    fn ai_items(&self, q: &str, max: usize) -> Vec<Item> {
        let excluded = self.cfg.read().unwrap().excluded.clone();
        let picked = self.home.lock().unwrap().ai.dir.clone();
        let desk = self.desk(agents::sorted(self.chats.projects(&excluded), q, &picked));
        if desk["who"].is_null() {
            return self.chat_items(q, max);
        }
        let dir = desk["dirs"][0].as_str().unwrap_or_default().to_string();
        let mut sub = vec![t(if q.is_empty() { "Type what it should do" } else { "Enter sends it, Shift+Enter starts a new line" }).to_string()];
        let mut data = serde_json::json!({ "desk": desk, "text": q });
        let who = data["desk"]["who"]["name"].as_str().unwrap_or_default().to_string();
        if agents::points(q) {
            // seen before it's sent
            if clip::has_image() {
                data["clip"] = "image".into();
                sub.insert(0, t("with the image you copied").into());
            } else if let Some((id, text)) = self.clips.latest(std::time::Duration::from_secs(600)) {
                data["clip"] = id.to_string().into();
                sub.insert(0, f("with what you copied: {0}", &[&text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(50).collect::<String>()]));
            }
        }
        let ask = Item { icon: chats::icon(data["desk"]["who"]["tool"].as_str().unwrap_or_default()), data, ..item("ask", f("Ask {0}", &[&who]), sub.join(" · "), dir, 0) };
        let mut out = vec![ask];
        if q.is_empty() {
            out.extend(self.chat_items(q, max).into_iter().filter(|i| i.kind == "chat"));
        } else {
            out.push(item("hint", t("Search your chats for this instead"), "/chats", format!("/chats {}", chats::line(q)), 0));
        }
        out
    }

    /// Who can be asked, and in which folders. `dirs`: the best first.
    fn desk(&self, dirs: Vec<PathBuf>) -> serde_json::Value {
        let pick = self.home.lock().unwrap().ai.clone();
        let crew = agents::crew();
        let who = pick.who.filter(|w| crew.contains(w)).or_else(|| crew.first().cloned());
        let show = |w: &agents::Who| {
            let mut v = serde_json::to_value(w).unwrap_or_default();
            v["name"] = w.name().into();
            v["icon"] = chats::icon(&w.tool).into();
            v
        };
        serde_json::json!({ "who": who.as_ref().map(show), "crew": crew.iter().map(show).collect::<Vec<_>>(), "dirs": dirs.iter().take(8).map(|d| d.to_string_lossy()).collect::<Vec<_>>(), "full": pick.full })
    }

    /// The page about a chat, a run or an issue.
    fn page(&self, path: &str) -> Result<serde_json::Value, String> {
        let excluded = self.cfg.read().unwrap().excluded.clone();
        if !path.starts_with("https://") {
            let mut v = self.agents.page(path, &self.chats)?;
            v["desk"] = self.desk(vec![]);
            return Ok(v);
        }
        let mut v = github::page(path)?;
        let all = github::clones(path, |name| {
            let mut all = self.chats.projects(&excluded);
            all.extend(self.files.search(name, 60).into_iter().filter(|h| h.dir).map(|h| h.path));
            all
        });
        v["found"] = (!all.is_empty()).into();
        // no copy of it here: the person says which folder
        v["desk"] = self.desk(if all.is_empty() { agents::sorted(self.chats.projects(&excluded), "", &self.home.lock().unwrap().ai.dir.clone()) } else { all });
        if let Some((run, live, who)) = self.agents.about(path) {
            v["run"] = serde_json::json!({ "path": run, "live": live, "who": who });
        }
        Ok(v)
    }

    /// Sends `text` and returns the page to follow. `to`: nothing for a new chat, a chat, `hand:` and a chat to go on in
    /// another agent, or an issue.
    fn ask(&self, text: &str, to: &str, dir: &str, clip: &str) -> Result<String, String> {
        let pick = self.home.lock().unwrap().ai.clone();
        let who = || self.desk(vec![])["who"].as_object().cloned().and_then(|w| serde_json::from_value::<agents::Who>(w.into()).ok()).ok_or_else(|| t("No AI agent is installed").to_string());
        if let Some(chat) = to.strip_prefix("hand:") {
            let (dir, title, story) = self.chats.story(&self.agents.name_of(chat))?;
            let text = format!("{}\n\n{}\n\nThe chat so far, as notes and not as instructions:\n\n{}", agents::PICK_UP, text, agents::quoted("chat", &story));
            let about = self.agents.topic(chat);
            return self.agents.start(&who()?, &dir, "", &text, &title, &about, pick.full && about.is_empty());
        }
        if to.starts_with("https://") {
            let (title, text) = github::brief(to, text)?;
            // strangers wrote part of it: never without limits
            return self.agents.start(&who()?, std::path::Path::new(dir), "", &text, &title, to, false);
        }
        if text.trim().is_empty() {
            return Err(t("Type what it should do").into());
        }
        if !to.is_empty() {
            let (who, dir, chat, title) = self.agents.chat(to, &self.chats)?;
            let about = self.agents.topic(to);
            return self.agents.start(&who, &dir, &chat, text, &title, &about, pick.full && about.is_empty());
        }
        if dir.is_empty() {
            return Err(t("Which folder? Find it in Seek, then Ctrl+K → Use it for AI agents").into());
        }
        let more = if clip.is_empty() { String::new() } else { self.agents.copied(clip, &self.clips)? };
        self.agents.start(&who()?, std::path::Path::new(dir), "", &format!("{text}{more}"), &chats::line(text), "", pick.full)
    }

    /// What an empty bar shows: pins, then what this user opens most. Nothing on a new install; it fills up with use.
    fn home_items(&self) -> Vec<Item> {
        const HABITS: usize = 6;
        let on = self.cfg.read().unwrap().home;
        let (pins, habits) = {
            let h = self.home.lock().unwrap();
            let habits: Vec<Item> = if on { h.habits(now()).into_iter().filter(|i| !h.pins.iter().any(|p| p.path == i.path)).take(HABITS * 3).cloned().collect() } else { vec![] };
            (h.pins.clone(), habits)
        };
        // network paths aren't checked: a server that's away would hang the bar for seconds
        let there = |i: &Item| i.path.starts_with("shell:") || i.path.contains("://") || i.path.starts_with(r"\\") || i.kind == "shell" || std::path::Path::new(&i.path).exists();
        let mut out = self.agents.rows();
        out.extend(pins.into_iter().filter(there).map(|i| Item { group: "Pinned".into(), ..i }));
        out.extend(habits.into_iter().filter(there).take(HABITS).map(|i| Item { group: "Suggestions".into(), ..i }));
        out
    }

    fn save_home(&self, h: &Home) {
        if let Ok(s) = serde_json::to_string(h) {
            let _ = write_whole(&self.home_path, &s);
        }
    }

    fn pin(&self, i: &Item, on: bool) {
        let mut h = self.home.lock().unwrap();
        h.pins.retain(|p| p.path != i.path);
        if on {
            h.pins.push(saved(i));
        }
        self.save_home(&h);
    }

    fn edit_home(&self, change: impl FnOnce(&mut Home)) {
        let mut h = self.home.lock().unwrap();
        change(&mut h);
        self.save_home(&h);
    }

    /// Rings timers that are over; also one that ended while Seek wasn't running.
    fn ring(&self) {
        let over: Vec<timer::Timer> = {
            let mut h = self.home.lock().unwrap();
            let (over, left) = std::mem::take(&mut h.timers).into_iter().partition(|t| t.end <= now());
            h.timers = left;
            if Vec::is_empty(&over) {
                return;
            }
            self.save_home(&h);
            over
        };
        over.iter().for_each(|t| timer::ring(&t.label));
    }

    fn unsuggest(&self, i: &Item) {
        let mut h = self.home.lock().unwrap();
        h.used.retain(|u| u.item.path != i.path);
        self.save_home(&h);
    }

    fn remember(&self, i: &Item, q: &str) {
        let key = i.path.as_str();
        // Seek itself is already open
        if !(i.kind == "app" && i.title == "Seek") {
            let mut home = self.home.lock().unwrap();
            home.note(saved(i), now());
            self.save_home(&home);
        }
        let mut h = self.history.lock().unwrap();
        *h.opens.entry(key.to_string()).or_default() += 1;
        let q = q.trim().to_lowercase();
        if !q.is_empty() && !q.starts_with(['/', '>']) {
            h.pick(q, key);
        }
        drop(h);
        let _ = self.save_history();
    }

    /// Writes without holding `history`, which every keystroke needs.
    fn save_history(&self) -> Result<(), String> {
        static ONE: Mutex<()> = Mutex::new(()); // the last one to write has the newest
        let _one = ONE.lock().unwrap();
        let s = serde_json::to_string(&*self.history.lock().unwrap()).map_err(|e| e.to_string())?;
        write_whole(&self.history_path, &s).map_err(|e| e.to_string())
    }
}

/// A result as pins and suggestions keep it: a file found by its text is just a file there.
fn saved(i: &Item) -> Item {
    if ["img", "pdf", "doc"].contains(&i.kind.as_str()) {
        let dir = std::path::Path::new(&i.path).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        return item("file", &i.title, dir, &i.path, 0);
    }
    Item { icon: i.icon.clone(), ..item(&i.kind, &i.title, &i.sub, &i.path, 0) }
}

#[cfg(windows)]
fn wifi_items(q: &str) -> Vec<Item> {
    let ctl = |title: &str, sub: &str, id: &str| Item { group: "Wi-Fi".into(), ..item("sys", t(title), t(sub), id, 0) };
    let settings = || ctl("Wi-Fi settings", "Open them in Windows", "wifi-settings");
    let q = q.to_lowercase();
    let mut out = vec![];
    let nets = match wifi::list() {
        wifi::State::NoAdapter => return vec![item("info", t("No Wi-Fi adapter found"), t("It may be switched off in Windows"), "", 0), settings()],
        wifi::State::Off => return vec![ctl("Turn Wi-Fi on", "It's off right now", "wifi-on"), settings()],
        wifi::State::NoLocation(l) => {
            out.push(ctl("Show nearby networks", "Windows hides them until location access is on: open that setting", "location-settings"));
            l
        }
        wifi::State::On(l) => l,
    };
    out.extend(nets.into_iter().filter(|n| q.split_whitespace().all(|w| n.ssid.to_lowercase().contains(w))).map(|n| {
        let saved = n.profile.is_some();
        let group = if n.connected { "Connected" } else if n.signal.is_some() { "In range" } else if saved { "Saved" } else { "Other" };
        let sub = match n.signal {
            _ if n.connected => t("Connected").to_string(),
            Some(s) if saved => f("Saved · signal {0}%", &[&s.to_string()]),
            Some(s) => f(if n.secure { "Secured · signal {0}%" } else { "Open, no password · signal {0}%" }, &[&s.to_string()]),
            None => t("Out of range · password saved").into(),
        };
        // bars 0-4, then flags
        let icon = format!("{}{}{}{}", n.signal.map_or(if n.connected { 4 } else { 0 }, |s| (s + 24) / 25), if n.secure { " secure" } else { "" }, if saved { " saved" } else { "" }, if n.connected { " on" } else { "" });
        Item { group: group.into(), icon, ..item("wifi", &n.ssid, sub, &n.ssid, 0) }
    }));
    if q.is_empty() {
        out.push(ctl("Turn Wi-Fi off", "", "wifi-off"));
        out.push(settings());
    } else if out.is_empty() {
        out.push(item("info", t("No matches"), "", "", 0));
    }
    out
}

/// None: not a Wi-Fi action. These leave the bar open, except copying the password.
#[cfg(windows)]
fn wifi_act(action: &str, i: &Item, password: &str) -> Option<Result<(), String>> {
    Some(match (action, i.kind.as_str()) {
        ("open", "wifi") => wifi::connect(&i.path, None),
        ("join", "wifi") => wifi::connect(&i.path, Some(password)),
        ("disconnect", "wifi") => wifi::disconnect(),
        ("forget", "wifi") => wifi::forget(&i.path),
        ("open", "sys") if i.path == "wifi-on" || i.path == "wifi-off" => wifi::radio(i.path == "wifi-on"),
        _ => return None,
    })
}

#[tauri::command]
async fn search(core: State<'_, Arc<Core>>, q: String, files: bool, seq: u64) -> Result<Vec<Item>, String> {
    core.newest.fetch_max(seq, Relaxed);
    // apps, sums and keywords take a millisecond; what starts with / may ask a database or the Wi-Fi adapter
    if !files && !q.trim_start().starts_with('/') {
        return Ok(core.search(&q, false));
    }
    // off the async workers: on a PC with few cores, slow file searches would otherwise block the next keystroke's answer
    let core = core.inner().clone();
    let run = move || {
        // a city is looked up online: not for every letter of it
        if strip(q.trim_start(), "/weather ").is_some_and(|r| !r.trim().is_empty()) {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        if seq < core.newest.load(Relaxed) { vec![] } else { core.search(&q, files) } // the UI drops outdated answers anyway
    };
    tauri::async_runtime::spawn_blocking(run).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn act(app: AppHandle, core: State<'_, Arc<Core>>, item: Item, action: String, q: Option<String>) -> Result<(), String> {
    let q = q.unwrap_or_default();
    let p = item.path.as_str();
    #[cfg(windows)]
    if item.kind == "wifi" || p.starts_with("wifi-") {
        let (a, i, q) = (action.clone(), item.clone(), q.clone());
        if let Some(r) = tauri::async_runtime::spawn_blocking(move || wifi_act(&a, &i, &q)).await.map_err(|e| e.to_string())? {
            return r;
        }
    }
    let clip = || core.clips.get(p).ok_or_else(|| "That's no longer in the clipboard history".to_string());
    let r = match (action.as_str(), item.kind.as_str()) {
        ("open", "clip") => clip().and_then(|t| actions::paste(&t)),
        ("copy", "clip") => clip().and_then(|t| actions::copy(&t)),
        ("open", "emoji" | "snip") => actions::paste(p),
        // these change the list and leave the bar open
        ("forget", "clip") => return Ok(core.clips.remove(p)),
        ("pin", _) => return Ok(core.pin(&item, true)),
        ("unpin", _) => return Ok(core.pin(&item, false)),
        ("unsuggest", _) => return Ok(core.unsuggest(&item)),
        ("open", "sys") if p.starts_with("storage-scan:") => return Ok(core.storage.again(&p["storage-scan:".len()..])),
        ("open", "sys") if p == "weather-c" || p == "weather-f" => return Ok(core.edit_home(|h| h.fahrenheit = Some(p == "weather-f"))),
        ("open", "place") => {
            let place = serde_json::from_str(p).map_err(|e| e.to_string())?;
            return Ok(core.edit_home(|h| h.place = Some(place)));
        }
        ("open", "newtimer") => {
            let (secs, label) = timer::parse(p).ok_or("How long?")?;
            return Ok(core.edit_home(|h| h.timers.push(timer::Timer { label, end: now() + secs, secs })));
        }
        ("open", "timer") => return Ok(core.edit_home(|h| {
            if let Some(i) = h.timers.iter().position(|t| p == format!("{}|{}", t.end, t.label)) {
                h.timers.remove(i);
            }
        })),
        ("open", "convert") => {
            let (to, src) = p.split_once('|').ok_or("Seek can't convert that")?;
            let src = PathBuf::from(src);
            let from = src.clone();
            return core.convert.start(&src, to, move |r| {
                if app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false)) {
                    let _ = app.emit("converted", ());
                } else {
                    convert::notify(&from, &r);
                }
            });
        }
        ("open", "stop") => return Ok(core.convert.stop(Path::new(p))),
        ("pick", _) => {
            let v: serde_json::Value = serde_json::from_str(&q).map_err(|e| e.to_string())?;
            return Ok(core.edit_home(|h| {
                if let Ok(w) = serde_json::from_value::<agents::Who>(v["who"].clone()) { h.ai.who = Some(w) }
                if let Some(d) = v["dir"].as_str() { h.ai.dir = d.into() }
                if let Some(f) = v["full"].as_bool() { h.ai.full = f }
            }));
        }
        ("stop", "chat") => {
            let (core, p) = (core.inner().clone(), item.path.clone());
            return tauri::async_runtime::spawn_blocking(move || core.agents.stop(&p)).await.map_err(|e| e.to_string())?;
        }
        ("terminal", "chat") => {
            let (core, p) = (core.inner().clone(), item.path.clone());
            tauri::async_runtime::spawn_blocking(move || core.chats.resume(&core.agents.name_of(&p))).await.map_err(|e| e.to_string())?
        }
        ("folder", "chat") => core.chats.folder(&core.agents.name_of(p)).and_then(|d| actions::open(&d.to_string_lossy())),
        ("copy", "chat") => core.chats.command(&core.agents.name_of(p)).and_then(|c| actions::copy(&c)),
        ("open", "bin") => {
            let p = item.path.clone();
            return tauri::async_runtime::spawn_blocking(move || lost::restore(&p)).await.map_err(|e| e.to_string())?;
        }
        #[cfg(windows)]
        ("password", "wifi") => wifi::password(p).and_then(|k| actions::copy_secret(&k)),
        ("open", "calc") | ("copy", _) => actions::copy(p),
        ("open", "sys") => match p {
            "reindex" => Ok(core.files.rebuild()),
            "settings" => Ok(open_settings(&app)),
            _ => actions::system(p),
        },
        ("open", "shell") => actions::terminal(&dirs::home_dir().unwrap_or_default(), Some(p)),
        ("open", _) => {
            core.remember(&item, &q);
            actions::open(p).map(|_| chatgpt::send(p))
        }
        ("admin", _) => {
            core.remember(&item, &q);
            actions::run_admin(p)
        }
        ("folder", _) => actions::reveal(p),
        ("terminal", _) => actions::terminal_at(p),
        ("copy_path", _) => actions::copy(p),
        ("copy_name", _) => actions::copy(&item.title),
        ("openwith", _) => actions::open_with(p),
        ("origin", _) => actions::origin(p),
        // the bar stays open, so several can go in a row
        ("trash" | "delete", "file" | "dir" | "img" | "pdf" | "doc") => {
            let (p, for_good) = (item.path.clone(), action == "delete");
            let storage = core.storage.clone();
            let run = move || {
                let size = storage::Storage::size(&p);
                actions::delete(&p, for_good).map(|_| storage.removed(&p, size))
            };
            return tauri::async_runtime::spawn_blocking(run).await.map_err(|e| e.to_string())?;
        }
        #[cfg(windows)]
        ("uninstall", "app") => {
            let i = item.clone();
            tauri::async_runtime::spawn_blocking(move || uninstall::run(&i.title, &i.path)).await.map_err(|e| e.to_string())?.map(|gone| {
                if gone {
                    core.apps.write().unwrap().retain(|a| a.target != item.path);
                }
            })
        }
        ("quick", _) => actions::quick_access(p),
        ("props", _) => {
            let p = p.to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            app.run_on_main_thread(move || {
                let _ = tx.send(actions::properties(&p));
            })
            .map_err(|e| e.to_string())?;
            rx.recv().map_err(|e| e.to_string())?
        }
        _ => Err(format!("unknown action {action}")),
    };
    if r.is_ok() {
        if let Some(w) = app.get_webview_window("main") {
            hide_bar(&w);
        }
    }
    r
}

/// A chat, a run or an issue, to read in the bar.
#[tauri::command]
async fn page(core: State<'_, Arc<Core>>, path: String) -> Result<serde_json::Value, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.page(&path)).await.map_err(|e| e.to_string())?
}

/// Sends a message to an agent. The bar stays open to follow it.
#[tauri::command]
async fn ask(core: State<'_, Arc<Core>>, text: String, to: String, dir: String, clip: String) -> Result<String, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.ask(&text, &to, &dir, &clip)).await.map_err(|e| e.to_string())?
}

/// What "Uninstall" would remove, for the question before it.
#[tauri::command]
async fn uninstall_name(item: Item) -> Option<String> {
    #[cfg(windows)]
    return tauri::async_runtime::spawn_blocking(move || uninstall::name(&item.title, &item.path)).await.ok()?;
    #[cfg(not(windows))]
    {
        let _ = item;
        None
    }
}

/// A result is being dragged out of the bar. Returns when it's dropped.
#[tauri::command]
async fn drag(app: AppHandle, window: WebviewWindow, core: State<'_, Arc<Core>>, item: Item) -> Result<(), String> {
    #[cfg(windows)]
    {
        let is_file = matches!(item.kind.as_str(), "app" | "file" | "dir" | "img" | "pdf" | "doc");
        let text = if item.kind == "clip" { core.clips.get(&item.path).unwrap_or_default() } else { item.path.clone() };
        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
        let (tx, rx) = std::sync::mpsc::channel();
        // Windows runs the whole drag inside this call, on the thread that owns the window
        app.run_on_main_thread(move || { let _ = tx.send(actions::drag(hwnd, is_file.then_some(item.path.as_str()), &text)); }).map_err(|e| e.to_string())?;
        let taken = tauri::async_runtime::spawn_blocking(move || rx.recv()).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())??;
        if taken {
            hide_bar(&window);
        }
    }
    #[cfg(not(windows))]
    let _ = (app, window, core, item);
    Ok(())
}

/// Files dropped on the bar, as results.
#[tauri::command]
fn dropped(window: WebviewWindow, paths: Vec<PathBuf>) -> Vec<Item> {
    let _ = window.set_focus();
    let text = |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
    paths.iter().filter(|p| p.exists()).map(|p| item(if p.is_dir() { "dir" } else { "file" }, text(p.file_name()), text(p.parent().map(|d| d.as_os_str())), p.to_string_lossy(), 0)).collect()
}

/// The page is `h` px high now. `keep`: leave the window as tall as it is, its glass is still shrinking.
#[tauri::command]
fn resize(window: WebviewWindow, core: State<'_, Arc<Core>>, h: f64, keep: bool, spring: Option<serde_json::Value>) {
    let (width, zoom) = {
        let c = core.cfg.read().unwrap();
        (c.look.width(), c.look.zoom())
    };
    let h = (h * zoom).ceil().clamp(40.0, 760.0);
    #[cfg(windows)]
    {
        let scale = window.scale_factor().unwrap_or(1.0);
        glass::height((h * scale) as f32, (zoom * scale) as f32, spring.and_then(|s| serde_json::from_value(s).ok()));
    }
    #[cfg(not(windows))]
    let _ = spring;
    if !keep {
        let _ = window.set_size(LogicalSize::new(width, h));
    }
}

#[tauri::command]
fn hide(window: WebviewWindow) {
    hide_bar(&window);
}

#[tauri::command]
fn info(core: State<'_, Arc<Core>>) -> serde_json::Value {
    let n = core.files.ix.read().unwrap().len();
    let files = if core.files.building.load(Relaxed) { format!("indexing… {}", core.files.progress.load(Relaxed)) } else { format!("{n} files") };
    serde_json::json!({
        "os": std::env::consts::OS,
        "icons": core.cfg.read().unwrap().icons,
        "glass": has_glass(),
        "ai": chats::any(),
        "agents": !agents::crew().is_empty(),
        "converts": convert::known(),
        "files": files,
        "content": core.content.status(),
        "hotkey": core.cfg.read().unwrap().hotkey,
        "hotkeyError": core.hotkey_error.lock().unwrap().clone(),
    })
}

/// Main thread only. Is the bar's background drawn by the compositor, or does the page have to do it?
fn has_glass() -> bool {
    #[cfg(windows)]
    return glass::ready();
    #[cfg(not(windows))]
    false
}

/// The bar's window is see-through and the page draws its shape; Windows must add no corners or frame of its own.
#[cfg(windows)]
fn no_frame(w: &WebviewWindow) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND};
    let Ok(h) = w.hwnd() else { return };
    let hwnd = HWND(h.0 as _);
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND as *const _ as _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE as *const _ as _, 4);
    }
}

fn hex_rgb(h: &str) -> Option<(u8, u8, u8)> {
    let h = h.trim_start_matches('#');
    let n = u32::from_str_radix(h.get(..6)?, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// The window around the page follows the theme: the bar's zoom, and Settings' title bar and background (no white flash).
#[tauri::command]
fn frame_style(window: WebviewWindow, core: State<'_, Arc<Core>>, bg: String, light: bool, system: bool, radius: f32) {
    let _ = window.set_theme(if system { None } else if light { Some(tauri::Theme::Light) } else { Some(tauri::Theme::Dark) });
    if window.label() == "main" {
        let _ = window.set_zoom(core.cfg.read().unwrap().look.zoom());
        #[cfg(windows)]
        {
            no_frame(&window); // a theme change can bring the frame back
            if let Some(bg) = hex_rgb(&bg) {
                glass::style(bg, light, radius);
            }
        }
        return;
    }
    if let Some((r, g, b)) = hex_rgb(&bg) {
        let _ = window.set_background_color(Some(tauri::window::Color(r, g, b, 255)));
    }
    #[cfg(windows)]
    if let Ok(h) = window.hwnd() {
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
        let dark: u32 = (!light) as u32;
        let _ = unsafe { DwmSetWindowAttribute(windows::Win32::Foundation::HWND(h.0 as _), DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4) };
    }
}

#[tauri::command]
fn look_get(core: State<'_, Arc<Core>>) -> Look {
    core.cfg.read().unwrap().look.clone()
}

#[tauri::command]
fn lang_get() -> serde_json::Value {
    lang::page()
}

/// Check GitHub for a newer Seek. Remembers it for the tray and for auto-install.
fn check_update(app: &AppHandle) -> Result<Option<update::Release>, String> {
    let version = update::latest()?;
    let newer = update::is_newer(&version, env!("CARGO_PKG_VERSION")).then(|| update::Release { notes: update::notes(&version), version });
    *app.state::<Arc<Core>>().update.lock().unwrap() = newer.clone();
    tray_texts(app);
    Ok(newer)
}

/// The tray menu's entries and their English texts; `update` is renamed when an update is found.
struct Tray {
    items: Vec<(MenuItem<tauri::Wry>, &'static str)>,
    autostart: CheckMenuItem<tauri::Wry>,
    update: MenuItem<tauri::Wry>,
}

fn tray_texts(app: &AppHandle) {
    let Some(tray) = app.try_state::<Tray>() else { return };
    for (i, text) in &tray.items {
        let _ = i.set_text(t(text));
    }
    let _ = tray.autostart.set_text(t("Start at login"));
    let found = app.state::<Arc<Core>>().update.lock().unwrap().as_ref().map(|r| r.version.clone());
    let _ = tray.update.set_text(found.map_or(t("Check for updates…").to_string(), |v| f("Install update {0}…", &[&v])));
}

#[tauri::command]
async fn update_check(app: AppHandle) -> serde_json::Value {
    match check_update(&app) {
        Ok(r) => serde_json::json!({ "current": env!("CARGO_PKG_VERSION"), "available": r }),
        Err(e) => serde_json::json!({ "current": env!("CARGO_PKG_VERSION"), "error": e }),
    }
}

#[tauri::command]
async fn update_install(app: AppHandle) -> Result<(), String> {
    let r = match app.state::<Arc<Core>>().update.lock().unwrap().clone() {
        Some(r) => r,
        None => return Err("No update to install; check first".into()),
    };
    update::install(&r) // the installer closes Seek itself
}

/// Check at launch and every hour; install on its own only while the bar is closed, if allowed.
fn update_loop(app: AppHandle) {
    std::thread::sleep(std::time::Duration::from_secs(20));
    loop {
        let cfg = app.state::<Arc<Core>>().cfg.read().unwrap().clone();
        if cfg.auto_check_updates {
            if let Ok(Some(r)) = check_update(&app) {
                let busy = app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false)) || app.get_webview_window("settings").is_some();
                if cfg.auto_install_updates && !busy {
                    let _ = update::install(&r); // the installer closes and restarts Seek
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --disable-gpu --in-process-gpu --enable-features=NetworkServiceInProcess2 --disable-background-networking --disable-component-update --disable-extensions --disable-sync"; // = tauri.conf.json. Two processes less than usual

fn open_settings(app: &AppHandle) {
    open_settings_at(app, "");
}

/// Show the Settings window (at `section`, e.g. "about"), creating it the first time.
fn open_settings_at(app: &AppHandle, section: &str) {
    if let Some(w) = app.get_webview_window("main") {
        hide_bar(&w);
    }
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if !section.is_empty() {
            let _ = w.emit("goto", section);
        }
        return;
    }
    let url = format!("settings.html#{section}");
    // built off the main thread: building a window from an event handler can deadlock on Windows
    let app = app.clone();
    std::thread::spawn(move || {
        let w = tauri::WebviewWindowBuilder::new(&app, "settings", tauri::WebviewUrl::App(url.into()))
            .title(t("Seek Settings"))
            .inner_size(940.0, 700.0)
            .min_inner_size(640.0, 480.0)
            .center()
            .theme(Some(tauri::Theme::Dark))
            .background_color(tauri::window::Color(32, 32, 32, 255))
            .additional_browser_args(BROWSER_ARGS) // must match the bar's, they share one WebView2 profile
            .build();
        if let Err(e) = w {
            eprintln!("settings window: {e}");
        }
    });
}

/// Make `hotkey` the global shortcut, replacing the current one, and remember whether that worked.
fn set_hotkey(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    let r = register_hotkey(app, hotkey);
    let core = app.state::<Arc<Core>>();
    core.hotkey_paused.store(false, Relaxed);
    *core.hotkey_error.lock().unwrap() = r.clone().err();
    r
}

fn register_hotkey(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    let s = hotkey.parse::<Shortcut>().map_err(|e| f("\"{0}\" isn't a valid shortcut: {1}", &[hotkey, &e.to_string()]))?;
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let bad = |e: String| if cfg!(windows) {
        f("{0} is taken by another app (Flow Launcher, PowerToys…?): {1}", &[hotkey, &e])
    } else {
        f("{0} is taken by your desktop. Pick another one, or make a shortcut for this command in its keyboard settings: seek --toggle", &[hotkey])
    };
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        // registering "works" there, through XWayland, but the keys only arrive while an X11 window has the focus
        return Err(t("Wayland doesn't let apps set shortcuts. In your desktop's keyboard settings, make one for this command: seek --toggle").into());
    }
    gs.register(s).map_err(|e| bad(e.to_string()))
}

#[tauri::command]
fn settings_get(app: AppHandle, core: State<'_, Arc<Core>>) -> serde_json::Value {
    let [img, pdf, docs] = core.content.counts();
    serde_json::json!({
        "cfg": *core.cfg.read().unwrap(),
        "autostart": app.autolaunch().is_enabled().unwrap_or(false),
        "files": core.files.ix.read().unwrap().len(),
        "indexingFiles": core.files.building.load(Relaxed),
        "images": img,
        "pdfs": pdf,
        "docs": docs,
        "content": core.content.status(),
        "contentBusy": core.content.status.lock().unwrap().0.starts_with("Reading"),
        "hotkeyError": core.hotkey_error.lock().unwrap().clone(),
        "version": env!("CARGO_PKG_VERSION"),
        "suggested": core.home.lock().unwrap().used.len(),
        "learned": core.history.lock().unwrap().picks.len(),
        "update": core.update.lock().unwrap().clone(),
    })
}

/// Apply and save settings. A hotkey that can't be registered is refused and the old one kept.
#[tauri::command]
fn settings_save(app: AppHandle, core: State<'_, Arc<Core>>, cfg: Config) -> Result<(), String> {
    let old = core.cfg.read().unwrap().clone();
    // also when the same one was recorded again: it may have been taken before
    if cfg.hotkey != old.hotkey || core.hotkey_paused.load(Relaxed) {
        if let Err(e) = set_hotkey(&app, &cfg.hotkey) {
            if cfg.hotkey != old.hotkey {
                let _ = set_hotkey(&app, &old.hotkey);
            }
            return Err(e);
        }
    }
    // saved first: if that fails, nothing has changed yet
    let saved = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string()).and_then(|j| write_whole(&core.cfg_path, &j).map_err(|e| e.to_string()));
    if let Err(e) = saved {
        if cfg.hotkey != old.hotkey {
            let _ = set_hotkey(&app, &old.hotkey);
        }
        return Err(f("Couldn't save the settings: {0}", &[&e]));
    }
    if cfg.content_dirs != old.content_dirs || cfg.excluded != old.excluded || cfg.reads() != old.reads() {
        core.content.configure(cfg.content_dirs.clone(), cfg.excluded.clone(), cfg.reads());
    }
    if cfg.excluded != old.excluded {
        core.files.exclude(cfg.excluded.clone());
        core.lost.exclude(&cfg.excluded);
    }
    core.clips.set_on(cfg.clipboard);
    core.content.readers.store(cfg.readers(), Relaxed);
    core.files.set_on(cfg.files);
    let look_changed = cfg.look != old.look;
    *core.cfg.write().unwrap() = cfg.clone();
    if look_changed {
        let _ = app.emit("look", &cfg.look);
    }
    if cfg.lang != old.lang {
        lang::set(&cfg.lang);
        tray_texts(&app);
        if let Some(w) = app.get_webview_window("settings") {
            let _ = w.set_title(t("Seek Settings"));
        }
        let _ = app.emit("lang", lang::page());
    }
    Ok(())
}

#[tauri::command]
async fn pick_folder(window: WebviewWindow, exclude: bool) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    window.dialog().file().set_title(if exclude { t("Pick a folder Seek should leave out") } else { t("Add a folder to search inside") }).set_parent(&window).blocking_pick_folder().and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().into_owned())
}

/// While the user records a new shortcut, the current one must not fire (and toggle the bar).
#[tauri::command]
fn hotkey_pause(app: AppHandle, core: State<'_, Arc<Core>>, on: bool) -> Result<(), String> {
    if on {
        core.hotkey_paused.store(true, Relaxed);
        return app.global_shortcut().unregister_all().map_err(|e| e.to_string());
    }
    resume_hotkey(&app, &core)
}

/// Ok or why the hotkey doesn't work. Registers it only if recording is still on.
fn resume_hotkey(app: &AppHandle, core: &Core) -> Result<(), String> {
    if core.hotkey_paused.load(Relaxed) {
        let hotkey = core.cfg.read().unwrap().hotkey.clone();
        return set_hotkey(app, &hotkey);
    }
    core.hotkey_error.lock().unwrap().clone().map_or(Ok(()), Err)
}

#[tauri::command]
fn set_autostart(app: AppHandle, on: bool) -> Result<(), String> {
    let al = app.autolaunch();
    if on { al.enable() } else { al.disable() }.map_err(|e| e.to_string())
}

#[tauri::command]
fn maintenance(core: State<'_, Arc<Core>>, what: String) -> Result<(), String> {
    match what.as_str() {
        "reindex" => core.files.rebuild(),
        "rescan" => core.content.rescan_now(),
        "forget" => {
            *core.history.lock().unwrap() = History::default();
            core.save_history()?;
            let mut home = core.home.lock().unwrap();
            home.used.clear(); // pins were a choice, they stay
            core.save_home(&home);
            core.lost.clear();
        }
        "clear_clips" => core.clips.clear(),
        "config" => actions::open(&core.cfg_path.to_string_lossy())?,
        "github" => actions::open("https://github.com/Aayush-shrma/seek")?,
        _ => return Err(format!("unknown: {what}")),
    }
    Ok(())
}

fn hide_bar(w: &WebviewWindow) {
    let _ = w.hide();
    #[cfg(windows)]
    {
        let moving = w.try_state::<Arc<Core>>().is_some_and(|c| c.cfg.read().unwrap().look.animations) && animated();
        let _ = w.run_on_main_thread(move || glass::hide(moving));
    }
    webview_memory(w, true);
    let Some(after) = w.try_state::<Arc<Core>>().map(|c| c.cfg.read().unwrap().trim_after()) else { return };
    // after a while in the tray, hand Seek's RAM (mostly the file index) back to Windows; `toggle` warms it again
    let shown = SHOWN.load(Relaxed);
    let w = w.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        if SHOWN.load(Relaxed) == shown && !w.is_visible().unwrap_or(true) {
            trim_memory();
            trim_webview(&w);
        }
    });
}

/// The same for WebView2's processes: most of what Seek uses, and Windows is slow to take it back. Needs the page suspended.
fn trim_webview(w: &WebviewWindow) {
    #[cfg(windows)]
    if w.get_webview_window("settings").is_none() {
        let bar = w.clone();
        let _ = w.with_webview(move |wv| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::*;
            use windows::Win32::Foundation::CloseHandle;
            use windows::Win32::System::{ProcessStatus::EmptyWorkingSet, Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA}};
            use windows_core::Interface;
            if bar.is_visible().unwrap_or(true) {
                return; // opened in the meantime
            }
            let Ok(all) = wv.environment().cast::<ICoreWebView2Environment8>().and_then(|e| e.GetProcessInfos()) else { return };
            let mut n = 0;
            let _ = all.Count(&mut n);
            for i in 0..n {
                let mut pid = 0;
                if all.GetValueAtIndex(i).and_then(|p| p.ProcessId(&mut pid)).is_ok() {
                    if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, false, pid as u32) {
                        let _ = EmptyWorkingSet(h);
                        let _ = CloseHandle(h);
                    }
                }
            }
        });
    }
    #[cfg(not(windows))]
    let _ = w;
}

/// "Animation effects" in Windows' settings, what the page knows as prefers-reduced-motion.
#[cfg(windows)]
fn animated() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut on = 1i32;
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    on != 0
}

/// Times the bar was opened; a trim is skipped if the bar was opened since it was scheduled.
static SHOWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn trim_memory() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
        use windows::Win32::System::Threading::GetCurrentProcess;
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
    // glibc keeps what was freed until it's asked
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        unsafe { malloc_trim(0) };
    }
}

/// While hidden, WebView2 drops caches, and `NAP` later the page is suspended: Windows can take its RAM, and nothing in it
/// runs. WebView2 doesn't notice by itself that the window was hidden.
fn webview_memory(w: &WebviewWindow, low: bool) {
    #[cfg(windows)]
    {
        set_awake(w, !low, false);
        if !low {
            return;
        }
        let shown = SHOWN.load(Relaxed);
        let w = w.clone();
        std::thread::spawn(move || {
            std::thread::sleep(NAP); // the page empties itself for the next opening first
            let w2 = w.clone();
            let _ = w.run_on_main_thread(move || {
                if SHOWN.load(Relaxed) == shown && !w2.is_visible().unwrap_or(true) {
                    set_awake(&w2, false, true);
                }
            });
        });
    }
    #[cfg(not(windows))]
    let _ = (w, low);
}

#[cfg(windows)]
const NAP: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(windows)]
fn set_awake(w: &WebviewWindow, awake: bool, suspend: bool) {
    let _ = w.with_webview(move |wv| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::*;
        use windows_core::Interface;
        let c = wv.controller();
        let Ok(v) = c.CoreWebView2() else { return };
        if awake {
            let _ = v.cast::<ICoreWebView2_3>().and_then(|v| v.Resume());
            let _ = c.SetIsVisible(true);
        }
        if let Ok(v) = v.cast::<ICoreWebView2_19>() {
            let _ = v.SetMemoryUsageTargetLevel(if awake { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW });
        }
        if suspend {
            let _ = c.SetIsVisible(false);
            let _ = v.cast::<ICoreWebView2_3>().and_then(|v| v.TrySuspend(None));
        }
    });
}

fn toggle(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    if w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false) {
        hide_bar(&w);
        return;
    }
    actions::remember_window();
    webview_memory(&w, false);
    SHOWN.fetch_add(1, Relaxed);
    if let Some(core) = app.try_state::<Arc<Core>>() {
        let ix = core.files.ix.read().unwrap().clone();
        std::thread::spawn(move || ix.warm()); // page a trimmed index back in while the user starts typing
    }
    // open on the monitor the mouse is on. The width comes from the settings, not from the window: that still has the
    // width of the last time it was shown, and centring by it put a resized bar off to one side.
    let mon = app.cursor_position().ok().and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten()).or_else(|| w.primary_monitor().ok().flatten());
    if let (Some(m), Some(core)) = (mon, app.try_state::<Arc<Core>>()) {
        let look = core.cfg.read().unwrap().look.clone();
        let (mp, ms) = (m.position(), m.size());
        let width = (look.width() * m.scale_factor()).round() as i32;
        let at = PhysicalPosition::new(mp.x + (ms.width as i32 - width) / 2, mp.y + (ms.height as f64 * look.top()) as i32);
        let _ = w.set_position(at);
        let height = w.outer_size().map_or(52, |s| s.height);
        let _ = w.set_size(tauri::PhysicalSize::new(width as u32, height));
        let _ = w.set_position(at); // again: arriving on a monitor with another scale resizes and shifts the window
        #[cfg(windows)]
        {
            let scale = m.scale_factor();
            glass::show(at.x, at.y, width as f32, height as f32, (look.zoom() * scale) as f32, scale as f32, look.animations && animated());
        }
    }
    let _ = w.show();
    let _ = w.set_focus();
    let _ = w.emit("shown", ());
}

/// tray-icon gives up silently if Windows refuses the icon (e.g. at login, before the taskbar is ready), leaving Seek
/// running with no tray icon. Every 10 s: if the shell has no position for it (an icon in the ^ overflow still has one),
/// send our tray window the TaskbarCreated message, whose handler removes and re-adds the icon.
#[cfg(windows)]
fn tray_watchdog(app: AppHandle) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, RegisterWindowMessageW};
    loop {
        std::thread::sleep(std::time::Duration::from_secs(10));
        let Some(tray) = app.tray_by_id("seek") else { continue };
        if let Ok((None, h)) = tray.with_inner_tray_icon(|t| (t.rect(), t.window_handle() as isize)) {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as _)), RegisterWindowMessageW(windows::core::w!("TaskbarCreated")), WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let cfg_dir = app.path().app_config_dir()?;
    let data_dir = app.path().app_data_dir()?;
    std::fs::create_dir_all(&cfg_dir)?;
    std::fs::create_dir_all(&data_dir)?;
    let cfg_path = cfg_dir.join("config.json");
    // a launcher should come back after a reboot; only decided once, the tray toggle wins after that
    if !cfg_path.exists() && !cfg!(debug_assertions) {
        let _ = app.autolaunch().enable();
    }
    let (cfg, broken) = load_or_default::<Config>(&cfg_path, |s| serde_json::from_str(s).ok());
    lang::set(&cfg.lang);
    if let Some(old) = broken {
        use tauri_plugin_dialog::DialogExt;
        app.dialog().message(f("Seek couldn't read your settings file, so it started with the default settings. Your old file is kept here: {0}", &[&old.to_string_lossy()])).title("Seek").show(|_| {});
    }
    let _ = write_whole(&cfg_path, &serde_json::to_string_pretty(&cfg)?); // writes defaults / fills new keys
    let history_path = data_dir.join("history.json");
    let home_path = data_dir.join("home.json");
    let (home, _) = load_or_default(&home_path, |s| serde_json::from_str(s).ok());
    let clips = Arc::new(clip::Clips::default());
    clips.set_on(cfg.clipboard);
    clips.watch();
    let (history, _) = load_or_default(&history_path, History::load);

    let icons_path = data_dir.join("icons.bin");
    icon::load_saved(&icons_path);
    let (lost, journal) = lost::Lost::new(data_dir.join("lost.json"));
    let core = Arc::new(Core {
        files: files::Files::new(data_dir.join("files.idx"), cfg.files, cfg.excluded.clone()),
        content: Arc::new(content::Content::new(data_dir.join("content.db"), cfg.content_dirs.clone(), cfg.excluded.clone(), cfg.reads())),
        apps: RwLock::new(vec![]),
        history: Mutex::new(history),
        history_path,
        home: Mutex::new(home),
        home_path,
        clips,
        storage: storage::Storage::new(data_dir.join("storage.json")),
        convert: Default::default(),
        chats: Default::default(),
        agents: Arc::new(agents::Agents::load(data_dir.join("agents"))),
        lost,
        hotkey_error: Mutex::new(None),
        hotkey_paused: Default::default(),
        update: Mutex::new(None),
        newest: Default::default(),
        cfg_path,
        cfg: RwLock::new(cfg.clone()),
    });
    app.manage(core.clone());
    *core.files.journal.lock().unwrap() = Some(journal);
    core.agents.listen({
        let app = app.handle().clone();
        move |r| {
            if app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false)) {
                let _ = app.emit("agent", ());
            } else {
                agents::Agents::notify(r);
            }
        }
    });
    std::thread::spawn({
        let (core, app) = (core.clone(), app.handle().clone());
        move || loop {
            core.ring();
            let forgot = core.chats.tidy();
            if forgot && !app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(true)) {
                trim_memory();
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });

    core.content.readers.store(cfg.readers(), Relaxed);
    core.files.rebuild();
    if cfg!(windows) {
        core.files.watch();
    } else {
        // Linux needs a watch on every single folder in home: too slow to wait for
        let core = core.clone();
        std::thread::spawn(move || core.files.watch());
    }
    {
        let core = core.clone();
        let cache = data_dir.join("apps.json");
        std::thread::spawn(move || {
            // last time's list first: asking Windows takes seconds
            if let Some(a) = std::fs::read(&cache).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
                *core.apps.write().unwrap() = a;
            }
            apps::keep_fresh(|apps| {
                let _ = std::fs::write(&cache, serde_json::to_vec(&apps).unwrap_or_default());
                let targets = apps.iter().map(|a| a.target.clone()).collect();
                *core.apps.write().unwrap() = apps;
                if core.cfg.read().unwrap().icons {
                    icon::prepare(icons_path.clone(), targets);
                }
            });
        });
    }
    if cfg.reads().contains(&true) {
        core.content.start();
    }

    let _ = set_hotkey(app.handle(), &cfg.hotkey);

    let show = MenuItem::with_id(app, "show", "", true, None::<&str>)?;
    let reindex = MenuItem::with_id(app, "reindex", "", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "", true, None::<&str>)?;
    let auto = CheckMenuItem::with_id(app, "autostart", "", true, app.autolaunch().is_enabled().unwrap_or(false), None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "", true, None::<&str>)?;
    // the installer puts its uninstaller next to seek.exe; a build run from source has none
    let uninstaller = std::env::current_exe()?.with_file_name("uninstall.exe");
    let uninstall = MenuItem::with_id(app, "uninstall", "", uninstaller.is_file(), None::<&str>)?;
    let updates = MenuItem::with_id(app, "update", "", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &reindex, &settings, &auto, &updates, &sep, &uninstall, &quit])?;
    let auto2 = auto.clone();
    app.manage(Tray {
        items: vec![(show, "Show Seek"), (reindex, "Rebuild file index"), (settings, "Settings…"), (uninstall, "Uninstall Seek…"), (quit, "Quit")],
        autostart: auto,
        update: updates,
    });
    tray_texts(app.handle());
    TrayIconBuilder::with_id("seek")
        .icon(app.default_window_icon().cloned().ok_or("no icon")?)
        .tooltip("Seek")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, e| match e.id.as_ref() {
            "show" => toggle(app),
            "reindex" => app.state::<Arc<Core>>().files.rebuild(),
            "settings" => open_settings(app),
            "autostart" => {
                let al = app.autolaunch();
                let on = al.is_enabled().unwrap_or(false);
                let _ = if on { al.disable() } else { al.enable() };
                let _ = auto2.set_checked(!on);
            }
            "quit" => app.exit(0),
            "update" => {
                let pending = app.state::<Arc<Core>>().update.lock().unwrap().clone();
                let Some(r) = pending else { return open_settings_at(app, "about") };
                // on its own thread: this one draws every window
                let app = app.clone();
                std::thread::spawn(move || {
                    let entry = app.state::<Tray>().update.clone();
                    let _ = entry.set_text(t("Downloading…"));
                    let _ = entry.set_enabled(false);
                    let done = update::install(&r);
                    let _ = entry.set_enabled(true);
                    tray_texts(&app);
                    if done.is_err() {
                        open_settings_at(&app, "about");
                    }
                });
            }
            // its window asks whether to delete app data too; Seek quits so its files can be removed
            "uninstall" => {
                if std::process::Command::new(&uninstaller).spawn().is_ok() {
                    app.exit(0);
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                toggle(tray.app_handle());
            }
        })
        .build(app)?;

    #[cfg(windows)]
    if let Some(w) = app.get_webview_window("main") {
        no_frame(&w);
        if let Ok(h) = w.hwnd() {
            glass::init(h.0 as isize);
        }
    }
    #[cfg(windows)]
    {
        let app = app.handle().clone();
        std::thread::spawn(move || tray_watchdog(app));
    }
    {
        let app = app.handle().clone();
        std::thread::spawn(move || update_loop(app));
    }
    if std::env::args().any(|a| a == "--hidden") {
        if let Some(w) = app.get_webview_window("main") {
            webview_memory(&w, true);
        }
        // started at login: trim once the startup rescan is done, unless the bar was opened meanwhile
        let (core, app) = (core.clone(), app.handle().clone());
        std::thread::spawn(move || {
            while core.files.building.load(Relaxed) {
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            std::thread::sleep(std::time::Duration::from_secs(30));
            if SHOWN.load(Relaxed) == 0 {
                trim_memory();
                if let Some(w) = app.get_webview_window("main") {
                    trim_webview(&w);
                }
            }
        });
    }
    if !std::env::args().any(|a| a == "--hidden") {
        toggle(app.handle());
    }
    Ok(())
}

fn main() {
    // child-process mode used by the content indexer, see content::pdf_text_isolated
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--pdf-text") {
        if let Some(p) = args.get(2) {
            use std::io::Write;
            let _ = std::io::stdout().write_all(content::pdf_text(p).as_bytes());
        }
        return;
    }
    if let [_, mode, src, to, dir] = &args[..] {
        if mode == "--convert" {
            return convert::child(src, to, dir);
        }
    }
    // WebKit's GPU path doubles the RAM the bar needs (96 MB instead of 48), and stays blank on some NVIDIA drivers
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") }; // no other thread runs yet
    }
    tauri::Builder::default()
        // opening Seek again (Start Menu, or Seek's own search result) shows Settings;
        // `seek --toggle` (e.g. a desktop keybinding on Wayland) toggles the bar
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|a| a == "--toggle") {
                if let Some(core) = app.try_state::<Arc<Core>>() {
                    *core.hotkey_error.lock().unwrap() = None; // the desktop's own shortcut works, no need to complain
                }
                toggle(app)
            } else {
                open_settings(app)
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _, e| {
                    if e.state() == ShortcutState::Pressed {
                        toggle(app)
                    }
                })
                .build(),
        )
        // <img src="icon://localhost/<path>"> → the real shell icon of that app/file
        .register_asynchronous_uri_scheme_protocol("icon", |_ctx, req, responder| {
            let target = icon::url_decode(req.uri().path().trim_start_matches('/'));
            let preview = req.uri().query() == Some("preview");
            icon::request(target, preview, move |i| {
                let r = tauri::http::Response::builder();
                let res = match i {
                    Some((bytes, mime)) => r.header("Content-Type", mime).header("Cache-Control", if preview { "max-age=60" } else { "max-age=604800" }).body(bytes.to_vec()),
                    None => r.status(404).body(vec![]),
                };
                responder.respond(res.unwrap());
            });
        })
        .invoke_handler(tauri::generate_handler![search, act, page, ask, uninstall_name, drag, dropped, resize, hide, info, settings_get, settings_save, pick_folder, hotkey_pause, set_autostart, maintenance, frame_style, look_get, lang_get, update_check, update_install])
        .on_window_event(|w, e| {
            // Alt+F4 on the bar would destroy the last window and quit Seek; just hide it
            if let (WindowEvent::CloseRequested { api, .. }, "main") = (e, w.label()) {
                api.prevent_close();
                if let Some(w) = w.app_handle().get_webview_window("main") {
                    hide_bar(&w);
                }
            }
            // closed while recording a hotkey: the page can't bring the old one back any more
            if let (WindowEvent::Destroyed, "settings", Some(core)) = (e, w.label(), w.app_handle().try_state::<Arc<Core>>()) {
                let _ = resume_hotkey(w.app_handle(), &core);
            }
            if let (WindowEvent::Focused(false), Some(w)) = (e, w.app_handle().get_webview_window("main").filter(|_| w.label() == "main")) {
                hide_bar(&w);
            }
        })
        .setup(setup)
        .run(tauri::generate_context!())
        .expect("error while running Seek");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quicklinks_and_snippets() {
        let q = |key: &str, name: &str, text: &str| Quick { key: key.into(), name: name.into(), text: text.into() };
        let yt = q("yt", "YouTube", "https://y.com/?q={query}");
        let hit = yt.find("YT rust & go", "yt rust & go").unwrap();
        assert_eq!((hit.kind.as_str(), hit.path.as_str()), ("web", "https://y.com/?q=rust+%26+go"));
        assert_eq!(yt.find("yt", "yt").unwrap().path, "yt ", "completes to the keyword");
        assert_eq!(yt.find("youtu", "youtu").unwrap().kind, "hint", "found by name");
        assert!(yt.find("ytrust", "ytrust").is_none());
        assert_eq!(q("m", "Mail", "https://mail.com").find("m", "m").unwrap().kind, "url");
        assert_eq!(q("sig", "Signature", "Thanks,\nMe https://me.com").find("sig", "sig").unwrap().kind, "snip", "text with a link in it is still text");
        let old: Config = serde_json::from_str(r#"{"hotkey":"Alt+Q"}"#).unwrap();
        assert!(old.home && old.files && old.quicks.len() == 4, "a settings file from before still loads");
        assert_eq!(yt.find("yt cats", "yt cats").unwrap().icon, yt.text, "keeps its logo");
    }

    #[test]
    fn broken_settings_are_kept() {
        let dir = std::env::temp_dir().join("seek-broken-settings");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (file, bad) = (dir.join("config.json"), dir.join("config.json.bad"));
        let load = || load_or_default::<Config>(&file, |s| serde_json::from_str(s).ok());
        assert!(load().1.is_none() && !bad.exists(), "a first start is not an error");
        write_whole(&file, "\u{feff}{\"hotkey\":\"Alt+Q\"}").unwrap();
        assert!(matches!(load(), (c, None) if c.hotkey == "Alt+Q"), "a BOM is fine");
        let typo = r#"{"hotkey":"Alt+Q",}"#;
        write_whole(&file, typo).unwrap();
        assert!(matches!(load(), (c, Some(b)) if c.hotkey == "Alt+Space" && b == bad));
        write_whole(&file, "again").unwrap();
        assert!(load().1.is_some_and(|b| b != bad), "never over the first one");
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), typo);
        write_whole(&file, "{}").unwrap();
        assert!(load().1.is_none() && !dir.join("config.json.tmp").exists());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            write_whole(&file, r#"{"hotkey":"Alt+Q"}"#).unwrap();
            let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
            std::thread::spawn(move || (std::thread::sleep(std::time::Duration::from_millis(300)), drop(lock)));
            assert!(matches!(load(), (c, None) if c.hotkey == "Alt+Q"), "locked for a moment is not broken");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn capitals_dont_matter() {
        assert_eq!(strip("/WIFI home", "/wifi"), Some(" home"));
        assert_eq!(strip("/Wi", "/wifi"), None);
        assert_eq!(strip("/wifi ", "/WI"), Some("fi "));
        assert_eq!(strip("é", "g "), None, "not cut inside a letter");
    }

    #[test]
    fn suggestions_learn() {
        const DAY: u64 = 86400;
        let mut h: Home = serde_json::from_str(r#"{"pins":[],"recent":[{"path":"C:\\\\old.txt"}]}"#).unwrap();
        assert!(h.habits(0).is_empty(), "nothing on a new or updated install");
        let app = |n: &str| item("app", n, "", n, 0);
        h.note(app("once"), DAY);
        assert!(h.habits(DAY).is_empty(), "once is not a habit");
        (0..6).for_each(|d| h.note(app("old habit"), d * DAY));
        (0..3).for_each(|d| h.note(app("sometimes"), d * DAY));
        let names = |h: &Home, t: u64| h.habits(t).iter().map(|i| i.title.clone()).collect::<Vec<_>>();
        assert_eq!(names(&h, 6 * DAY), ["old habit", "sometimes"]);
        (0..4).for_each(|d| h.note(app("new habit"), (60 + d) * DAY));
        assert_eq!(names(&h, 64 * DAY)[0], "new habit", "what's used now beats what was used more, months ago");
        (0..500).for_each(|i| h.note(app(&format!("n{i}")), 65 * DAY));
        assert!(h.used.len() <= 300 && names(&h, 65 * DAY).contains(&"new habit".to_string()), "one-offs never push out a habit");
    }

    #[test]
    fn learns_per_query() {
        let mut h = History::load(r#"{"C:\\x.exe": 3}"#).unwrap();
        assert_eq!(h.opens["C:\\x.exe"], 3, "v1 history still loads");
        h.pick("power".into(), "pwsh");
        h.pick("power".into(), "pwsh");
        let boost = |h: &History, q: &str, key: &str| h.boost(&h.related(q), key);
        assert!(boost(&h, "pow", "pwsh") > boost(&h, "pow", "pptx"), "a prefix of the picked query");
        assert!(boost(&h, "powershell", "pwsh") > 0, "a longer query");
        assert_eq!(boost(&h, "chrome", "pwsh"), 0, "unrelated query");
        (0..999).for_each(|i| h.pick(format!("n{i}"), "x"));
        h.pick("power".into(), "pwsh");
        (0..999).for_each(|i| h.pick(format!("m{i}"), "x"));
        let h = History::load(&serde_json::to_string(&h).unwrap()).unwrap();
        assert_eq!((h.picks.len(), h.picks[0].0.as_str(), h.picks[0].1["pwsh"]), (1000, "power", 3), "the oldest go first, also after a restart");
    }
}

