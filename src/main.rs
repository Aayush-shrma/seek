#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod apps;
mod calc;
mod content;
mod files;
mod icon;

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

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Config {
    hotkey: String,
    /// Folders scanned for text inside images and PDFs.
    content_dirs: Vec<PathBuf>,
    ocr_images: bool,
    index_pdfs: bool,
    web_search: String,
    max_results: usize,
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
    cfg: Config,
    cfg_path: PathBuf,
    files: Arc<files::Files>,
    content: Arc<content::Content>,
    apps: RwLock<Vec<apps::App>>,
    history: Mutex<History>,
    history_path: PathBuf,
    hotkey_error: Mutex<Option<String>>,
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
        let max = self.cfg.max_results;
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
            return vec![item("web", format!("Search the web for \"{}\"", w.trim()), self.cfg.web_search.clone(), format!("{}{}", self.cfg.web_search, actions::url_encode(w.trim())), 0)];
        }

        let mut out = vec![];
        let lq = q.to_lowercase();
        let hist = self.history.lock().unwrap();
        if let Some(v) = calc::eval(q) {
            out.push(item("calc", calc::fmt(v), "Enter to copy the result", calc::fmt(v), 10_000));
        }
        if !q.contains(' ') && q.contains('.') && !q.ends_with('.') && (q.starts_with("http") || q.split('.').next_back().is_some_and(|t| (2..=6).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphabetic()))) && !std::path::Path::new(q).exists() {
            let url = if q.starts_with("http") { q.to_string() } else { format!("https://{q}") };
            out.push(item("url", format!("Open {url}"), "Open in browser", url, 120));
        }
        for a in self.apps.read().unwrap().iter() {
            if let Some(s) = apps::score(&a.lname, &lq) {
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
        if "seek settings config".contains(&lq) && lq.len() >= 4 {
            out.push(item("sys", "Seek: open settings file", self.cfg_path.to_string_lossy(), "config", 200));
        }
        for h in if with_files { self.files.search(q, max) } else { vec![] } {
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
        out.push(item("web", format!("Search the web for \"{q}\""), "Web search", format!("{}{}", self.cfg.web_search, actions::url_encode(q)), -100_000));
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
async fn search(core: State<'_, Arc<Core>>, q: String, files: bool) -> Result<Vec<Item>, String> {
    Ok(core.search(&q, files))
}

#[tauri::command]
async fn act(app: AppHandle, core: State<'_, Arc<Core>>, item: Item, action: String, q: Option<String>) -> Result<(), String> {
    let q = q.unwrap_or_default();
    let p = item.path.as_str();
    let r = match (action.as_str(), item.kind.as_str()) {
        ("open", "calc") | ("copy", _) => actions::copy(p),
        ("open", "sys") => match p {
            "reindex" => Ok(core.files.rebuild()),
            "config" => actions::open(&core.cfg_path.to_string_lossy()),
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
fn resize(window: WebviewWindow, h: f64) {
    let _ = window.set_size(LogicalSize::new(680.0, h.clamp(52.0, 600.0)));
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
        "hotkey": core.cfg.hotkey,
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

fn hide_bar(w: &WebviewWindow) {
    let _ = w.hide();
    webview_memory(w, true);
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
    // open on the monitor the mouse is on, a fifth of the way down
    let mon = app.cursor_position().ok().and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten()).or_else(|| w.primary_monitor().ok().flatten());
    if let (Some(m), Ok(size)) = (mon, w.outer_size()) {
        let (mp, ms) = (m.position(), m.size());
        let x = mp.x + (ms.width as i32 - size.width as i32) / 2;
        let y = mp.y + ms.height as i32 * 27 / 100; // a bit below the top fifth, like Spotlight
        let _ = w.set_position(PhysicalPosition::new(x, y));
    }
    let _ = w.show();
    let _ = w.set_focus();
    let _ = w.emit("shown", ());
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
        cfg_path,
        cfg: cfg.clone(),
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

    match cfg.hotkey.parse::<Shortcut>() {
        Ok(s) => {
            if let Err(e) = app.global_shortcut().register(s) {
                *core.hotkey_error.lock().unwrap() = Some(format!("{} is taken by another app (Flow Launcher / PowerToys?): {e}", cfg.hotkey));
            }
        }
        Err(e) => *core.hotkey_error.lock().unwrap() = Some(format!("Bad hotkey \"{}\": {e}", cfg.hotkey)),
    }

    let show = MenuItem::with_id(app, "show", "Show Seek", true, None::<&str>)?;
    let reindex = MenuItem::with_id(app, "reindex", "Rebuild file index", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Open settings file", true, None::<&str>)?;
    let auto = CheckMenuItem::with_id(app, "autostart", "Start at login", true, app.autolaunch().is_enabled().unwrap_or(false), None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    // the installer puts its uninstaller next to seek.exe; a build run from source has none
    let uninstaller = std::env::current_exe()?.with_file_name("uninstall.exe");
    let uninstall = MenuItem::with_id(app, "uninstall", "Uninstall Seek…", uninstaller.is_file(), None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &reindex, &settings, &auto, &sep, &uninstall, &quit])?;
    let auto2 = auto.clone();
    TrayIconBuilder::new()
        .icon(app.default_window_icon().cloned().ok_or("no icon")?)
        .tooltip("Seek")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, e| match e.id.as_ref() {
            "show" => toggle(app),
            "reindex" => app.state::<Arc<Core>>().files.rebuild(),
            "settings" => {
                let _ = actions::open(&app.state::<Arc<Core>>().cfg_path.to_string_lossy());
            }
            "autostart" => {
                let al = app.autolaunch();
                let on = al.is_enabled().unwrap_or(false);
                let _ = if on { al.disable() } else { al.enable() };
                let _ = auto2.set_checked(!on);
            }
            "quit" => app.exit(0),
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
    if std::env::args().any(|a| a == "--hidden") {
        if let Some(w) = app.get_webview_window("main") {
            webview_memory(&w, true);
        }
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
        // a second launch (e.g. a desktop keybinding on Wayland running `seek`) toggles the bar
        .plugin(tauri_plugin_single_instance::init(|app, _, _| toggle(app)))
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
        .invoke_handler(tauri::generate_handler![search, act, resize, hide, info])
        .on_window_event(|w, e| {
            if let (WindowEvent::Focused(false), Some(w)) = (e, w.app_handle().get_webview_window("main")) {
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
