//! Uninstall an app: find what Windows lists for it under "Installed apps" and start that program's own uninstaller.

use std::path::{Path, PathBuf};
use std::process::Command;
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    name: String,
    cmd: String,
    /// Where it's installed, lowercase, if known.
    dir: Option<PathBuf>,
}

enum Found {
    /// A Store app's package family.
    Store(String),
    Program(Entry),
}

/// Folders many programs share: being inside one says nothing.
fn shared(dir: &Path) -> bool {
    let d = dir.to_string_lossy();
    dir.components().count() < 3
        || ["\\windows", "common files", "package cache", "installshield"].iter().any(|s| d.contains(s))
        || ["\\program files", "\\program files (x86)", "\\programs", "\\local", "\\roaming", "\\programdata"].iter().any(|s| d.ends_with(s))
}

/// `"C:\a b\un.exe" /x`, or the same without quotes → (program, arguments).
fn split(cmd: &str) -> Option<(&str, &str)> {
    let cmd = cmd.trim();
    if let Some(r) = cmd.strip_prefix('"') {
        return r.split_once('"').map(|(e, a)| (e, a.trim()));
    }
    let at = cmd.to_ascii_lowercase().find(".exe")? + 4;
    Some((&cmd[..at], cmd[at..].trim()))
}

fn entries() -> Vec<Entry> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let mut out = vec![];
    for (root, path) in [(HKEY_LOCAL_MACHINE, r"Software"), (HKEY_LOCAL_MACHINE, r"Software\WOW6432Node"), (HKEY_CURRENT_USER, "Software")] {
        let Ok(list) = winreg::RegKey::predef(root).open_subkey(format!(r"{path}\Microsoft\Windows\CurrentVersion\Uninstall")) else { continue };
        for k in list.enum_keys().flatten().filter_map(|k| list.open_subkey(k).ok()) {
            let s = |n: &str| k.get_value::<String, _>(n).unwrap_or_default().trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
            let (name, cmd) = (s("DisplayName"), s("UninstallString"));
            // the same ones Windows leaves out of its own list: parts and updates of other programs
            if name.is_empty() || cmd.is_empty() || k.get_value::<u32, _>("SystemComponent").unwrap_or(0) == 1 || !s("ParentKeyName").is_empty() {
                continue;
            }
            let at = s("InstallLocation").trim_matches('"').trim_end_matches('\\').to_lowercase();
            let dir = if at.is_empty() { split(&cmd).and_then(|(e, _)| Path::new(&e.to_lowercase()).parent().map(Path::to_path_buf)) } else { Some(at.into()) };
            out.push(Entry { name, cmd, dir: dir.filter(|d| !shared(d)) });
        }
    }
    out
}

/// The entry for an app called `title` that starts `exe`. None rather than a guess between several.
fn pick<'a>(all: &'a [Entry], title: &str, exe: Option<&Path>) -> Option<&'a Entry> {
    let t = title.to_lowercase();
    if let Some(e) = all.iter().find(|e| e.name.to_lowercase() == t) {
        return Some(e);
    }
    let exe = exe.map(|e| PathBuf::from(e.to_string_lossy().to_lowercase()));
    if let Some(e) = exe.and_then(|x| all.iter().filter(|e| e.dir.as_ref().is_some_and(|d| x.starts_with(d))).max_by_key(|e| e.dir.as_ref().map(|d| d.components().count()))) {
        return Some(e);
    }
    // "Git" ↔ "Git version 2.4"
    let begins = |long: &str, short: &str| short.len() >= 3 && long.strip_prefix(short).is_some_and(|r| r.starts_with(|c: char| !c.is_alphanumeric()));
    let mut near = all.iter().filter(|e| { let n = e.name.to_lowercase(); begins(&n, &t) || begins(&t, &n) });
    let first = near.next()?;
    near.all(|e| e.name == first.name).then_some(first)
}

/// The program a shortcut starts, unless it only hosts something else (a website, a script).
fn exe_of(lnk: &str) -> Option<PathBuf> {
    const HOSTS: &[&str] = &["chrome", "chrome_proxy", "msedge", "msedge_proxy", "brave", "firefox", "cmd", "powershell", "pwsh", "explorer", "wscript", "cscript", "rundll32", "mshta", "java", "javaw", "python", "pythonw"];
    let lnk = HSTRING::from(lnk);
    // its own thread: COM's mode belongs to the thread
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(&lnk, STGM_READ).ok()?;
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
        let (mut path, mut args) = ([0u16; 1024], [0u16; 1024]);
        link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
        let _ = link.GetArguments(&mut args);
        let exe = PathBuf::from(text(&path));
        let stem = exe.file_stem()?.to_string_lossy().to_lowercase();
        (text(&args).is_empty() || !HOSTS.contains(&stem.as_str())).then_some(exe)
    })
    .join()
    .ok()?
}

