#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod apps;
mod calc;
mod content;
mod files;
mod icon;
mod update;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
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
    /// Folders scanned for text inside images and PDFs.
    content_dirs: Vec<PathBuf>,
    ocr_images: bool,
    index_pdfs: bool,
    web_search: String,
    max_results: usize,
    look: Look,
    auto_check_updates: bool,
    auto_install_updates: bool,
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
            "compact" => 600.0,
            "large" => 780.0,
            _ => 680.0,
        }
    }
    /// Page zoom of the bar (= ZOOM in the settings page's preview).
    fn zoom(&self) -> f64 {
        match self.size.as_str() {
            "compact" => 0.92,
            "large" => 1.12,
            _ => 1.0,
        }
    }
    /// Top of the bar, as a share of the screen height.
    fn top(&self) -> f64 {
        match self.position.as_str() {
            "high" => 0.18,
            "center" => 0.36,
            _ => 0.27,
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
            ocr_images: true,
            index_pdfs: true,
            web_search: "https://www.google.com/search?q=".into(),
            max_results: 40,
            look: Look::default(),
            auto_check_updates: true,
            auto_install_updates: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Item {
    kind: String, // app file dir img pdf calc web url shell sys hint info
    title: String,
    sub: String,
    path: String,
    score: i32,
    confirm: bool,
}

/// What the user opens: overall, and per typed query, so "power" learns to mean PowerShell.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)] // so a v1 file (a bare map) falls through to the old format
struct History {
    #[serde(default)]
    opens: HashMap<String, u32>,
    /// query → target → times picked. shortcut: grows with every distinct query; prune old ones if it ever gets big
    #[serde(default)]
    picks: HashMap<String, HashMap<String, u32>>,
}

impl History {
    fn load(s: &str) -> Self {
        // v1 files were just the `opens` map
        serde_json::from_str(s).ok().or_else(|| serde_json::from_str(s).ok().map(|opens| History { opens, ..Default::default() })).unwrap_or_default()
    }

    /// Ranking boost for `key` while `lq` is typed: picks made with a related query (one a prefix of the other) count most.
    fn boost(&self, lq: &str, key: &str) -> i32 {
        let picked: u32 = self.picks.iter().filter(|(sq, _)| sq.starts_with(lq) || (sq.len() >= 2 && lq.starts_with(sq.as_str()))).filter_map(|(_, m)| m.get(key)).sum();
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
    hotkey_error: Mutex<Option<String>>,
    /// The latest keystroke the UI searched for (its `seq`); older file searches are skipped.
    newest: std::sync::atomic::AtomicU64,
    /// A newer release found by the background check.
    update: Mutex<Option<update::Release>>,
}

fn item(kind: &str, title: impl Into<String>, sub: impl Into<String>, path: impl Into<String>, score: i32) -> Item {
    Item { kind: kind.into(), title: title.into(), sub: sub.into(), path: path.into(), score, confirm: false }
}

const COMMANDS: &[(&str, &str)] = &[
    ("/img ", "Search text inside images (OCR)"),
    ("/pdf ", "Search text inside PDFs"),
    ("> ", "Run a PowerShell command"),
    ("g ", "Search the web"),
];

impl Core {
    /// `with_files: false` answers instantly (apps, calc, commands); the UI then asks again with files.
    fn search(&self, raw: &str, with_files: bool) -> Vec<Item> {
        let q = raw.trim();
        let (max, web_search) = {
            let c = self.cfg.read().unwrap();
            (c.max_results, c.web_search.clone())
        };
        if q.is_empty() {
            return vec![];
        }
        for (cmd, kind) in [("/img", "img"), ("/pdf", "pdf")] {
            if let Some(rest) = q.strip_prefix(cmd).filter(|r| r.is_empty() || r.starts_with(' ')) {
                // empty query lists the newest files that contain text
                let hits = self.content.search(rest.trim(), kind, max);
                let status = self.content.status.lock().unwrap().clone();
                if hits.is_empty() {
                    return vec![item("info", if rest.trim().is_empty() { "Nothing with text indexed yet" } else { "No matches" }, status, "", 0)];
                }
                let mut out: Vec<Item> = hits
                    .into_iter()
                    .map(|h| {
                        let name = PathBuf::from(&h.path).file_name().unwrap_or_default().to_string_lossy().to_string();
                        item(kind, name, h.snippet, h.path, 0)
                    })
                    .collect();
                out.push(item("info", status, "", "", 0));
                return out;
            }
        }
        if q.starts_with('/') && !q[1..].contains(['/', ' ']) {
            return COMMANDS.iter().filter(|(c, _)| c.starts_with(q)).map(|(c, d)| item("hint", c.trim(), *d, *c, 0)).collect();
        }
        if let Some(cmd) = raw.trim_start().strip_prefix('>') {
            let cmd = cmd.trim();
            return vec![item("shell", if cmd.is_empty() { "Type a command to run" } else { cmd }, if cfg!(windows) { "Run in PowerShell" } else { "Run in terminal" }, cmd, 0)];
        }
        if let Some(w) = raw.trim_start().strip_prefix("g ") {
            return vec![item("web", format!("Search the web for \"{}\"", w.trim()), web_search.clone(), format!("{}{}", web_search, actions::url_encode(w.trim())), 0)];
        }

        let mut out = vec![];
        let lq = q.to_lowercase();
        // before taking `history`: a slow file search must not hold the lock the next keystroke needs
        let file_hits = if with_files { self.files.search(q, max) } else { vec![] };
        let hist = self.history.lock().unwrap();
        if let Some(v) = calc::eval(q) {
            out.push(item("calc", calc::fmt(v), "Enter to copy the result", calc::fmt(v), 10_000));
        }
        if !q.contains(' ') && q.contains('.') && !q.ends_with('.') && (q.starts_with("http") || q.split('.').next_back().is_some_and(|t| (2..=6).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphabetic()))) && !std::path::Path::new(q).exists() {
            let url = if q.starts_with("http") { q.to_string() } else { format!("https://{q}") };
            out.push(item("url", format!("Open {url}"), "Open in browser", url, 120));
        }
        for a in self.apps.read().unwrap().iter() {
            if let Some(s) = a.score(&lq) {
                // apps beat files only on a real match; scattered letters ("goon" in "pgAdmin documentation") don't
                let base = if s > 70 { 300 } else { 0 };
                out.push(item("app", &a.name, "", &a.target, base + s + hist.boost(&lq, &a.target)));
            }
        }
        for (title, id, confirm) in actions::SYSTEM {
            if let Some(s) = apps::score(&title.to_lowercase(), &lq).filter(|s| *s >= 95) {
                out.push(Item { confirm: *confirm, ..item("sys", *title, "System command", *id, 250 + s) });
            }
        }
        if "seek reindex".contains(&lq) && lq.len() >= 4 {
            out.push(item("sys", "Seek: rebuild file index", "Rescan all drives", "reindex", 200));
        }
        if "seek settings preferences options".split(' ').any(|w| w.starts_with(&lq) || lq.starts_with(w)) && lq.len() >= 3 {
            out.push(item("sys", "Seek Settings", "Folders for /img and /pdf, hotkey, start at login…", "settings", 260));
        }
        for h in file_hits {
            let p = h.path.to_string_lossy().to_string();
            let sub = h.path.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
            let name = h.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.clone());
            let b = hist.boost(&lq, &p);
            out.push(item(if h.dir { "dir" } else { "file" }, name, sub, p, h.score + b));
        }
        out.sort_by_key(|i| -i.score);
        out.truncate(max);
        if self.files.building.load(Relaxed) && self.files.ix.read().unwrap().len() == 0 {
            out.push(item("info", format!("Indexing files… {} so far", self.files.progress.load(Relaxed)), "First scan takes a minute; later starts are instant", "", 0));
        }
        out.push(item("web", format!("Search the web for \"{q}\""), "Web search", format!("{}{}", web_search, actions::url_encode(q)), -100_000));
        out
    }

    fn remember(&self, key: &str, q: &str) {
        let mut h = self.history.lock().unwrap();
        *h.opens.entry(key.to_string()).or_default() += 1;
        let q = q.trim().to_lowercase();
        if !q.is_empty() && !q.starts_with(['/', '>']) {
            *h.picks.entry(q).or_default().entry(key.to_string()).or_default() += 1;
        }
        if let Ok(s) = serde_json::to_string(&*h) {
            let _ = std::fs::write(&self.history_path, s);
        }
    }
}

#[tauri::command]
async fn search(core: State<'_, Arc<Core>>, q: String, files: bool, seq: u64) -> Result<Vec<Item>, String> {
    core.newest.fetch_max(seq, Relaxed);
    if !files {
        return Ok(core.search(&q, false));
    }
    // off the async workers: on a PC with few cores, slow file searches would otherwise block the next keystroke's answer
    let core = core.inner().clone();
    let run = move || if seq < core.newest.load(Relaxed) { vec![] } else { core.search(&q, true) }; // the UI drops outdated answers anyway
    tauri::async_runtime::spawn_blocking(run).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn act(app: AppHandle, core: State<'_, Arc<Core>>, item: Item, action: String, q: Option<String>) -> Result<(), String> {
    let q = q.unwrap_or_default();
    let p = item.path.as_str();
    let r = match (action.as_str(), item.kind.as_str()) {
        ("open", "calc") | ("copy", _) => actions::copy(p),
        ("open", "sys") => match p {
            "reindex" => Ok(core.files.rebuild()),
            "settings" => Ok(open_settings(&app)),
            _ => actions::system(p),
        },
        ("open", "shell") => actions::terminal(&dirs::home_dir().unwrap_or_default(), Some(p)),
        ("open", _) => {
            core.remember(p, &q);
            actions::open(p)
        }
        ("admin", _) => {
            core.remember(p, &q);
            actions::run_admin(p)
        }
        ("folder", _) => actions::reveal(p),
        ("terminal", _) => actions::terminal_at(p),
        ("copy_path", _) => actions::copy(p),
        ("copy_name", _) => actions::copy(&item.title),
        ("openwith", _) => actions::open_with(p),
        ("trash", _) => actions::trash(p),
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

#[tauri::command]
fn resize(window: WebviewWindow, core: State<'_, Arc<Core>>, h: f64) {
    let (width, zoom) = {
        let c = core.cfg.read().unwrap();
        (c.look.width(), c.look.zoom())
    };
    let _ = window.set_size(LogicalSize::new(width, (h * zoom).clamp(40.0, 760.0)));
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
        "files": files,
        "content": core.content.status.lock().unwrap().clone(),
        "hotkey": core.cfg.read().unwrap().hotkey,
        "hotkeyError": core.hotkey_error.lock().unwrap().clone(),
    })
}

/// Windows draws a light 1px frame (plus a white resize rim at high DPI) around borderless windows
/// when the system app theme is light; make the frame dark and the corners round.
#[cfg(windows)]
fn dark_frame(w: &WebviewWindow) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    let Ok(h) = w.hwnd() else { return };
    let hwnd = HWND(h.0 as _);
    let dark: u32 = 1;
    let border: u32 = 0x003a3a3a; // COLORREF 0x00BBGGRR
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND as *const _ as _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
    }
}

