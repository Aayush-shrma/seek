//! Things you can do to a result: open, run as admin, reveal, terminal, copy, trash, system commands.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

type R = Result<(), String>;

fn spawn(c: &mut Command) -> R {
    c.spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn open(target: &str) -> R {
    if target.starts_with("shell:") {
        return spawn(Command::new("explorer.exe").arg(target));
    }
    #[cfg(not(windows))]
    if target.ends_with(".desktop") {
        return launch_desktop(target);
    }
    open::that_detached(target).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn launch_desktop(path: &str) -> R {
    if spawn(Command::new("gio").args(["launch", path])).is_ok() {
        return Ok(());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let exec = text.lines().find_map(|l| l.strip_prefix("Exec=")).ok_or("no Exec line")?;
    // drop %f %U ... field codes
    let cmd: String = exec.split_whitespace().filter(|w| !w.starts_with('%')).collect::<Vec<_>>().join(" ");
    spawn(Command::new("sh").args(["-c", &cmd]))
}

pub fn run_admin(target: &str) -> R {
    #[cfg(windows)]
    {
        use windows::core::{w, HSTRING, PCWSTR};
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let r = unsafe { ShellExecuteW(None, w!("runas"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        if r.0 as isize > 32 { Ok(()) } else { Err("cancelled or failed".into()) }
    }
    #[cfg(not(windows))]
    {
        spawn(Command::new("pkexec").arg(target))
    }
}

pub fn reveal(target: &str) -> R {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        spawn(Command::new("explorer.exe").raw_arg(format!("/select,\"{target}\"")))
    }
    #[cfg(not(windows))]
    {
        // shortcut: opens the parent folder without selecting the file; use FileManager1 D-Bus ShowItems for selection
        let parent = Path::new(target).parent().ok_or("no parent")?;
        open::that_detached(parent).map_err(|e| e.to_string())
    }
}

/// Folder of a file, or the folder itself.
fn dir_of(target: &str) -> &Path {
    let p = Path::new(target);
    if p.is_dir() { p } else { p.parent().unwrap_or(p) }
}

/// Open a terminal in `dir`, optionally running `cmd` and staying open.
pub fn terminal(dir: &Path, cmd: Option<&str>) -> R {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // PowerShell 7 if installed, else the built-in Windows PowerShell
        let ps = if std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pwsh.exe").is_file())) { "pwsh.exe" } else { "powershell.exe" };
        // readable, never -EncodedCommand: antivirus treats hidden commands as malware
        let args = cmd.map_or(vec!["-NoExit"], |c| vec!["-NoExit", "-Command", c]);
        // a command skips wt.exe, which splits it at `;`; Windows still shows it in the default terminal
        if cmd.is_none() && Command::new("wt.exe").arg("-d").arg(dir).arg(ps).args(&args).spawn().is_ok() {
            return Ok(());
        }
        let mut c = Command::new(ps);
        c.current_dir(dir).creation_flags(0x10).args(&args); // CREATE_NEW_CONSOLE
        spawn(&mut c)
    }
    #[cfg(not(windows))]
    {
        let env_term = std::env::var("TERMINAL").ok();
        let list = ["x-terminal-emulator", "gnome-terminal", "konsole", "xfce4-terminal", "kitty", "alacritty", "wezterm", "foot", "xterm"];
        for t in env_term.as_deref().into_iter().chain(list) {
            let mut c = Command::new(t);
            c.current_dir(dir);
            if let Some(cmd) = cmd {
                let sh = format!("{cmd}; exec \"${{SHELL:-sh}}\"");
                if t == "gnome-terminal" { c.args(["--", "sh", "-c", &sh]) } else { c.args(["-e", "sh", "-c", &sh]) };
            }
            if c.spawn().is_ok() {
                return Ok(());
            }
        }
        Err("no terminal emulator found (set $TERMINAL)".into())
    }
}

pub fn terminal_at(target: &str) -> R {
    terminal(dir_of(target), None)
}

pub fn open_with(target: &str) -> R {
    #[cfg(windows)]
    {
        spawn(Command::new("rundll32.exe").arg("shell32.dll,OpenAs_RunDLL").arg(target))
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Err("Open with is Windows-only for now".into())
    }
}

/// Must run on a thread with a message loop (the UI thread), or the dialog closes at once.
pub fn properties(target: &str) -> R {
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::UI::Shell::{SHObjectProperties, SHOP_FILEPATH};
        if unsafe { SHObjectProperties(None, SHOP_FILEPATH, &HSTRING::from(target), PCWSTR::null()) }.as_bool() { Ok(()) } else { Err("could not open properties".into()) }
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Err("Properties is Windows-only for now".into())
    }
}

/// Pin to Explorer's Quick Access (files go to Favorites on Windows 11); GTK bookmarks on Linux.
pub fn quick_access(target: &str) -> R {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // path goes through an env var so no quoting of it inside the script is needed
        let script = "$p=$env:SEEK_PIN; $sh=New-Object -ComObject Shell.Application; \
            if (Test-Path -LiteralPath $p -PathType Container) { $sh.Namespace($p).Self.InvokeVerb('pintohome') } \
            else { $sh.Namespace((Split-Path -LiteralPath $p)).ParseName((Split-Path -LiteralPath $p -Leaf)).InvokeVerb('pintohome') }";
        spawn(Command::new("powershell.exe").env("SEEK_PIN", target).args(["-NoProfile", "-NonInteractive", "-Command", script]).creation_flags(0x0800_0000))
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        let dir = dir_of(target);
        let file = dirs::config_dir().ok_or("no config dir")?.join("gtk-3.0/bookmarks");
        let _ = std::fs::create_dir_all(file.parent().unwrap());
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file).map_err(|e| e.to_string())?;
        writeln!(f, "file://{}", dir.display()).map_err(|e| e.to_string())
    }
}

/// Drives, and the folders Windows, programs or the user's files live in (or anything above them).
fn vital(p: &Path) -> bool {
    let low = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    let keep = ["SystemRoot", "USERPROFILE", "HOME", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"];
    p.parent().is_none() || keep.iter().filter_map(std::env::var_os).any(|k| Path::new(&low(Path::new(&k))).starts_with(low(p)))
}

/// Delete a file or folder: to the Recycle Bin, or for good. Blocks until done.
pub fn delete(target: &str, for_good: bool) -> R {
    let p = Path::new(target);
    if vital(p) {
        return Err("Seek won't delete that: Windows and your files live in it".into());
    }
    let gone = || std::fs::symlink_metadata(p).is_err();
    if gone() {
        return Err("It's already gone".into());
    }
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::System::Com::*;
        use windows::Win32::UI::Shell::*;
        // Windows' own file operation: asks for administrator rights, says which app has a file open, shows progress
        let mut flags = FOFX_SHOWELEVATIONPROMPT;
        if !for_good {
            // the warning is for drives without a Recycle Bin
            flags |= FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_WANTNUKEWARNING | FOF_NOCONFIRMATION;
        } else if !p.is_dir() {
            flags |= FOF_NOCONFIRMATION; // the bar asked; a whole folder gets Windows' question too
        }
        let path = HSTRING::from(target);
        // its own thread: COM's mode belongs to the thread
        let r = std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(flags)?;
            let item: IShellItem = SHCreateItemFromParsingName(&path, None)?;
            op.DeleteItem(&item, None)?;
            op.PerformOperations()
        });
        r.join().map_err(|_| "Couldn't delete it")?.map_err(|e| e.message().to_string())?;
    }
    #[cfg(not(windows))]
    if !for_good {
        trash::delete(p).map_err(|e| e.to_string())?;
    } else if p.is_dir() && !p.is_symlink() {
        std::fs::remove_dir_all(p).map_err(|e| e.to_string())?;
    } else {
        std::fs::remove_file(p).map_err(|e| e.to_string())?;
    }
    if gone() { Ok(()) } else { Err("It wasn't deleted".into()) }
}