fn find(title: &str, target: &str) -> Option<Found> {
    if let Some(id) = target.strip_prefix(r"shell:AppsFolder\") {
        // package_publisherhash!App; without that shape it's an ordinary program Windows lists by id
        if let Some((family, _)) = id.split_once('!').filter(|(f, _)| f.rsplit_once('_').is_some_and(|(_, h)| h.len() == 13)) {
            return Some(Found::Store(family.into()));
        }
    }
    let exe = if target.to_lowercase().ends_with(".lnk") { exe_of(target) } else { None };
    pick(&entries(), title, exe.as_deref()).cloned().map(Found::Program)
}

/// What would be uninstalled, to show before asking. None: not on Windows' list.
pub fn name(title: &str, target: &str) -> Option<String> {
    find(title, target).map(|f| match f {
        Found::Store(_) => title.to_string(),
        Found::Program(e) => e.name,
    })
}

/// True once it is gone; false when an uninstaller (or Windows' list) was only opened.
pub fn run(title: &str, target: &str) -> Result<bool, String> {
    match find(title, target) {
        Some(Found::Store(family)) => {
            use std::os::windows::process::CommandExt;
            let script = "$ErrorActionPreference='Stop'; $p=@(Get-AppxPackage | Where-Object PackageFamilyName -eq $env:SEEK_APP); if(!$p){exit 2}; $p | Remove-AppxPackage";
            let out = Command::new("powershell.exe").env("SEEK_APP", family).args(["-NoProfile", "-NonInteractive", "-Command", script]).creation_flags(0x0800_0000).output();
            if out.map_err(|e| e.to_string())?.status.success() { Ok(true) } else { Err(crate::lang::f("Windows wouldn't remove {0}: it may be part of Windows", &[title])) }
        }
        Some(Found::Program(e)) => {
            let (exe, args) = split(&e.cmd).ok_or("Its uninstaller couldn't be read")?;
            // some MSI programs register "change" (/I) as their uninstall command
            let msi = exe.to_lowercase().ends_with("msiexec.exe");
            let args = match args.get(..2) {
                Some(i) if msi && i.eq_ignore_ascii_case("/i") => format!("/X{}", &args[2..]),
                _ => args.to_string(),
            };
            // ShellExecute: asks for administrator rights if the uninstaller wants them
            let r = unsafe { ShellExecuteW(None, PCWSTR::null(), &HSTRING::from(exe), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL) };
            if r.0 as isize > 32 { Ok(false) } else { Err(crate::lang::f("Couldn't start the uninstaller of {0}", &[&e.name])) }
        }
        None => crate::actions::open("ms-settings:appsfeatures").map(|_| false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        assert_eq!(split(r#""C:\a b\un.exe" /S"#), Some((r"C:\a b\un.exe", "/S")));
        assert_eq!(split(r"C:\Program Files\X\Uninstall.EXE"), Some((r"C:\Program Files\X\Uninstall.EXE", "")));
        assert_eq!(split("MsiExec.exe /I{AB}"), Some(("MsiExec.exe", "/I{AB}")));
    }

    #[test]
    fn picks_the_right_one_or_none() {
        let e = |n: &str, d: &str| Entry { name: n.into(), cmd: "x.exe".into(), dir: (!d.is_empty()).then(|| d.to_lowercase().into()) };
        let all = [e("Steam", r"C:\Games\Steam"), e("We Were Here", r"C:\Games\Steam\steamapps\common\We Were Here"), e("Git version 2.4", ""), e("Java 8 (64-bit)", ""), e("Java 8 (32-bit)", ""), e("GitHub CLI", "")];
        let p = |t: &str, x: &str| pick(&all, t, (!x.is_empty()).then(|| Path::new(x))).map(|e| e.name.as_str());
        assert_eq!(p("steam", ""), Some("Steam"));
        assert_eq!(p("WWH", r"C:\games\steam\steamapps\common\we were here\a.exe"), Some("We Were Here"), "the game, not Steam");
        assert_eq!(p("Git", ""), Some("Git version 2.4"));
        assert_eq!(p("Java 8", ""), None, "two fit: don't guess");
        assert_eq!(p("Notepad", ""), None);
        assert!(shared(Path::new(r"c:\program files")) && shared(Path::new(r"c:\")) && !shared(Path::new(r"e:\hoyoplay")));
    }

    /// What each app on this PC would uninstall. Read-only.
    #[test]
    #[ignore]
    fn list_uninstallers() {
        for a in crate::apps::load() {
            println!("{} -> {:?}", a.name, name(&a.name, &a.target));
        }
    }
}
