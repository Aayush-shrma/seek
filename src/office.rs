//! Programs already on this PC that `/convert` gets better results from: Microsoft Office and LibreOffice keep the whole
//! layout, a browser turns web pages into PDFs, ffmpeg knows more kinds of sound and video than Windows.
//! Runs in the `--convert` child process only, except for `tools`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type R<T> = Result<T, String>;

pub struct Tools {
    pub word: bool,
    pub excel: bool,
    pub ppt: bool,
    pub libre: Option<PathBuf>,
    pub browser: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
}

/// Looked up once: what's installed later counts after the next start of Seek.
pub fn tools() -> &'static Tools {
    static T: std::sync::OnceLock<Tools> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let on_path = |names: &[&str]| std::env::split_paths(&std::env::var_os("PATH")?).flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>()).find(|p| p.is_absolute() && p.is_file());
        #[cfg(windows)]
        {
            use winreg::{enums::*, RegKey};
            let com = |n: &str| RegKey::predef(HKEY_CLASSES_ROOT).open_subkey(format!(r"{n}.Application\CLSID")).is_ok();
            let app = |exe: &str| {
                let key = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
                [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().filter_map(|r| RegKey::predef(r).open_subkey(&key).ok()?.get_value::<String, _>("").ok()).map(|p| PathBuf::from(p.trim_matches('"'))).find(|p| p.is_file())
            };
            Tools { word: com("Word"), excel: com("Excel"), ppt: com("PowerPoint"), libre: app("soffice.exe"), browser: app("msedge.exe").or_else(|| app("chrome.exe")), ffmpeg: on_path(&["ffmpeg.exe"]) }
        }
        #[cfg(not(windows))]
        Tools { word: false, excel: false, ppt: false, libre: on_path(&["soffice", "libreoffice"]), browser: on_path(&["chromium", "chromium-browser", "google-chrome", "microsoft-edge"]), ffmpeg: on_path(&["ffmpeg"]) }
    })
}

/// Without a console window, and with nothing to read.
pub fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    c
}

/// Until it's done, or nobody wants it any more.
pub fn wait(mut c: Child, limit: Option<Duration>) -> R<()> {
    let start = Instant::now();
    loop {
        match c.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(_)) => return Err("The file is damaged, or protected with a password".into()),
            Ok(None) if !super::convert::stopped() && limit.is_none_or(|l| start.elapsed() < l) => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                return Err("It took too long".into());
            }
        }
    }
}

const LIMIT: Option<Duration> = Some(Duration::from_secs(240));

pub fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if s.starts_with("//") { "file:" } else { "file:///" });
    for b in s.trim_start_matches(if s.starts_with("//") { '\0' } else { '/' }).bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => out.push(b as char),
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

/// A web page as a PDF. `dir`: for the browser's own files, so it doesn't touch the user's.
pub fn print(page: &Path, out: &Path, dir: &Path) -> R<()> {
    let exe = tools().browser.as_ref().ok_or("It needs a browser like Edge or Chrome")?;
    let mut c = command(exe);
    c.args(["--headless=new", "--disable-gpu", "--no-first-run", "--disable-extensions", "--no-pdf-header-footer"]);
    c.arg(format!("--user-data-dir={}", dir.join("browser").display())).arg(format!("--print-to-pdf={}", out.display())).arg(file_url(page));
    wait(c.spawn().map_err(|e| e.to_string())?, LIMIT)?;
    if out.is_file() { Ok(()) } else { Err("The browser couldn't make a PDF of it".into()) }
}

pub fn libre(src: &Path, to: &str, out: &Path, dir: &Path) -> R<()> {
    let exe = tools().libre.as_ref().ok_or("It needs LibreOffice")?;
    let made = dir.join("libre");
    // a profile of its own: with the user's, it would do nothing while LibreOffice is open
    let mut c = command(exe);
    c.arg(format!("-env:UserInstallation={}", file_url(&dir.join("profile")))).args(["--headless", "--norestore", "--convert-to", to, "--outdir"]).arg(&made).arg(src);
    wait(c.spawn().map_err(|e| e.to_string())?, LIMIT)?;
    let file = made.join(src.file_stem().unwrap_or_default()).with_added_extension(to);
    std::fs::rename(file, out).map_err(|_| "LibreOffice couldn't convert it".into())
}