/// Drag a file, app or text out of the bar into another window. Returns when it's dropped; true if something took it.
/// Must run on the UI thread while the mouse button is down.
#[cfg(windows)]
pub fn drag(hwnd: isize, path: Option<&str>, text: &str) -> Result<bool, String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{HGLOBAL, HWND};
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::{IDropSource, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK};
    use windows::Win32::UI::Shell::*;
    let go = || unsafe {
        let data: IDataObject = match path {
            Some(p) => {
                let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(p), None)?;
                item.BindToHandler(None, &BHID_DataObject)?
            }
            None => {
                let data: IDataObject = SHCreateDataObject(None, None, None)?;
                let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
                let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
                std::ptr::copy_nonoverlapping(wide.as_ptr(), GlobalLock(mem) as *mut u16, wide.len());
                let _ = GlobalUnlock(mem);
                let format = FORMATETC { cfFormat: CF_UNICODETEXT.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
                let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: mem }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
                data.SetData(&format, &medium, true)?; // true: it owns the memory now
                data
            }
        };
        // never a move: dragging a search result must not take the file out of its folder
        SHDoDragDrop(Some(HWND(hwnd as _)), &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_LINK)
    };
    go().map(|e| e.0 != 0).map_err(|e: windows::core::Error| e.message().to_string())
}