fn hex_rgb(h: &str) -> Option<(u8, u8, u8)> {
    let h = h.trim_start_matches('#');
    let n = u32::from_str_radix(h.get(..6)?, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// The window around the page follows the theme: light/dark title & frame, background (no white flash), corners, border.
#[tauri::command]
fn frame_style(window: WebviewWindow, core: State<'_, Arc<Core>>, bg: String, border: String, light: bool, system: bool, shape: String) {
    if window.label() == "main" {
        let _ = window.set_zoom(core.cfg.read().unwrap().look.zoom());
    }
    let _ = window.set_theme(if system { None } else if light { Some(tauri::Theme::Light) } else { Some(tauri::Theme::Dark) });
    if let Some((r, g, b)) = hex_rgb(&bg) {
        let _ = window.set_background_color(Some(tauri::window::Color(r, g, b, 255)));
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::*;
        let Ok(h) = window.hwnd() else { return };
        let hwnd = HWND(h.0 as _);
        let dark: u32 = (!light) as u32;
        let corner = match shape.as_str() {
            "square" => DWMWCP_DONOTROUND,
            "small" => DWMWCP_ROUNDSMALL,
            _ => DWMWCP_ROUND,
        };
        let border = hex_rgb(&border).map(|(r, g, b)| (b as u32) << 16 | (g as u32) << 8 | r as u32).unwrap_or(0x003a3a3a); // COLORREF is BGR
        unsafe {
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
            if window.label() == "main" {
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (border, shape);
}

#[tauri::command]
fn look_get(core: State<'_, Arc<Core>>) -> Look {
    core.cfg.read().unwrap().look.clone()
}

/// Check GitHub for a newer Seek. Remembers it for the tray and for auto-install.
fn check_update(app: &AppHandle) -> Result<Option<update::Release>, String> {
    let version = update::latest()?;
    let newer = update::is_newer(&version, env!("CARGO_PKG_VERSION")).then(|| update::Release { notes: update::notes(&version), version });
    *app.state::<Arc<Core>>().update.lock().unwrap() = newer.clone();
    if let (Some(r), Some(item)) = (&newer, app.try_state::<UpdateItem>()) {
        let _ = item.0.set_text(format!("Install update {}…", r.version));
    }
    Ok(newer)
}

/// The tray's update entry, renamed when an update is found.
struct UpdateItem(MenuItem<tauri::Wry>);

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

const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --disable-gpu"; // = tauri.conf.json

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
            .title("Seek Settings")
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

/// Make `hotkey` the global shortcut, replacing the current one.
fn set_hotkey(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    let s: Shortcut = hotkey.parse().map_err(|e| format!("\"{hotkey}\" isn't a valid shortcut: {e}"))?;
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    gs.register(s).map_err(|e| format!("{hotkey} is taken by another app (Flow Launcher, PowerToys…?): {e}"))
}

#[tauri::command]
fn settings_get(app: AppHandle, core: State<'_, Arc<Core>>) -> serde_json::Value {
    let (img, pdf) = core.content.counts();
    serde_json::json!({
        "cfg": *core.cfg.read().unwrap(),
        "autostart": app.autolaunch().is_enabled().unwrap_or(false),
        "files": core.files.ix.read().unwrap().len(),
        "indexingFiles": core.files.building.load(Relaxed),
        "images": img,
        "pdfs": pdf,
        "content": core.content.status.lock().unwrap().clone(),
        "hotkeyError": core.hotkey_error.lock().unwrap().clone(),
        "version": env!("CARGO_PKG_VERSION"),
        "learned": core.history.lock().unwrap().picks.len(),
        "update": core.update.lock().unwrap().clone(),
    })
}

/// Apply and save settings. A hotkey that can't be registered is refused and the old one kept.
#[tauri::command]
fn settings_save(app: AppHandle, core: State<'_, Arc<Core>>, cfg: Config) -> Result<(), String> {
    let old = core.cfg.read().unwrap().clone();
    if cfg.hotkey != old.hotkey {
        if let Err(e) = set_hotkey(&app, &cfg.hotkey) {
            let _ = set_hotkey(&app, &old.hotkey);
            return Err(e);
        }
        *core.hotkey_error.lock().unwrap() = None;
    }
    if cfg.content_dirs != old.content_dirs || cfg.ocr_images != old.ocr_images || cfg.index_pdfs != old.index_pdfs {
        core.content.configure(cfg.content_dirs.clone(), cfg.ocr_images, cfg.index_pdfs);
    }
    std::fs::write(&core.cfg_path, serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let look_changed = cfg.look != old.look;
    *core.cfg.write().unwrap() = cfg.clone();
    if look_changed {
        let _ = app.emit("look", &cfg.look);
    }
    Ok(())
}

#[tauri::command]
async fn pick_folder(window: WebviewWindow) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    window.dialog().file().set_title("Add a folder for /img and /pdf").set_parent(&window).blocking_pick_folder().and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().into_owned())
}

/// While the user records a new shortcut, the current one must not fire (and toggle the bar).
#[tauri::command]
fn hotkey_pause(app: AppHandle, core: State<'_, Arc<Core>>, on: bool) -> Result<(), String> {
    if on {
        app.global_shortcut().unregister_all().map_err(|e| e.to_string())
    } else {
        set_hotkey(&app, &core.cfg.read().unwrap().hotkey)
    }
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
            let mut h = core.history.lock().unwrap();
            *h = History::default();
            std::fs::write(&core.history_path, "{}").map_err(|e| e.to_string())?;
        }
        "config" => actions::open(&core.cfg_path.to_string_lossy())?,
        "github" => actions::open("https://github.com/Aayush-shrma/seek")?,
        _ => return Err(format!("unknown: {what}")),
    }
    Ok(())
}

fn hide_bar(w: &WebviewWindow) {
    let _ = w.hide();
    webview_memory(w, true);
    // after a while in the tray, hand Seek's RAM (mostly the file index) back to Windows; `toggle` warms it again
    let shown = SHOWN.load(Relaxed);
    let w = w.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(30));
        if SHOWN.load(Relaxed) == shown && !w.is_visible().unwrap_or(true) {
            trim_memory();
        }
    });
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
}