/// Word asks "Word will now convert your PDF" in a window nobody sees, even with DisplayAlerts off, and waits forever.
/// Only this setting of the user's stops it; dropping this puts it back as it was.
#[cfg(windows)]
struct NoPdfQuestion(Option<(winreg::RegKey, Option<winreg::RegValue<'static>>)>);

#[cfg(windows)]
impl NoPdfQuestion {
    const NAME: &str = "DisableConvertPdfWarning";
    /// What it was, for the next time if this process is killed before it puts it back. 0 is the same as not there.
    const WAS: &str = "SeekDisableConvertPdfWarning";

    fn new() -> Self {
        use winreg::{enums::*, RegKey};
        let set = || -> std::io::Result<_> {
            // "Word.Application.16"
            let now: String = RegKey::predef(HKEY_CLASSES_ROOT).open_subkey(r"Word.Application\CurVer")?.get_value("")?;
            let version = now.rsplit('.').next().unwrap_or("16");
            let key = RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!(r"Software\Microsoft\Office\{version}.0\Word\Options"))?.0;
            let was = key.get_raw_value(Self::WAS).or_else(|_| key.get_raw_value(Self::NAME)).ok();
            match &was {
                Some(v) => key.set_raw_value(Self::WAS, v)?,
                None => key.set_value(Self::WAS, &0u32)?,
            }
            key.set_value(Self::NAME, &1u32)?;
            Ok((key, was))
        };
        Self(set().ok())
    }
}

#[cfg(windows)]
impl Drop for NoPdfQuestion {
    fn drop(&mut self) {
        if let Some((key, was)) = &self.0 {
            let _ = match was {
                Some(v) => key.set_raw_value(Self::NAME, v),
                None => key.delete_value(Self::NAME),
            };
            let _ = key.delete_value(Self::WAS);
        }
    }
}

/// Word, Excel or PowerPoint does it, in the background. `app`: one of these names.
#[cfg(windows)]
pub fn microsoft(app: &'static str, src: &Path, to: &str, out: &Path) -> R<()> {
    let (src, out, to) = (src.to_string_lossy().into_owned(), out.to_string_lossy().into_owned(), to.to_string());
    // one at a time: two share one PowerPoint, and the first to finish would close it
    let lock = std::fs::File::create(std::env::temp_dir().join("seek-office.lock")).map_err(|e| e.to_string())?;
    let _ = lock.lock();
    let _quiet = (app == "Word" && src.to_lowercase().ends_with(".pdf")).then(NoPdfQuestion::new);
    let (tx, rx) = std::sync::mpsc::channel();
    // shortcut: an Office that hangs is left alone after the limit, still running; end it by its process id if that happens
    std::thread::spawn(move || tx.send(com::drive(app, &src, &to, &out).map_err(|e| e.message())));
    match rx.recv_timeout(LIMIT.unwrap()) {
        Ok(r) => r,
        Err(_) => Err("It took too long".into()),
    }
}

#[cfg(not(windows))]
pub fn microsoft(_: &'static str, _: &Path, _: &str, _: &Path) -> R<()> {
    Err("It needs Microsoft Office".into())
}

/// Office's objects by name, like a script would use them.
#[cfg(windows)]
mod com {
    use windows::core::{Error, Result, GUID, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{DISP_E_EXCEPTION, E_FAIL};
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Variant::VARIANT;

    struct Obj(IDispatch);

    impl Obj {
        fn call(&self, name: &str, how: DISPATCH_FLAGS, args: &[VARIANT]) -> Result<VARIANT> {
            unsafe {
                let wide = HSTRING::from(name);
                let mut id = 0;
                self.0.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(wide.as_ptr()), 1, 0x409, &mut id)?;
                let mut args: Vec<VARIANT> = args.iter().rev().cloned().collect();
                let mut put = -3; // DISPID_PROPERTYPUT
                let mut p = DISPPARAMS { rgvarg: args.as_mut_ptr(), cArgs: args.len() as u32, ..Default::default() };
                if how == DISPATCH_PROPERTYPUT {
                    (p.rgdispidNamedArgs, p.cNamedArgs) = (&mut put, 1);
                }
                let (mut out, mut why) = (VARIANT::default(), EXCEPINFO::default());
                self.0.Invoke(id, &GUID::zeroed(), 0x409, how, &p, Some(&mut out), Some(&mut why), None).map_err(|e| {
                    let said = String::from_utf16_lossy(&why.bstrDescription);
                    if said.is_empty() { if e.code() == DISP_E_EXCEPTION { Error::new(E_FAIL, "Office couldn't convert it. The file may be damaged, or protected with a password") } else { e } } else { Error::new(E_FAIL, said.as_str()) }
                })?;
                Ok(out)
            }
        }
        fn run(&self, name: &str, args: &[VARIANT]) -> Result<VARIANT> {
            self.call(name, DISPATCH_METHOD, args)
        }
        fn get(&self, name: &str) -> Result<VARIANT> {
            self.call(name, DISPATCH_PROPERTYGET, &[])
        }
        fn obj(&self, name: &str) -> Result<Obj> {
            Ok(Obj(IDispatch::try_from(&self.get(name)?)?))
        }
        fn set(&self, name: &str, v: impl Into<VARIANT>) -> Result<()> {
            self.call(name, DISPATCH_PROPERTYPUT, &[v.into()]).map(|_| ())
        }
    }

    pub fn drive(app: &str, src: &str, to: &str, out: &str) -> Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let class = CLSIDFromProgID(&HSTRING::from(format!("{app}.Application")))?;
            let a = Obj(CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER)?);
            let open = a.obj(match app { "Word" => "Documents", "Excel" => "Workbooks", _ => "Presentations" })?;
            // PowerPoint may be the one the user works in: leave it as it was
            let before = ["DisplayAlerts", "AutomationSecurity"].map(|n| (n, a.get(n)));
            a.set("DisplayAlerts", if app == "PowerPoint" { 1 } else { 0 })?;
            a.set("AutomationSecurity", 3)?; // macros never run
            let r = one(app, &open, src, to, out);
            for (n, v) in before {
                let _ = v.and_then(|v| a.set(n, v));
            }
            if open.get("Count").and_then(|n| i32::try_from(&n)).unwrap_or(1) == 0 {
                let _ = a.run("Quit", &[]);
            }
            r
        }
    }

    fn one(app: &str, open: &Obj, src: &str, to: &str, out: &str) -> Result<()> {
        // a wrong password is an error; without one it would ask, in a window nobody sees
        const NO: &str = "-";
        let file = |v: VARIANT| IDispatch::try_from(&v).map(Obj);
        match app {
            "Word" => {
                let d = file(open.run("Open", &[src.into(), false.into(), true.into(), false.into(), NO.into()])?)?;
                let r = if to == "pdf" { d.run("ExportAsFixedFormat", &[out.into(), 17.into()]) } else { d.run("SaveAs2", &[out.into(), (if to == "odt" { 23 } else { 16 }).into()]) };
                let _ = d.run("Close", &[0.into()]);
                r.map(|_| ())
            }
            "Excel" => {
                let d = file(open.run("Open", &[src.into(), 0.into(), true.into(), 5.into(), NO.into()])?)?;
                // a page as wide as the table, instead of its columns spread over many pages
                let fit = || -> Result<()> {
                    let all = d.obj("Worksheets")?;
                    for i in 1..=i32::try_from(&all.get("Count")?)? {
                        let page = file(all.call("Item", DISPATCH_PROPERTYGET, &[i.into()])?)?.obj("PageSetup")?;
                        page.set("Zoom", false)?;
                        page.set("FitToPagesWide", 1)?;
                        page.set("FitToPagesTall", false)?;
                    }
                    Ok(())
                };
                let _ = fit(); // needs a printer
                let r = d.run("ExportAsFixedFormat", &[0.into(), out.into()]);
                let _ = d.run("Close", &[false.into()]);
                r.map(|_| ())
            }
            _ => {
                let d = file(open.run("Open", &[src.into(), (-1).into(), 0.into(), 0.into()])?)?;
                let r = d.run("SaveAs", &[out.into(), 32.into()]);
                let _ = d.run("Close", &[]);
                r.map(|_| ())
            }
        }
    }
}