// Linux X11 clears the clipboard when its owner is dropped, so keep one alive.
static CLIP: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

pub fn copy(text: &str) -> R {
    let mut g = CLIP.lock().unwrap();
    if g.is_none() {
        *g = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
    }
    g.as_mut().unwrap().set_text(text.to_string()).map_err(|e| e.to_string())
}

/// Copy a password: kept out of Windows' clipboard history and cloud sync, and out of `/clip`.
#[cfg(windows)]
pub fn copy_secret(text: &str) -> R {
    use arboard::SetExtWindows;
    let mut c = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    c.set().exclude_from_monitoring().exclude_from_cloud().exclude_from_history().text(text).map_err(|e| e.to_string())
}

/// The window the user was in before the bar opened: where `paste` goes.
#[cfg(windows)]
static BEFORE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Call right before the bar shows.
pub fn remember_window() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        BEFORE.store(GetForegroundWindow().0 as isize, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Copy `text`, then press Ctrl+V in the window the user came from. If that window can't be reached, it stays copied.
pub fn paste(text: &str) -> R {
    copy(text)?;
    #[cfg(windows)]
    std::thread::spawn(|| unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
        let to = HWND(BEFORE.load(std::sync::atomic::Ordering::Relaxed) as _);
        if to.is_invalid() {
            return;
        }
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let held = modifier_held();
            if GetForegroundWindow() != to {
                let _ = SetForegroundWindow(to);
            } else if !held {
                std::thread::sleep(std::time::Duration::from_millis(30)); // let it put the cursor back in its text box
                press(&[VK_CONTROL, VK_V]);
                return;
            }
        }
    });
    Ok(())
}

/// E.g. Alt of Alt+2 still down: Ctrl+V would become Ctrl+Alt+V.
#[cfg(windows)]
fn modifier_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    [VK_MENU, VK_SHIFT, VK_CONTROL, VK_LWIN, VK_RWIN].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0)
}

/// Press these keys together, then let go in reverse.
#[cfg(windows)]
fn press(keys: &[windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY]) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let key = |k: &VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: *k, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
    };
    let all: Vec<INPUT> = keys.iter().map(|k| key(k, false)).chain(keys.iter().rev().map(|k| key(k, true))).collect();
    unsafe { SendInput(&all, std::mem::size_of::<INPUT>() as i32) };
}

/// The question in a ChatGPT link, still encoded. None for any other link.
fn chatgpt_question(url: &str) -> Option<String> {
    let (_, params) = url.strip_prefix("https://chatgpt.com/")?.split_once('?')?;
    let q = params.split('&').find_map(|p| p.strip_prefix("q="))?;
    Some(q.split('+').filter(|w| !w.is_empty()).collect::<Vec<_>>().join("+")).filter(|q| !q.is_empty())
}

/// What's in a text box, encoded the way `chatgpt_question` is.
fn encode_box(text: &str) -> String {
    url_encode(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// ChatGPT fills its box from the link but leaves sending to you: press Enter there once the box holds the question.
/// Gives up after 30 s, or for good if the text was changed or sent by hand.
pub fn send_in_chatgpt(url: &str) {
    let Some(want) = chatgpt_question(url) else { return };
    #[cfg(windows)]
    std::thread::spawn(move || unsafe {
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
        use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, IUIAutomationValuePattern, UIA_ValuePatternId};
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(ui) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else { return };
        let ready = || {
            let mut title = [0u16; 512];
            let n = GetWindowTextW(GetForegroundWindow(), &mut title) as usize;
            String::from_utf16_lossy(&title[..n]).contains("ChatGPT")
                && ui
                    .GetFocusedElement()
                    .and_then(|e| e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId))
                    .and_then(|v| v.CurrentValue())
                    .is_ok_and(|v| encode_box(&String::from_utf16_lossy(&v)) == want)
        };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(150));
            if !modifier_held() && ready() {
                return press(&[VK_RETURN]);
            }
        }
    });
    #[cfg(not(windows))]
    let _ = want;
}

pub const SYSTEM: &[(&str, &str, bool)] = &[
    // (title, id, needs confirmation)
    ("Lock", "lock", false),
    ("Sleep", "sleep", false),
    ("Shut down", "shutdown", true),
    ("Restart", "restart", true),
    ("Sign out", "signout", true),
    (if cfg!(windows) { "Empty Recycle Bin" } else { "Empty Trash" }, "emptybin", true),
    (if cfg!(windows) { "Windows Settings" } else { "System Settings" }, "ossettings", false),
    (if cfg!(windows) { "Task Manager" } else { "System Monitor" }, "taskmgr", false),
];

