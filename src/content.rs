//! Text *inside* images (OCR) and PDFs, kept in a SQLite FTS5 index.
//!
//! Search design follows gyotaku (github.com/xevrion/gyotaku, GPL-3.0; ideas only, no code copied):
//! a trigram FTS5 index so any part of a word matches, a LIKE fallback for terms under 3 letters,
//! newest files indexed first, and a folder watcher so new screenshots/downloads are searchable in seconds.
//!
//! Images: Windows' built-in OCR engine, or `tesseract` on Linux. PDFs: pdf-extract, run in a child
//! process with a timeout so one malformed PDF can't hang or crash the indexer.

use notify::{EventKind, RecursiveMode, Watcher};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const IMG_EXT: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"];
const SKIP_DIRS: &[&str] = &["node_modules", ".git", "appdata", "$recycle.bin", ".cache", "__pycache__", "target", "site-packages"];
const RESCAN_EVERY: Duration = Duration::from_secs(30 * 60);

pub struct Content {
    db: PathBuf,
    search_conn: Mutex<Option<Connection>>,
    pub roots: Vec<PathBuf>,
    pub status: Mutex<String>,
    ocr: bool,
    pdf: bool,
    watchers: Mutex<Vec<notify::RecommendedWatcher>>,
}

pub struct Hit {
    pub path: String,
    pub snippet: String,
}

fn open_db(p: &Path) -> rusqlite::Result<Connection> {
    let c = Connection::open(p)?;
    c.busy_timeout(Duration::from_secs(5))?;
    c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY, mtime INTEGER, kind TEXT);")?;
    let docs: Option<String> = c.query_row("SELECT sql FROM sqlite_master WHERE name='docs'", [], |r| r.get(0)).optional()?;
    match docs {
        None => c.execute_batch("CREATE VIRTUAL TABLE docs USING fts5(path UNINDEXED, kind UNINDEXED, body, tokenize='trigram');")?,
        // v1 used word tokens; move the already-read text over instead of OCR'ing everything again
        Some(sql) if !sql.contains("trigram") => c.execute_batch(
            "BEGIN;
             CREATE VIRTUAL TABLE docs_v2 USING fts5(path UNINDEXED, kind UNINDEXED, body, tokenize='trigram');
             INSERT INTO docs_v2(path, kind, body) SELECT path, kind, body FROM docs;
             DROP TABLE docs;
             ALTER TABLE docs_v2 RENAME TO docs;
             COMMIT;",
        )?,
        _ => {}
    }
    Ok(c)
}

fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Lowercased (ASCII only, so byte offsets stay valid) search terms.
fn terms_of(q: &str) -> Vec<String> {
    q.split_whitespace().map(|t| t.to_ascii_lowercase()).collect()
}

