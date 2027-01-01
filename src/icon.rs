//! Real app/file icons and small picture previews for the UI, served over the `icon://` URI scheme.
//! Icons are kept in RAM and saved to disk, so they are there at the first keystroke after a restart.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

/// PNG or SVG bytes, and their type.
pub type Icon = Option<(Arc<[u8]>, &'static str)>;

static CACHE: Mutex<Option<HashMap<String, Icon>>> = Mutex::new(None);
/// Picture previews and icons of single files add up: start over at this many.
const MAX_CACHED: usize = 3000;
/// The same for their bytes: a picture Linux can't shrink is kept whole.
const MAX_BYTES: usize = 64 << 20;
const PREVIEW: &str = "preview:";

fn cached(key: &str) -> Option<Icon> {
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(key).cloned()
}

fn keep(key: String, icon: &Icon) {
    let mut g = CACHE.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    let size = |i: &Icon| i.as_ref().map_or(0, |i| i.0.len());
    if m.len() >= MAX_CACHED || m.values().map(size).sum::<usize>() + size(icon) > MAX_BYTES {
        let apps = APPS.read().unwrap();
        m.retain(|k, _| shared(k, &apps));
    }
    m.insert(key, icon.clone());
}

/// The apps' targets. Other shortcuts are single files: Windows' Recent folder alone has thousands.
static APPS: RwLock<Option<HashSet<String>>> = RwLock::new(None);

/// Icons worth keeping for good: of apps, file types and folders, not of single files.
fn shared(key: &str, apps: &Option<HashSet<String>>) -> bool {
    key.starts_with("*.") || key == FOLDER || apps.as_ref().is_some_and(|a| a.contains(key))
}

const FOLDER: &str = "folder";

/// Files of the same type share an icon, and so do ordinary folders; executables, shortcuts, apps and folders with
/// their own icon (Downloads, a drive…) are kept by path.
fn cache_key(target: &str) -> String {
    if target.starts_with("shell:") {
        return target.to_string();
    }
    let p = Path::new(target);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ["exe", "lnk", "ico", "url", "appref-ms", "msi", "desktop", "cpl", "scr"].contains(&ext.as_str()) {
        return target.to_string();
    }
    let Ok(md) = std::fs::metadata(p) else { return if ext.is_empty() { target.to_string() } else { format!("*.{ext}") } };
    if md.is_dir() {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // Windows marks folders that carry their own icon as read-only or system
            if md.file_attributes() & (0x1 | 0x4) == 0 {
                return FOLDER.into();
            }
        }
        return target.to_string();
    }
    if ext.is_empty() { target.to_string() } else { format!("*.{ext}") }
}

type Job = (String, bool, Box<dyn FnOnce(Icon) + Send>);
static JOBS: (Mutex<Vec<Job>>, Condvar) = (Mutex::new(vec![]), Condvar::new());

/// Answer with the icon of `target` (`preview`: the picture itself, small). Newest request first: older ones
/// belong to results that may already be gone from the screen.
pub fn request(target: String, preview: bool, answer: impl FnOnce(Icon) + Send + 'static) {
    // apps are known by path, no disk access needed: answer right away
    if !preview && shared(&target, &APPS.read().unwrap()) {
        if let Some(hit) = cached(&target) {
            return answer(hit);
        }
    }
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        for _ in 0..4 {
            std::thread::spawn(|| loop {
                let job = {
                    let mut q = JOBS.0.lock().unwrap();
                    while q.is_empty() {
                        q = JOBS.1.wait(q).unwrap();
                    }
                    q.pop().unwrap()
                };
                let (target, preview, answer) = job;
                answer(get(&target, preview));
            });
        }
    });
    JOBS.0.lock().unwrap().push((target, preview, Box::new(answer)));
    JOBS.1.notify_one();
}

fn get(target: &str, preview: bool) -> Icon {
    let site = target.strip_prefix("site:");
    let key = if site.is_some() {
        target.to_string()
    } else if preview {
        // a picture that was saved again needs a new preview
        let t = std::fs::metadata(target).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        format!("{PREVIEW}{t}:{target}")
    } else {
        cache_key(target)
    };
    cached(&key).unwrap_or_else(|| {
        let icon = site.map_or_else(|| load(target, preview), |host| crate::sites::favicon(host).map(|(b, mime)| (b.into(), mime)));
        keep(key, &icon);
        icon
    })
}

