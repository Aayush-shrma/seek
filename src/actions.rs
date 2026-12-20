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
        let mut wt = Command::new("wt.exe");
        wt.arg("-d").arg(dir);
        if let Some(c) = cmd {
            wt.args(["cmd.exe", "/K"]).raw_arg(c);
        }
        if wt.spawn().is_ok() {
            return Ok(());
        }
        let mut c = Command::new("cmd.exe");
        c.current_dir(dir).creation_flags(0x10); // CREATE_NEW_CONSOLE
        if let Some(cmd) = cmd {
            c.arg("/K").raw_arg(cmd);
        }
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

pub fn trash(target: &str) -> R {
    trash::delete(target).map_err(|e| e.to_string())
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

pub const SYSTEM: &[(&str, &str, bool)] = &[
    // (title, id, needs confirmation)
    ("Lock", "lock", false),
    ("Sleep", "sleep", false),
    ("Shut down", "shutdown", true),
    ("Restart", "restart", true),
    ("Sign out", "signout", true),
    (if cfg!(windows) { "Empty Recycle Bin" } else { "Empty Trash" }, "emptybin", true),
    ("Settings", "settings", false),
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
            "settings" => open("ms-settings:"),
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
            "settings" => run("sh", &["-c", "gnome-control-center || systemsettings || xfce4-settings-manager"]),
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