/// ~160 characters of `body` around the first match, with every term wrapped in «».
pub fn snippet(body: &str, terms: &[String]) -> String {
    let lb = body.to_ascii_lowercase();
    let first = terms.iter().filter_map(|t| lb.find(t.as_str())).min().unwrap_or(0);
    let mut start = first.saturating_sub(50);
    while !body.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + 160).min(body.len());
    while !body.is_char_boundary(end) {
        end += 1;
    }
    let (piece, lp) = (&body[start..end], &lb[start..end]);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut i = 0;
    while i < piece.len() {
        if let Some(t) = terms.iter().filter(|t| !t.is_empty() && lp[i..].starts_with(t.as_str())).max_by_key(|t| t.len()) {
            out.push('«');
            out.push_str(&piece[i..i + t.len()]);
            out.push('»');
            i += t.len();
        } else {
            let ch = piece[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    if end < body.len() {
        out.push('…');
    }
    out
}

fn kind_of(p: &Path, ocr: bool, pdf: bool) -> Option<&'static str> {
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if ocr && IMG_EXT.contains(&ext.as_str()) {
        Some("img")
    } else if pdf && ext == "pdf" {
        Some("pdf")
    } else {
        None
    }
}

fn skipped(p: &Path) -> bool {
    p.components().any(|c| SKIP_DIRS.contains(&c.as_os_str().to_string_lossy().to_lowercase().as_str()))
}

impl Content {
    pub fn new(db: PathBuf, mut roots: Vec<PathBuf>, ocr: bool, pdf: bool) -> Content {
        // Game Bar saves screenshots to Videos\Captures
        if let Some(cap) = dirs::video_dir().map(|v| v.join("Captures")).filter(|c| c.is_dir()) {
            if !roots.iter().any(|r| cap.starts_with(r)) {
                roots.push(cap);
            }
        }
        // migrates the schema before the indexer thread opens its own connection
        Content { search_conn: Mutex::new(open_db(&db).ok()), db, roots, status: Mutex::new("Reading text in images and PDFs…".into()), ocr, pdf, watchers: Default::default() }
    }

    /// Empty `q` lists the newest files that have text.
    pub fn search(&self, q: &str, kind: &str, limit: usize) -> Vec<Hit> {
        let terms = terms_of(q);
        let g = self.search_conn.lock().unwrap();
        let Some(c) = g.as_ref() else { return vec![] };
        let mut sql = String::from("SELECT docs.path, docs.body FROM docs JOIN files ON files.path = docs.path WHERE docs.kind = ?");
        let mut args = vec![kind.to_string()];
        let long: Vec<&String> = terms.iter().filter(|t| t.chars().count() >= 3).collect();
        if !long.is_empty() {
            sql += " AND docs MATCH ?";
            // quoted so punctuation and FTS operators in the query are literal text
            args.push(long.iter().map(|t| format!("\"{}\"", t.replace('"', "\"\""))).collect::<Vec<_>>().join(" "));
        }
        // trigram can't index terms under 3 characters; filter those with LIKE on the narrowed rows
        for t in terms.iter().filter(|t| t.chars().count() < 3) {
            sql += " AND docs.body LIKE ? ESCAPE '\\'";
            args.push(format!("%{}%", t.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
        }
        sql += if long.is_empty() { " ORDER BY files.mtime DESC" } else { " ORDER BY bm25(docs), files.mtime DESC" };
        sql += &format!(" LIMIT {limit}");
        let Ok(mut st) = c.prepare(&sql) else { return vec![] };
        st.query_map(params_from_iter(args), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map(|rows| rows.flatten().filter(|(p, _)| Path::new(p).exists()).map(|(path, body)| Hit { snippet: snippet(&body, &terms), path }).collect())
            .unwrap_or_default()
    }

    pub fn counts(&self) -> (i64, i64) {
        let g = self.search_conn.lock().unwrap();
        let Some(c) = g.as_ref() else { return (0, 0) };
        let n = |k: &str| c.query_row("SELECT count(*) FROM docs WHERE kind=?1", [k], |r| r.get(0)).unwrap_or(0);
        (n("img"), n("pdf"))
    }

    fn set_status(&self, s: String) {
        *self.status.lock().unwrap() = s;
    }

    /// Watch the folders and run the indexer in the background.
    pub fn start(self: &Arc<Self>) {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let (ocr, pdf) = (self.ocr, self.pdf);
        for root in &self.roots {
            let tx = tx.clone();
            let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let Ok(ev) = res else { return };
                if matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)) {
                    for p in ev.paths.into_iter().filter(|p| kind_of(p, ocr, pdf).is_some() && !skipped(p)) {
                        let _ = tx.send(p);
                    }
                }
            });
            if let Ok(mut w) = w {
                if w.watch(root, RecursiveMode::Recursive).is_ok() {
                    self.watchers.lock().unwrap().push(w);
                }
            }
        }
        let me = self.clone();
        std::thread::spawn(move || me.run(rx));
    }

    fn run(&self, rx: Receiver<PathBuf>) {
        low_priority_thread();
        let Ok(c) = open_db(&self.db) else {
            self.set_status("Content index could not open its database".into());
            return;
        };
        loop {
            if let Err(e) = self.pass(&c, &rx) {
                self.set_status(format!("Content index error: {e}"));
            }
            let deadline = Instant::now() + RESCAN_EVERY;
            loop {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(p) => self.index_new(&c, &rx, p),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }

    /// A file appeared or changed: wait until it's done being written, then read it (plus any others that arrived).
    fn index_new(&self, c: &Connection, rx: &Receiver<PathBuf>, first: PathBuf) {
        std::thread::sleep(Duration::from_millis(1500));
        let mut batch: HashSet<PathBuf> = HashSet::from([first]);
        batch.extend(rx.try_iter());
        for p in batch {
            let _ = self.index_one(c, &p, None);
        }
        let (i, p) = self.counts();
        self.set_status(format!("Text found in {i} images and {p} PDFs · watching for new ones"));
    }

    /// Read one file if it is new or changed since last time; drop it from the index if it's gone.
    fn index_one(&self, c: &Connection, p: &Path, known: Option<i64>) -> rusqlite::Result<()> {
        let ps = p.to_string_lossy().to_string();
        let Some(kind) = kind_of(p, self.ocr, self.pdf) else { return Ok(()) };
        let md = match std::fs::metadata(p) {
            Ok(md) if md.is_file() => md,
            _ => {
                c.execute("DELETE FROM files WHERE path=?1", [&ps])?;
                c.execute("DELETE FROM docs WHERE path=?1", [&ps])?;
                return Ok(());
            }
        };
        // huge files are slow and rarely what you want (icons are skipped by shape inside ocr_image)
        if md.len() > 60_000_000 {
            return Ok(());
        }
        let mtime = mtime_of(&md);
        let known = match known {
            Some(k) => Some(k),
            None => c.query_row("SELECT mtime FROM files WHERE path=?1", [&ps], |r| r.get(0)).optional()?,
        };
        if known == Some(mtime) {
            return Ok(());
        }
        let text = if kind == "img" { ocr_image(&ps) } else { pdf_text_isolated(&ps) };
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        c.execute("DELETE FROM docs WHERE path=?1", [&ps])?;
        c.execute("INSERT OR REPLACE INTO files(path, mtime, kind) VALUES(?1, ?2, ?3)", params![ps, mtime, kind])?;
        if !text.is_empty() {
            c.execute("INSERT INTO docs(path, kind, body) VALUES(?1, ?2, ?3)", params![ps, kind, text])?;
        }
        Ok(())
    }

    /// Full sweep: newest files first, drop deleted ones. New files from the watcher jump the queue.
    fn pass(&self, c: &Connection, rx: &Receiver<PathBuf>) -> rusqlite::Result<()> {
        let known: HashMap<String, i64> = {
            let mut st = c.prepare("SELECT path, mtime FROM files")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect()
        };
        let mut todo = vec![];
        let mut seen = HashSet::new();
        for root in &self.roots {
            let walk = jwalk::WalkDir::new(root).skip_hidden(true).process_read_dir(|_, _, _, children| {
                children.retain(|c| c.as_ref().is_ok_and(|e| !(e.file_type.is_dir() && SKIP_DIRS.contains(&e.file_name.to_string_lossy().to_lowercase().as_str()))))
            });
            for e in walk.into_iter().flatten().filter(|e| e.file_type.is_file()) {
                let p = e.path();
                if kind_of(&p, self.ocr, self.pdf).is_none() {
                    continue;
                }
                let Ok(md) = e.metadata() else { continue };
                let ps = p.to_string_lossy().to_string();
                let mtime = mtime_of(&md);
                if seen.insert(ps.clone()) && known.get(&ps) != Some(&mtime) {
                    todo.push((mtime, p));
                }
            }
        }
        for gone in known.keys().filter(|k| !seen.contains(*k)) {
            c.execute("DELETE FROM files WHERE path=?1", [gone])?;
            c.execute("DELETE FROM docs WHERE path=?1", [gone])?;
        }
        todo.sort_by_key(|(m, _)| -m); // recent screenshots are the ones people search for
        let total = todo.len();
        for (n, (_, p)) in todo.into_iter().enumerate() {
            for fresh in rx.try_iter().collect::<HashSet<_>>() {
                let _ = self.index_one(c, &fresh, None);
            }
            self.set_status(format!("Reading text: {}/{} — {}", n + 1, total, p.file_name().unwrap_or_default().to_string_lossy()));
            self.index_one(c, &p, known.get(&*p.to_string_lossy()).copied())?;
        }
        let (i, p) = self.counts();
        self.set_status(format!("Text found in {i} images and {p} PDFs · watching for new ones"));
        Ok(())
    }
}

fn low_priority_thread() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
    // shortcut: no idle priority on Linux yet; use SCHED_IDLE via libc if indexing ever competes with the desktop
}

/// Entry point for the child process: `seek --pdf-text <file>` prints the PDF's text.
pub fn pdf_text(path: &str) -> String {
    let mut s = match std::panic::catch_unwind(|| pdf_extract::extract_text(path)) {
        Ok(Ok(s)) => s,
        _ => String::new(),
    };
    if s.len() > 400_000 {
        let mut cut = 400_000;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

/// Runs `pdf_text` in a child process that is killed after 30 s.
fn pdf_text_isolated(path: &str) -> String {
    let Ok(exe) = std::env::current_exe() else { return String::new() };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--pdf-text", path]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    let Ok(mut child) = cmd.spawn() else { return String::new() };
    let mut out = child.stdout.take().unwrap();
    // read on another thread: a big PDF fills the pipe before the child exits
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(40)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    reader.join().unwrap_or_default()
}

/// Tiny images and square ones up to 256 px are icons, not screenshots; a small snip of text (wide, short) is kept.
fn is_icon(w: u32, h: u32) -> bool {
    h < 12 || w < 24 || (w == h && w <= 256)
}

#[cfg(windows)]
pub fn ocr_image(path: &str) -> String {
    use windows::core::HSTRING;
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};
    let run = || -> windows::core::Result<String> {
        let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
        let stream = file.OpenAsync(FileAccessMode::Read)?.join()?;
        let dec = BitmapDecoder::CreateAsync(&stream)?.join()?;
        let (w, h, max) = (dec.PixelWidth()?, dec.PixelHeight()?, OcrEngine::MaxImageDimension()?);
        if is_icon(w, h) {
            return Ok(String::new());
        }
        if w > max || h > max {
            return Ok(String::new()); // shortcut: very large images are skipped; scale them down to support
        }
        let bmp = dec.GetSoftwareBitmapConvertedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied)?.join()?;
        Ok(engine.RecognizeAsync(&bmp)?.join()?.Text()?.to_string_lossy())
    };
    run().unwrap_or_default()
}

#[cfg(not(windows))]
pub fn ocr_image(path: &str) -> String {
    std::process::Command::new("tesseract")
        .args([path, "stdout"])
        .stderr(std::process::Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_shapes() {
        assert!(is_icon(32, 32) && is_icon(256, 256) && is_icon(10, 400));
        assert!(!is_icon(300, 30) && !is_icon(1920, 1080) && !is_icon(512, 512));
    }

    #[test]
    fn snippet_marks_terms() {
        let t = terms_of("WHITE thi");
        assert_eq!(snippet("is that white thingy", &t), "is that «white» «thi»ngy");
        assert!(snippet(&"x".repeat(300), &terms_of("zz")).ends_with('…'));
        assert_eq!(snippet("héllo wörld", &terms_of("rld")), "héllo wö«rld»");
    }

    #[test]
    fn search_substring_short_terms_and_migration() {
        let db = std::env::temp_dir().join(format!("seek-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let me = std::env::current_exe().unwrap().to_string_lossy().to_string(); // a path that exists
        {
            // a v1 database with word tokens must be migrated, keeping its rows
            let c = Connection::open(&db).unwrap();
            c.execute_batch("CREATE TABLE files(path TEXT PRIMARY KEY, mtime INTEGER, kind TEXT);
                CREATE VIRTUAL TABLE docs USING fts5(path UNINDEXED, kind UNINDEXED, body, tokenize='unicode61 remove_diacritics 2');").unwrap();
            c.execute("INSERT INTO files VALUES(?1, 5, 'pdf')", [&me]).unwrap();
            c.execute("INSERT INTO docs(path, kind, body) VALUES(?1, 'pdf', 'Invoice number 4471 for brightwater.io Acme Corp')", [&me]).unwrap();
        }
        let ct = Content::new(db.clone(), vec![], true, true);
        assert_eq!(ct.search("ghtwat", "pdf", 10).len(), 1, "substring inside a word");
        assert_eq!(ct.search("ACME invo", "pdf", 10).len(), 1, "case-insensitive, several terms");
        assert_eq!(ct.search("acme 44", "pdf", 10).len(), 1, "short term via LIKE");
        assert_eq!(ct.search("44", "pdf", 10).len(), 1, "only short terms");
        assert!(ct.search("acme zebra", "pdf", 10).is_empty());
        assert!(ct.search("acme", "img", 10).is_empty());
        assert!(ct.search("\" OR ( NEAR %_", "pdf", 10).is_empty(), "hostile input is literal");
        assert_eq!(ct.search("", "pdf", 10).len(), 1, "empty query lists newest");
        assert!(ct.search("bright", "pdf", 10)[0].snippet.contains("«bright»water"));
        drop(ct);
        let _ = std::fs::remove_file(db);
    }
}

#[cfg(test)]
mod real_files {
    /// cargo test real_files -- --ignored   (with SEEK_IMG / SEEK_PDF pointing at files that contain text)
    #[test]
    #[ignore]
    fn extract() {
        #[cfg(windows)]
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
        }
        if let Ok(p) = std::env::var("SEEK_IMG") {
            println!("OCR: {:?}", super::ocr_image(&p));
        }
        if let Ok(p) = std::env::var("SEEK_PDF") {
            println!("PDF: {:?}", super::pdf_text(&p));
        }
    }
}