/// While hidden, WebView2 may drop caches and trim its processes (~175 MB → a fraction); normal again when shown.
fn webview_memory(w: &WebviewWindow, low: bool) {
    #[cfg(windows)]
    let _ = w.with_webview(move |wv| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::*;
        use windows_core::Interface;
        if let Ok(v) = wv.controller().CoreWebView2().and_then(|c| c.cast::<ICoreWebView2_19>()) {
            let _ = v.SetMemoryUsageTargetLevel(if low { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL });
        }
    });
    #[cfg(not(windows))]
    let _ = (w, low);
}

fn toggle(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    if w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false) {
        hide_bar(&w);
        return;
    }
    webview_memory(&w, false);
    SHOWN.fetch_add(1, Relaxed);
    if let Some(core) = app.try_state::<Arc<Core>>() {
        let ix = core.files.ix.read().unwrap().clone();
        std::thread::spawn(move || ix.warm()); // page a trimmed index back in while the user starts typing
    }
    // open on the monitor the mouse is on, a fifth of the way down
    let mon = app.cursor_position().ok().and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten()).or_else(|| w.primary_monitor().ok().flatten());
    if let (Some(m), Ok(size)) = (mon, w.outer_size()) {
        let (mp, ms) = (m.position(), m.size());
        let x = mp.x + (ms.width as i32 - size.width as i32) / 2;
        let top = app.try_state::<Arc<Core>>().map(|c| c.cfg.read().unwrap().look.top()).unwrap_or(0.27);
        let y = mp.y + (ms.height as f64 * top) as i32;
        let _ = w.set_position(PhysicalPosition::new(x, y));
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
    let cfg: Config = std::fs::read_to_string(&cfg_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let _ = std::fs::write(&cfg_path, serde_json::to_string_pretty(&cfg)?); // writes defaults / fills new keys
    let history_path = data_dir.join("history.json");
    let history = History::load(&std::fs::read_to_string(&history_path).unwrap_or_default());

    let core = Arc::new(Core {
        files: files::Files::new(data_dir.join("files.idx")),
        content: Arc::new(content::Content::new(data_dir.join("content.db"), cfg.content_dirs.clone(), cfg.ocr_images, cfg.index_pdfs)),
        apps: RwLock::new(vec![]),
        history: Mutex::new(history),
        history_path,
        hotkey_error: Mutex::new(None),
        update: Mutex::new(None),
        newest: Default::default(),
        cfg_path,
        cfg: RwLock::new(cfg.clone()),
    });
    app.manage(core.clone());

    core.files.rebuild();
    core.files.watch();
    {
        let core = core.clone();
        std::thread::spawn(move || *core.apps.write().unwrap() = apps::load());
    }
    if cfg.ocr_images || cfg.index_pdfs {
        core.content.start();
    }

    if let Err(e) = set_hotkey(app.handle(), &cfg.hotkey) {
        *core.hotkey_error.lock().unwrap() = Some(e);
    }

    let show = MenuItem::with_id(app, "show", "Show Seek", true, None::<&str>)?;
    let reindex = MenuItem::with_id(app, "reindex", "Rebuild file index", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
    let auto = CheckMenuItem::with_id(app, "autostart", "Start at login", true, app.autolaunch().is_enabled().unwrap_or(false), None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    // the installer puts its uninstaller next to seek.exe; a build run from source has none
    let uninstaller = std::env::current_exe()?.with_file_name("uninstall.exe");
    let uninstall = MenuItem::with_id(app, "uninstall", "Uninstall Seek…", uninstaller.is_file(), None::<&str>)?;
    let updates = MenuItem::with_id(app, "update", "Check for updates…", true, None::<&str>)?;
    app.manage(UpdateItem(updates.clone()));
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &reindex, &settings, &auto, &updates, &sep, &uninstall, &quit])?;
    let auto2 = auto.clone();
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
                match pending {
                    Some(r) if update::install(&r).is_ok() => {}
                    _ => open_settings_at(app, "about"),
                }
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
        dark_frame(&w);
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
        let core = core.clone();
        std::thread::spawn(move || {
            while core.files.building.load(Relaxed) {
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            std::thread::sleep(std::time::Duration::from_secs(30));
            if SHOWN.load(Relaxed) == 0 {
                trim_memory();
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
    tauri::Builder::default()
        // opening Seek again (Start Menu, or Seek's own search result) shows Settings;
        // `seek --toggle` (e.g. a desktop keybinding on Wayland) toggles the bar
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|a| a == "--toggle") {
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
            std::thread::spawn(move || {
                let res = match icon::get(&target) {
                    Some((bytes, mime)) => tauri::http::Response::builder().header("Content-Type", mime).header("Cache-Control", "max-age=604800").body(bytes),
                    None => tauri::http::Response::builder().status(404).body(vec![]),
                };
                responder.respond(res.unwrap());
            });
        })
        .invoke_handler(tauri::generate_handler![search, act, resize, hide, info, settings_get, settings_save, pick_folder, hotkey_pause, set_autostart, maintenance, frame_style, look_get, update_check, update_install])
        .on_window_event(|w, e| {
            // Alt+F4 on the bar would destroy the last window and quit Seek; just hide it
            if let (WindowEvent::CloseRequested { api, .. }, "main") = (e, w.label()) {
                api.prevent_close();
                let _ = w.hide();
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
    fn learns_per_query() {
        let mut h = History::load(r#"{"C:\\x.exe": 3}"#);
        assert_eq!(h.opens["C:\\x.exe"], 3, "v1 history still loads");
        h.picks.entry("power".into()).or_default().insert("pwsh".into(), 2);
        assert!(h.boost("pow", "pwsh") > h.boost("pow", "pptx"), "a prefix of the picked query");
        assert!(h.boost("powershell", "pwsh") > 0, "a longer query");
        assert_eq!(h.boost("chrome", "pwsh"), 0, "unrelated query");
    }
}

