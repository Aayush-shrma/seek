//! The website icons the browsers on this PC saved. Read from their own files, never online.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Every profile's folder; true: Firefox and its family.
fn profiles() -> Vec<(PathBuf, bool)> {
    let (local, roaming) = (dirs::data_local_dir().unwrap_or_default(), dirs::config_dir().unwrap_or_default());
    let home = dirs::home_dir().unwrap_or_default();
    let (fox, chrome): (Vec<PathBuf>, Vec<PathBuf>) = if cfg!(windows) {
        (["Mozilla/Firefox", "zen", "librewolf", "Waterfox"].iter().map(|p| roaming.join(p).join("Profiles")).collect(),
         ["Google/Chrome", "Microsoft/Edge", "BraveSoftware/Brave-Browser", "Vivaldi", "Chromium"].iter().map(|p| local.join(p).join("User Data")).chain([roaming.join("Opera Software/Opera Stable"), roaming.join("Opera Software/Opera GX Stable")]).collect())
    } else {
        ([".mozilla/firefox", "snap/firefox/common/.mozilla/firefox", ".var/app/org.mozilla.firefox/.mozilla/firefox", ".zen", ".librewolf"].iter().map(|p| home.join(p)).collect(),
         ["google-chrome", "microsoft-edge", "BraveSoftware/Brave-Browser", "vivaldi", "chromium", "opera"].iter().map(|p| roaming.join(p)).collect())
    };
    let inside = |dirs: Vec<PathBuf>, file: &'static str, fox: bool| dirs.into_iter().flat_map(move |d| {
        std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()).chain([d]).filter(move |p| p.join(file).is_file()).map(move |p| (p, fox)).collect::<Vec<_>>()
    });
    inside(fox, "places.sqlite", true).chain(inside(chrome, "History", false)).collect()
}

/// `f` on the database, also while its browser is running: Chrome locks its files, so then without asking for the lock.
fn read<T>(db: &Path, f: impl Fn(&rusqlite::Connection) -> rusqlite::Result<T>) -> Option<T> {
    use rusqlite::{Connection, OpenFlags};
    let path = db.to_string_lossy().replace('\\', "/").replace('%', "%25").replace('?', "%3f").replace('#', "%23");
    ["mode=ro", "immutable=1"].iter().find_map(|how| {
        let c = Connection::open_with_flags(format!("file:{}{path}?{how}", if cfg!(windows) { "/" } else { "" }), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
        let _ = c.busy_timeout(Duration::from_millis(100));
        f(&c).ok()
    })
}

/// The icon a browser saved for `host`, the biggest that isn't a waste.
pub fn favicon(host: &str) -> Option<(Vec<u8>, &'static str)> {
    if host.is_empty() || !host.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-') {
        return None; // it goes into a pattern
    }
    let mut found: Vec<(i64, Vec<u8>)> = vec![];
    for (dir, fox) in profiles() {
        // one index range per way to write the address: these tables are big
        let (file, sql) = if fox {
            ("favicons.sqlite", "SELECT i.width, i.data FROM moz_pages_w_icons p JOIN moz_icons_to_pages t ON t.page_id = p.id JOIN moz_icons i ON i.id = t.icon_id WHERE p.page_url >= ?1 AND p.page_url < ?2 LIMIT 40")
        } else {
            ("Favicons", "SELECT b.width, b.image_data FROM icon_mapping m JOIN favicon_bitmaps b ON b.icon_id = m.icon_id WHERE m.page_url >= ?1 AND m.page_url < ?2 LIMIT 40")
        };
        for start in [format!("https://{host}/"), format!("https://www.{host}/"), format!("http://{host}/")] {
            let end = format!("{}0", start.trim_end_matches('/')); // '0' comes after '/'
            found.extend(read(&dir.join(file), |c| c.prepare(sql)?.query_map([&start, &end], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()).unwrap_or_default());
        }
    }
    // Firefox notes 65535 for pictures without a size
    found.into_iter().filter_map(|(w, b)| Some((w, picture(&b)?, b))).max_by_key(|(w, ..)| if *w <= 256 || *w == 65535 { (*w).min(128) } else { 1 }).map(|(_, mime, b)| (b, mime))
}

fn picture(b: &[u8]) -> Option<&'static str> {
    match b {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', ..] => Some("image/webp"),
        [0, 0, 1, 0, ..] => Some("image/x-icon"),
        _ => memchr::memmem::find(&b[..b.len().min(1000)], b"<svg").map(|_| "image/svg+xml"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_locked_database() {
        let db = std::env::temp_dir().join(format!("seek #50% {}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("PRAGMA locking_mode = EXCLUSIVE; CREATE TABLE a(b); INSERT INTO a VALUES (7); BEGIN EXCLUSIVE;").unwrap();
        assert_eq!(read(&db, |c| c.query_row("SELECT b FROM a", [], |r| r.get::<_, i64>(0))), Some(7));
        drop(c);
        std::fs::remove_file(&db).unwrap();
        assert!(read(&db, |_| Ok(())).is_none(), "never made by looking");
        assert_eq!((picture(b"\x89PNG.."), picture(b"<?xml?><svg "), picture(b"<html>")), (Some("image/png"), Some("image/svg+xml"), None));
        assert!(favicon("a%' OR 1=1").is_none());
    }

    /// Numbers only: cargo test --release live_sites -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_sites() {
        println!("{} profiles", profiles().len());
        for h in ["github.com", "tauri.app", "crates.io", "no-such-site.example"] {
            let t = std::time::Instant::now();
            println!("{h}: {:?} {:?}", favicon(h).map(|i| (i.0.len(), i.1)), t.elapsed());
        }
    }
}