/// Load the saved icons, then fetch what's missing for `apps` in the background, slowly enough to go unnoticed.
pub fn prepare(file: PathBuf, apps: Vec<String>) {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap();
    *APPS.write().unwrap() = Some(apps.iter().cloned().collect());
    // once a week all are fetched again, in case an app changed its icon
    let old = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(7 * 86400));
    let mut new = false;
    for a in apps {
        if old || cached(&a).is_none() {
            let icon = load(&a, false);
            if icon.is_some() { // else ask again when it's on screen: right after login Windows may not be ready
                new = true;
                keep(a, &icon);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if new {
        save(&file);
    }
}

const MAGIC: &[u8] = b"SEEKICON1";

fn save(file: &Path) {
    let mut out = MAGIC.to_vec();
    let apps = APPS.read().unwrap().clone();
    for (k, icon) in CACHE.lock().unwrap().iter().flatten().filter(|(k, _)| shared(k, &apps)) {
        let Some((b, mime)) = icon else { continue };
        for part in [k.as_bytes(), mime.as_bytes(), b] {
            out.extend((part.len() as u32).to_le_bytes());
            out.extend(part);
        }
    }
    // written aside first, so a crash can't leave half a file
    let tmp = file.with_extension("tmp");
    let _ = std::fs::write(&tmp, out).and_then(|_| std::fs::rename(&tmp, file));
}

pub fn load_saved(file: &Path) {
    let Ok(all) = std::fs::read(file) else { return };
    let Some(mut b) = all.strip_prefix(MAGIC) else { return };
    let mut next = || {
        let n = u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize;
        let part = b.get(4..4usize.checked_add(n)?)?;
        b = &b[4 + n..];
        Some(part)
    };
    while let (Some(k), Some(mime), Some(png)) = (next(), next(), next()) {
        // SVGs are from before 0.3.12, which turns them into PNGs: they freeze the page
        if mime == b"image/png" {
            let k = String::from_utf8_lossy(k).into_owned();
            APPS.write().unwrap().get_or_insert_default().insert(k.clone()); // until `prepare` has the real list
            keep(k, &Some((png.into(), "image/png")));
        }
    }
}

pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(windows)]
pub fn load(target: &str, preview: bool) -> Icon {
    use std::mem::size_of;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_ICONONLY};

    // Drawn at 28 CSS px (32 on Large). Over 48, Windows loads each icon at 256 px and keeps it in this process for good:
    // 46 MB for 220 apps. A preview fills a square, so its short side counts.
    let size = if preview { 112 } else { 48 };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(target), None).ok()?;
        let hbm = f.GetImage(SIZE { cx: size, cy: size }, if preview { SIIGBF(0) } else { SIIGBF_ICONONLY }).ok()?;
        let obj = HGDIOBJ(hbm.0);
        let mut bm = BITMAP::default();
        GetObjectW(obj, size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4).max(0) as usize];
        let dc = GetDC(None);
        let rows = GetDIBits(dc, hbm, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bmi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(obj);
        if rows == 0 || px.is_empty() {
            return None;
        }
        // Shell bitmaps are premultiplied BGRA; some come with no alpha at all.
        let opaque = px.chunks_exact(4).all(|p| p[3] == 0);
        for p in px.chunks_exact_mut(4) {
            let a = if opaque { 255 } else { p[3] as u32 };
            let un = |c: u8| if a == 0 || a == 255 { c } else { ((c as u32 * 255) / a).min(255) as u8 };
            let (b, g, r) = (un(p[0]), un(p[1]), un(p[2]));
            p.copy_from_slice(&[r, g, b, a as u8]);
        }
        let mut out = vec![];
        {
            let mut e = png::Encoder::new(&mut out, w as u32, h as u32);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            e.set_compression(png::Compression::Fast);
            e.write_header().ok()?.write_image_data(&px).ok()?;
        }
        Some((out.into(), "image/png"))
    }
}

/// The picture as a PNG whose short side is `side` px. The page would need 190 MB for a 48 MP photo, and freezes for
/// seconds on some apps' SVG icons.
#[cfg(not(windows))]
fn shrink(path: &Path, side: i32) -> Option<Vec<u8>> {
    use gdk_pixbuf::Pixbuf;
    let (_, w, h) = Pixbuf::file_info(path)?;
    let s = side as f64 / w.min(h).max(1) as f64;
    let s = if path.extension().is_some_and(|e| e == "svg") { s } else { s.min(1.0) };
    let px = |n: i32| ((n as f64 * s).round() as i32).clamp(1, side * 20);
    let p = Pixbuf::from_file_at_scale(path, px(w), px(h), true).ok()?;
    p.apply_embedded_orientation().unwrap_or(p).save_to_bufferv("png", &[]).ok()
}

