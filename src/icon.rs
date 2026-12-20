//! Real app/file icons for the UI, served over the `icon://` URI scheme.

use std::collections::HashMap;
use std::sync::Mutex;

pub type Icon = Option<(Vec<u8>, &'static str)>;

static CACHE: Mutex<Option<HashMap<String, Icon>>> = Mutex::new(None);

/// Files of the same type share an icon, so cache by extension; executables, shortcuts,
/// folders and apps carry their own icon, so cache those by full path.
fn cache_key(target: &str) -> String {
    let p = std::path::Path::new(target);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let own = ["exe", "lnk", "ico", "url", "appref-ms", "msi", "desktop", "cpl", "scr", ""];
    if target.starts_with("shell:") || own.contains(&ext.as_str()) || p.is_dir() { target.to_string() } else { format!("*.{ext}") }
}

pub fn get(target: &str) -> Icon {
    let key = cache_key(target);
    if let Some(hit) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return hit.clone();
    }
    let icon = load(target);
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, icon.clone());
    icon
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
fn load(target: &str) -> Icon {
    use std::mem::size_of;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY};

    const SIZE_PX: i32 = 64; // drawn at 32 CSS px, crisp on 200% displays
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(target), None).ok()?;
        let hbm = f.GetImage(SIZE { cx: SIZE_PX, cy: SIZE_PX }, SIIGBF(SIIGBF_ICONONLY.0 | SIIGBF_BIGGERSIZEOK.0)).ok()?;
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
            e.write_header().ok()?.write_image_data(&px).ok()?;
        }
        Some((out, "image/png"))
    }
}

#[cfg(not(windows))]
fn load(target: &str) -> Icon {
    // shortcut: only .desktop app icons, looked up in hicolor + pixmaps; file-type icons fall back to the UI glyphs
    let text = std::fs::read_to_string(target).ok()?;
    let name = text.lines().find_map(|l| l.strip_prefix("Icon="))?.trim().to_string();
    let read = |p: &std::path::Path| -> Icon {
        let mime = if p.extension()? == "svg" { "image/svg+xml" } else { "image/png" };
        Some((std::fs::read(p).ok()?, mime))
    };
    if name.starts_with('/') {
        return read(std::path::Path::new(&name));
    }
    let mut bases: Vec<std::path::PathBuf> = dirs::data_local_dir().into_iter().map(|d| d.join("icons")).collect();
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
    read(&std::path::Path::new("/usr/share/pixmaps").join(format!("{name}.png")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn decode() {
        assert_eq!(super::url_decode("C%3A%5CUsers%5Ca%20b.txt"), "C:\\Users\\a b.txt");
        assert_eq!(super::url_decode("100%"), "100%");
    }

    #[cfg(windows)]
    #[test]
    fn real_icon() {
        let exe = std::env::var("SystemRoot").unwrap() + "\\notepad.exe";
        let (png, mime) = super::get(&exe).expect("notepad icon");
        assert_eq!(mime, "image/png");
        assert_eq!(&png[1..4], b"PNG");
    }
}