pub fn system(id: &str) -> R {
    #[cfg(windows)]
    {
        let run = |exe: &str, args: &[&str]| spawn(Command::new(exe).args(args));
        match id {
            "lock" => run("rundll32.exe", &["user32.dll,LockWorkStation"]),
            "sleep" => run("rundll32.exe", &["powrprof.dll,SetSuspendState", "0,1,0"]),
            "shutdown" => run("shutdown.exe", &["/s", "/t", "0"]),
            "restart" => run("shutdown.exe", &["/r", "/t", "0"]),
            "signout" => run("shutdown.exe", &["/l"]),
            "ossettings" => open("ms-settings:"),
            "wifi-settings" => open("ms-settings:network-wifi"),
            "location-settings" => open("ms-settings:privacy-location"),
            "taskmgr" => run("taskmgr.exe", &[]),
            "emptybin" => {
                use windows::core::PCWSTR;
                use windows::Win32::UI::Shell::SHEmptyRecycleBinW;
                // flags 0 = show Windows' own confirmation and progress
                let _ = unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), 0) };
                Ok(())
            }
            _ => Err(format!("unknown command {id}")),
        }
    }
    #[cfg(not(windows))]
    {
        let run = |exe: &str, args: &[&str]| spawn(Command::new(exe).args(args));
        match id {
            "lock" => run("loginctl", &["lock-session"]),
            "sleep" => run("systemctl", &["suspend"]),
            "shutdown" => run("systemctl", &["poweroff"]),
            "restart" => run("systemctl", &["reboot"]),
            "signout" => run("sh", &["-c", "loginctl terminate-session \"$XDG_SESSION_ID\""]),
            "emptybin" => run("gio", &["trash", "--empty"]),
            "ossettings" => run("sh", &["-c", "gnome-control-center || systemsettings || xfce4-settings-manager"]),
            "taskmgr" => run("sh", &["-c", "gnome-system-monitor || plasma-systemmonitor || xfce4-taskmanager"]),
            _ => Err(format!("unknown command {id}")),
        }
    }
}

pub fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn chatgpt_box_matches_its_link() {
        use super::{chatgpt_question as question, encode_box, url_encode};
        for (typed, shown) in [("hello", "hello\n"), ("what is  1+1?", "what is 1+1?"), ("naïve & co = 5%", "naïve\u{a0}& co = 5%")] {
            assert_eq!(question(&format!("https://chatgpt.com/?q={}", url_encode(typed))), Some(encode_box(shown)));
        }
        assert_eq!(question("https://chatgpt.com/?hints=search&q=a+b&x=1").as_deref(), Some("a+b"));
        assert_ne!(question("https://chatgpt.com/?q=hello"), Some(encode_box("hello there")));
        for other in ["https://chatgpt.com/", "https://chatgpt.com/?q=", "https://chatgpt.com.evil.io/?q=a", "https://google.com/search?q=a"] {
            assert_eq!(question(other), None, "{other}");
        }
    }

    #[test]
    fn deletes_only_what_it_should() {
        let d = std::env::temp_dir().join(format!("seek del {}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a b.txt");
        std::fs::write(&f, "x").unwrap();
        super::delete(&f.to_string_lossy(), true).unwrap();
        assert!(!f.exists() && d.exists());
        assert!(super::delete(&f.to_string_lossy(), true).is_err(), "already gone");
        std::fs::remove_dir_all(&d).unwrap();
        // only the check: a mistake here must not delete anything
        let home = dirs::home_dir().unwrap();
        for p in [home.as_path(), home.parent().unwrap(), home.ancestors().last().unwrap()] {
            assert!(super::vital(p), "{p:?}");
        }
        assert!(!super::vital(&home.join("Downloads")) && !super::vital(&d));
    }

    #[test]
    #[cfg(windows)]
    #[ignore] // opens a real terminal: cargo test terminal_runs -- --ignored
    fn terminal_runs_command_unchanged() {
        let out = std::env::temp_dir().join("seek-term.txt");
        let _ = std::fs::remove_file(&out);
        super::terminal(&std::env::temp_dir(), Some("$a = \"it's; a \\\"; \"$a|é 100%\" | Out-File seek-term.txt -Encoding utf8; exit")).unwrap();
        let t = std::time::Instant::now();
        let got = loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let s = std::fs::read_to_string(&out).unwrap_or_default();
            if s.contains('\n') || t.elapsed().as_secs() > 20 { break s; }
        };
        assert_eq!(got.trim_start_matches('\u{feff}').trim_end(), "it's; a \\|é 100%");
    }
}