#[cfg(not(windows))]
pub fn load(target: &str, preview: bool) -> Icon {
    if preview {
        if let Some(small) = shrink(Path::new(target), 112) {
            return Some((small.into(), "image/png"));
        }
        // a type gdk-pixbuf has no loader for: let the page try the whole file, unless it's a big one
        if std::fs::metadata(target).ok()?.len() > 2_000_000 {
            return None;
        }
        let mime = match Path::new(target).extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "svg" => "image/svg+xml",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "png" | "bmp" | "ico" | "tif" | "tiff" | "avif" | "heic" => "image/png",
            _ => return None, // not a picture
        };
        return Some((std::fs::read(target).ok()?.into(), mime));
    }
    // shortcut: only .desktop app icons, looked up in hicolor + pixmaps; file-type icons fall back to the UI glyphs
    if !target.ends_with(".desktop") {
        return None;
    }
    let text = std::fs::read_to_string(target).ok()?;
    let name = text.lines().find_map(|l| l.strip_prefix("Icon="))?.trim().to_string();
    let read = |p: &Path| -> Icon {
        if let Some(small) = shrink(p, 64) {
            return Some((small.into(), "image/png"));
        }
        let mime = if p.extension()? == "svg" { "image/svg+xml" } else { "image/png" };
        Some((std::fs::read(p).ok()?.into(), mime))
    };
    if name.starts_with('/') {
        return read(Path::new(&name));
    }
    let mut bases: Vec<PathBuf> = dirs::data_local_dir().into_iter().map(|d| d.join("icons")).collect();
    bases.extend(["/usr/share/icons", "/usr/local/share/icons", "/var/lib/flatpak/exports/share/icons"].map(Into::into));
    for base in &bases {
        for size in ["64x64", "48x48", "128x128", "256x256", "scalable"] {
            for ext in ["png", "svg"] {
                if let Some(i) = read(&base.join("hicolor").join(size).join("apps").join(format!("{name}.{ext}"))) {
                    return Some(i);
                }
            }
        }
    }
    read(&Path::new("/usr/share/pixmaps").join(format!("{name}.png")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode() {
        assert_eq!(url_decode("C%3A%5CUsers%5Ca%20b.txt"), "C:\\Users\\a b.txt");
        assert_eq!(url_decode("100%"), "100%");
    }

    #[test]
    fn saved_icons_come_back() {
        let f = std::env::temp_dir().join(format!("seek-icons-{}", std::process::id()));
        let png = |n: u8| Some((Arc::from([n; 5]), "image/png"));
        keep("*.seektest".into(), &png(1));
        keep("C:\\Recent\\one file.lnk".into(), &png(2));
        keep("C:\\app.lnk".into(), &png(3));
        APPS.write().unwrap().get_or_insert_default().insert("C:\\app.lnk".into());
        save(&f);
        CACHE.lock().unwrap().as_mut().unwrap().retain(|k, _| !["*.seektest", "C:\\Recent\\one file.lnk", "C:\\app.lnk"].contains(&k.as_str()));
        load_saved(&f);
        assert_eq!(cached("C:\\app.lnk"), Some(png(3)));
        assert_eq!(cached("*.seektest"), Some(png(1)));
        assert_eq!(cached("C:\\Recent\\one file.lnk"), None, "single files aren't saved");
        // a cut-off file loads what it can
        std::fs::write(&f, &std::fs::read(&f).unwrap()[..20]).unwrap();
        load_saved(&f);
        let _ = std::fs::remove_file(f);
    }

    #[cfg(windows)]
    #[test]
    fn real_icon() {
        let exe = std::env::var("SystemRoot").unwrap() + "\\notepad.exe";
        let (png, mime) = get(&exe, false).expect("notepad icon");
        assert_eq!(mime, "image/png");
        assert_eq!(&png[1..4], b"PNG");
    }

    /// cargo test --release bench_icons -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_icons() {
        let apps = crate::apps::load();
        let mut took: Vec<_> = apps.iter().map(|a| { let t = std::time::Instant::now(); let i = load(&a.target, false); (t.elapsed(), i.map_or(0, |i| i.0.len()), &a.name) }).collect();
        took.sort();
        let all: Duration = took.iter().map(|t| t.0).sum();
        println!("{} icons: {all:?} in total, {} KB; median {:?}, slowest {:?}", took.len(), took.iter().map(|t| t.1).sum::<usize>() >> 10, took[took.len() / 2].0, &took[took.len() - 3..]);
        let f = std::env::temp_dir().join("seek-bench-icons");
        apps.iter().for_each(|a| { get(&a.target, false); });
        save(&f);
        *CACHE.lock().unwrap() = None;
        let t = std::time::Instant::now();
        load_saved(&f);
        println!("all of them from disk: {:?}", t.elapsed());
    }
}
