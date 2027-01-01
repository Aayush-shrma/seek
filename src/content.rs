//! Text *inside* images (OCR), PDFs and documents (see `docs.rs`), kept in a SQLite FTS5 index.
//!
//! Search design follows gyotaku (github.com/xevrion/gyotaku, GPL-3.0; ideas only, no code copied):
//! a trigram FTS5 index so any part of a word matches, a LIKE fallback for terms under 3 letters,
//! newest files indexed first, and a folder watcher so new screenshots/downloads are searchable in seconds.
//!
//! Images: Windows' built-in OCR engine, or `tesseract` on Linux. PDFs: pdf-extract, run in a child
//! process with a timeout so one malformed PDF can't hang or crash the indexer.

use crate::files::inside;
use notify::{EventKind, RecursiveMode, Watcher};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const IMG_EXT: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"];
const SKIP_DIRS: &[&str] = &["node_modules", ".git", "appdata", "$recycle.bin", ".cache", "__pycache__", "target", "site-packages"];
const RESCAN_EVERY: Duration = Duration::from_secs(30 * 60);

pub struct Content {
    db: PathBuf,
    search_conn: Mutex<Option<Connection>>,
    roots: RwLock<Vec<PathBuf>>,
    /// Folders inside those that aren't read.
    excluded: RwLock<Vec<PathBuf>>,
    /// Folders that weren't there at the last pass.
    offline: RwLock<Vec<PathBuf>>,
    /// The English text and what fills its {0}, {1}…: translated when it's shown.
    pub status: Mutex<(&'static str, Vec<String>)>,
    ocr: AtomicBool,
    pdf: AtomicBool,
    docs: AtomicBool,
    watchers: Mutex<Vec<notify::RecommendedWatcher>>,
    /// Wakes the indexer; set once it runs.
    tx: Mutex<Option<Sender<PathBuf>>>,
    /// Folders or switches changed: do a full pass as soon as the current one ends.
    rescan: AtomicBool,
    /// How many files a full pass reads at the same time.
    pub readers: AtomicUsize,
}

/// The folders to read, plus Game Bar's capture folder (screenshots land in Videos\Captures).
fn with_captures(mut roots: Vec<PathBuf>) -> Vec<PathBuf> {
    if let Some(cap) = dirs::video_dir().map(|v| v.join("Captures")).filter(|c| c.is_dir()) {
        if !roots.iter().any(|r| cap.starts_with(r)) {
            roots.push(cap);
        }
    }
    roots
}

pub struct Hit {
    pub path: String,
    pub kind: String,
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
    // v2 OCR reads each image several ways; mark old image rows stale so they're re-read (text stays searchable meanwhile)
    if c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 2 {
        c.execute_batch("UPDATE files SET mtime = -1 WHERE kind = 'img'; PRAGMA user_version = 2;")?;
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

/// How well `body` matches the query, or None if too few terms are in it. Every term must be there for one or
/// two terms; longer queries may miss one (OCR often misreads a word). The whole phrase and closeness score highest.
fn rank(body: &str, terms: &[String]) -> Option<i64> {
    // in small letters (not just ASCII, so ÜBER matches über), with one space wherever there's white space
    let mut lb = String::with_capacity(body.len());
    for c in body.chars() {
        if !c.is_whitespace() {
            lb.extend(c.to_lowercase());
        } else if !lb.is_empty() && !lb.ends_with(' ') {
            lb.push(' ');
        }
    }
    let terms: Vec<String> = terms.iter().map(|t| t.to_lowercase()).collect();
    // words under 3 letters ("i", "to") are inside almost every text: they help the phrase, not the count
    let long: Vec<&String> = terms.iter().filter(|t| t.chars().count() >= 3).collect();
    let pos: Vec<usize> = long.iter().filter_map(|t| lb.find(t.as_str())).collect();
    let need = if long.len() <= 2 { long.len() } else { long.len() - 1 };
    if pos.len() < need || pos.is_empty() {
        return None;
    }
    let phrase = terms.len() > 1 && lb.contains(&terms.join(" "));
    let span = pos.iter().max().unwrap() - pos.iter().min().unwrap();
    Some(pos.len() as i64 * 100 + if phrase { 1000 } else { 0 } + (100 - span as i64 / 4).max(0))
}

/// Appends the words of `text` that aren't in `acc` yet (case-insensitive), so several OCR passes add up.
fn merge_words(acc: &mut String, text: &str) {
    let seen: HashSet<String> = acc.split_whitespace().map(str::to_lowercase).collect();
    for w in text.split_whitespace() {
        if !seen.contains(&w.to_lowercase()) {
            if !acc.is_empty() {
                acc.push(' ');
            }
            acc.push_str(w);
        }
    }
}

/// Lowercases `s` and maps offsets both ways, so matches in the lowered text can be marked in the original even
/// when lowercasing changes byte lengths.
fn lower_map(s: &str) -> (String, Vec<usize>, Vec<usize>) {
    let mut lower = String::with_capacity(s.len());
    let mut orig_at = Vec::with_capacity(s.len() + 1); // lowered byte -> original char start
    let mut lower_at = vec![0; s.len() + 1]; // original char start -> lowered byte
    for (i, ch) in s.char_indices() {
        lower_at[i] = lower.len();
        for l in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let n = l.encode_utf8(&mut buf).len();
            orig_at.extend(std::iter::repeat(i).take(n));
            lower.push(l);
        }
    }
    orig_at.push(s.len());
    lower_at[s.len()] = lower.len();
    (lower, orig_at, lower_at)
}

/// ~160 characters of `body` around the first match, with every term wrapped in «».
pub fn snippet(body: &str, terms: &[String]) -> String {
    // a lone letter would light up all over the text; mark it only if the query has nothing longer
    let longest = terms.iter().map(|t| t.len()).max().unwrap_or(0);
    let terms: Vec<String> = terms.iter().filter(|t| t.len() > 1 || longest <= 1).map(|t| t.to_lowercase()).collect();
    let terms = &terms[..];
    let (lb, orig_at, _) = lower_map(body);
    let first = terms.iter().filter_map(|t| lb.find(t.as_str())).min().unwrap_or(0);
    let first = orig_at.get(first).copied().unwrap_or(0);
    let mut start = first.saturating_sub(50);
    while !body.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + 160).min(body.len());
    while !body.is_char_boundary(end) {
        end += 1;
    }
    let piece = &body[start..end];
    let (lp, orig_of_lower, lower_at) = lower_map(piece);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut i = 0;
    while i < piece.len() {
        let li = lower_at[i];
        if let Some(t) = terms.iter().filter(|t| !t.is_empty() && lp[li..].starts_with(t.as_str())).max_by_key(|t| t.len()) {
            let last = orig_of_lower[li + t.len() - 1];
            let end_i = last + piece[last..].chars().next().unwrap().len_utf8();
            out.push('«');
            out.push_str(&piece[i..end_i]);
            out.push('»');
            i = end_i;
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

/// What's read: images, PDFs, documents.
pub type On = [bool; 3];
const ALL: On = [true; 3];

fn kind_of(p: &Path, [ocr, pdf, docs]: On) -> Option<&'static str> {
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if ocr && IMG_EXT.contains(&ext.as_str()) {
        Some("img")
    } else if pdf && ext == "pdf" {
        Some("pdf")
    } else if docs {
        crate::docs::kind(p)
    } else {
        None
    }
}

fn skipped(p: &Path) -> bool {
    p.components().any(|c| SKIP_DIRS.contains(&c.as_os_str().to_string_lossy().to_lowercase().as_str()))
}

/// Should `p`, which wasn't found, be forgotten? Not if it may come back (an unplugged drive, a network folder, a
/// folder that couldn't be read just now): reading everything again takes hours.
fn gone(p: &Path, roots: &[PathBuf], offline: &[PathBuf]) -> bool {
    let Some(root) = roots.iter().find(|r| p.starts_with(r)) else { return true }; // its folder was removed in Settings
    if offline.iter().any(|r| p.starts_with(r)) {
        return false;
    }
    let inside = p.strip_prefix(root).unwrap_or(p);
    match p.try_exists() {
        Ok(there) => !there || skipped(inside) || inside.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')),
        Err(_) => false,
    }
}

fn offline(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots.iter().filter(|r| !r.is_dir()).cloned().collect()
}

impl Content {
    pub fn new(db: PathBuf, roots: Vec<PathBuf>, excluded: Vec<PathBuf>, [ocr, pdf, docs]: On) -> Content {
        // migrates the schema before the indexer thread opens its own connection
        Content {
            search_conn: Mutex::new(open_db(&db).ok()),
            db,
            roots: RwLock::new(with_captures(roots)),
            excluded: RwLock::new(excluded),
            offline: Default::default(),
            status: Mutex::new(("Reading the text in your files…", vec![])),
            ocr: AtomicBool::new(ocr),
            pdf: AtomicBool::new(pdf),
            docs: AtomicBool::new(docs),
            watchers: Default::default(),
            tx: Default::default(),
            rescan: AtomicBool::new(false),
            readers: AtomicUsize::new(1),
        }
    }

    fn kinds(&self) -> On {
        [self.ocr.load(Relaxed) && can_ocr(), self.pdf.load(Relaxed), self.docs.load(Relaxed)]
    }

    /// New folders or switches from Settings, applied without a restart. Files in removed folders drop out on the next pass;
    /// what a switched-off kind already read is kept, so switching it back on doesn't read everything again.
    pub fn configure(self: &Arc<Self>, roots: Vec<PathBuf>, excluded: Vec<PathBuf>, [ocr, pdf, docs]: On) {
        *self.excluded.write().unwrap() = excluded;
        *self.roots.write().unwrap() = with_captures(roots);
        self.ocr.store(ocr, Relaxed);
        self.pdf.store(pdf, Relaxed);
        self.docs.store(docs, Relaxed);
        if self.tx.lock().unwrap().is_none() {
            if ocr || pdf || docs {
                self.start();
            }
            return;
        }
        self.watch();
        self.rescan_now();
    }

    pub fn rescan_now(&self) {
        self.rescan.store(true, Relaxed);
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            let _ = tx.send(PathBuf::new()); // empty path = wake up
        }
    }

    /// Empty `q` lists the newest files that have text. An empty `kind` is every kind that's switched on.
    pub fn search(&self, q: &str, kind: &str, limit: usize) -> Vec<Hit> {
        let terms = terms_of(q);
        let g = self.search_conn.lock().unwrap();
        let Some(c) = g.as_ref() else { return vec![] };
        let long: Vec<&String> = terms.iter().filter(|t| t.chars().count() >= 3).collect();
        let mut sql = "SELECT docs.rowid FROM docs JOIN files ON files.path = docs.path WHERE (docs.kind = ?1 OR ?1 = '')".to_string();
        let mut args = vec![kind.to_string()];
        if kind.is_empty() {
            let on = self.kinds();
            sql += ["", " AND docs.kind <> 'img'"][!on[0] as usize];
            sql += ["", " AND docs.kind <> 'pdf'"][!on[1] as usize];
            sql += ["", " AND docs.kind IN ('img', 'pdf')"][!on[2] as usize];
        }
        // can't be opened now, and asking a missing network folder about every hit is slow; what was just excluded goes with the next pass
        for r in self.offline.read().unwrap().iter().chain(self.excluded.read().unwrap().iter()) {
            args.push(format!("{}{}", r.to_string_lossy().trim_end_matches(std::path::MAIN_SEPARATOR), std::path::MAIN_SEPARATOR));
            let case = if cfg!(windows) { " COLLATE NOCASE" } else { "" };
            sql += &format!(" AND substr(docs.path, 1, length(?{0})) <> ?{0}{case}", args.len());
        }
        let ids = |sql: &str, args: Vec<String>| -> Vec<i64> {
            let Ok(mut st) = c.prepare(sql) else { return vec![] };
            st.query_map(params_from_iter(args), |r| r.get(0)).map(|r| r.flatten().collect()).unwrap_or_default()
        };
        let mut found = if long.is_empty() {
            // trigram can't index terms under 3 characters: LIKE, newest first
            for t in &terms {
                sql += &format!(" AND docs.body LIKE ?{} ESCAPE '\\'", args.len() + 1);
                args.push(format!("%{}%", t.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
            }
            ids(&format!("{sql} ORDER BY files.mtime DESC LIMIT {limit}"), args)
        } else {
            // all long terms first, so old exact matches aren't pushed out by 2000 newer common-word files;
            // only when that finds fewer than asked for, add the any-term matches (OCR misreads words)
            // texts with the only word there is are all as good: the newest ones will do
            let most = if terms.len() == 1 { limit } else { 2000 };
            let query = |join: &str| {
                let expr = long.iter().map(|t| format!("\"{}\"", t.replace('"', "\"\""))).collect::<Vec<_>>().join(join);
                let mut a = args.clone();
                a.push(expr);
                ids(&format!("{sql} AND docs MATCH ?{} ORDER BY files.mtime DESC LIMIT {most}", a.len()), a)
            };
            let all = query(" AND ");
            if all.len() < limit && long.len() > 1 {
                let mut seen = HashSet::new();
                query(" OR ").into_iter().chain(all).filter(|id| seen.insert(*id)).collect()
            } else {
                all
            }
        };
        // one text at a time: 2000 long ones at once would take hundreds of MB
        let Ok(mut read) = c.prepare("SELECT path, kind, body FROM docs WHERE rowid = ?1") else { return vec![] };
        if terms.len() > 1 && !long.is_empty() {
            let mut ranked: Vec<(i64, i64)> = found.into_iter().filter_map(|id| Some((read.query_row([id], |r| Ok(rank(r.get_ref(2)?.as_str()?, &terms))).ok()??, id))).collect();
            ranked.sort_by_key(|r| -r.0); // ties: newest first, as they came
            ranked.truncate(limit);
            found = ranked.into_iter().map(|r| r.1).collect();
        }
        let hit = |id| read.query_row([id], |r| Ok(Hit { path: r.get(0)?, kind: r.get(1)?, snippet: snippet(r.get_ref(2)?.as_str()?, &terms) })).ok();
        found.into_iter().filter_map(hit).filter(|h| Path::new(&h.path).exists()).collect()
    }

    /// Images, PDFs and documents with text.
    pub fn counts(&self) -> [i64; 3] {
        let g = self.search_conn.lock().unwrap();
        let Some(c) = g.as_ref() else { return [0; 3] };
        let n = |is: &str| c.query_row(&format!("SELECT count(*) FROM docs WHERE kind {is}"), [], |r| r.get(0)).unwrap_or(0);
        [n("= 'img'"), n("= 'pdf'"), n("NOT IN ('img', 'pdf')")]
    }

    fn set_status(&self, s: &'static str, args: &[&dyn ToString]) {
        *self.status.lock().unwrap() = (s, args.iter().map(|a| a.to_string()).collect());
    }

    fn done(&self) {
        let [i, p, d] = self.counts();
        if self.ocr.load(Relaxed) && !can_ocr() {
            return self.set_status("Install tesseract-ocr and restart Seek to search the text in images", &[]);
        }
        self.set_status("Text found in {0} images, {1} PDFs and {2} documents · watching for new ones", &[&i, &p, &d]);
    }

    pub fn status(&self) -> String {
        let s = self.status.lock().unwrap();
        crate::lang::f(s.0, &s.1.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// Watch the folders and run the indexer in the background.
    pub fn start(self: &Arc<Self>) {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        *self.tx.lock().unwrap() = Some(tx);
        let me = self.clone();
        std::thread::spawn(move || {
            me.watch(); // Linux needs a watch on every folder: too slow for the thread that opens the window
            me.run(rx)
        });
    }

    /// (Re)create one watcher per folder; each sends the paths of files that can be read (the indexer checks the switches).
    fn watch(&self) {
        let Some(tx) = self.tx.lock().unwrap().clone() else { return };
        let mut ws = self.watchers.lock().unwrap();
        ws.clear();
        for root in self.roots.read().unwrap().iter() {
            let (tx, base) = (tx.clone(), root.clone());
            let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let Ok(ev) = res else { return };
                if matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)) {
                    for p in ev.paths.into_iter().filter(|p| kind_of(p, ALL).is_some() && !skipped(p.strip_prefix(&base).unwrap_or(p))) {
                        let _ = tx.send(p);
                    }
                }
            });
            if let Ok(mut w) = w {
                if w.watch(root, RecursiveMode::Recursive).is_ok() {
                    ws.push(w);
                }
            }
        }
    }

    fn run(&self, rx: Receiver<PathBuf>) {
        low_priority_thread();
        let Ok(c) = open_db(&self.db) else {
            self.set_status("Content index could not open its database", &[]);
            return;
        };
        if !can_ocr() {
            // earlier versions noted these as read; without this they'd never be, even once tesseract is there
            let _ = c.execute("DELETE FROM files WHERE kind = 'img' AND path NOT IN (SELECT path FROM docs)", []);
        }
        loop {
            self.rescan.store(false, Relaxed);
            if let Err(e) = self.pass(&c, &rx) {
                self.set_status("Content index error: {0}", &[&e]);
            }
            if self.rescan.load(Relaxed) {
                continue; // settings changed during that pass
            }
            let deadline = Instant::now() + RESCAN_EVERY;
            loop {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now()).min(Duration::from_secs(60))) {
                    Ok(p) if p.as_os_str().is_empty() => break,
                    Ok(p) => {
                        self.index_new(&c, &rx, p);
                        if self.rescan.load(Relaxed) {
                            break; // it may have swallowed the wake-up for new settings
                        }
                    }
                    Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline || self.drive_is_back() => break,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }

    /// Notes which folders are offline now. Did one come back? Then it's watched again, and needs a pass.
    fn drive_is_back(&self) -> bool {
        let roots = self.roots.read().unwrap().clone(); // not locked while a missing network folder takes its time
        let now = offline(&roots);
        let back = self.offline.read().unwrap().iter().any(|r| !now.contains(r));
        *self.offline.write().unwrap() = now;
        if back {
            self.watch();
        }
        back
    }

    /// A file appeared or changed: wait until it's done being written, then read it (plus any others that arrived).
    fn index_new(&self, c: &Connection, rx: &Receiver<PathBuf>, first: PathBuf) {
        std::thread::sleep(Duration::from_millis(1500));
        let mut batch: HashSet<PathBuf> = HashSet::from([first]);
        batch.extend(rx.try_iter());
        for p in batch {
            let _ = self.index_one(c, &p, None);
        }
        self.done();
    }

    /// Read one file if it is new or changed since last time; drop it from the index if it's gone.
    fn index_one(&self, c: &Connection, p: &Path, known: Option<i64>) -> rusqlite::Result<()> {
        match self.wants(c, p, known)? {
            Some((kind, mtime)) => store(c, p, kind, mtime, &read_text(p, kind)),
            None => Ok(()),
        }
    }

    /// (kind, modified) if the file has to be read.
    fn wants(&self, c: &Connection, p: &Path, known: Option<i64>) -> rusqlite::Result<Option<(&'static str, i64)>> {
        // A path that is not UTF-8 cannot be stored without turning its bad bytes into U+FFFD, which is not the
        // file on disk: skip it instead of indexing a path that cannot be opened.
        let Some(ps) = p.to_str() else { return Ok(None) };
        let Some(kind) = kind_of(p, self.kinds()) else { return Ok(None) };
        if inside(p, &self.excluded.read().unwrap()) {
            c.execute("DELETE FROM files WHERE path=?1", [ps])?;
            c.execute("DELETE FROM docs WHERE path=?1", [ps])?;
            return Ok(None);
        }
        let md = match std::fs::metadata(p) {
            Ok(md) if md.is_file() => md,
            _ => {
                let roots = self.roots.read().unwrap().clone();
                if gone(p, &roots, &offline(&roots)) {
                    c.execute("DELETE FROM files WHERE path=?1", [ps])?;
                    c.execute("DELETE FROM docs WHERE path=?1", [ps])?;
                }
                return Ok(None);
            }
        };
        // huge files are slow and rarely what you want (icons are skipped by shape inside ocr_image)
        if md.len() > 60_000_000 {
            return Ok(None);
        }
        let mtime = mtime_of(&md);
        let known = match known {
            Some(k) => Some(k),
            None => c.query_row("SELECT mtime FROM files WHERE path=?1", [ps], |r| r.get(0)).optional()?,
        };
        Ok((known != Some(mtime)).then_some((kind, mtime)))
    }

    /// Full sweep: newest files first, drop deleted ones. New files from the watcher jump the queue.
    fn pass(&self, c: &Connection, rx: &Receiver<PathBuf>) -> rusqlite::Result<()> {
        let known: HashMap<String, i64> = {
            let mut st = c.prepare("SELECT path, mtime FROM files")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect()
        };
        let mut todo = vec![];
        let mut seen = HashSet::new();
        let on = self.kinds();
        let roots = self.roots.read().unwrap().clone();
        let excluded = Arc::new(self.excluded.read().unwrap().clone());
        for root in roots.iter().filter(|r| !inside(r, &excluded)) {
            let excluded = excluded.clone();
            let walk = jwalk::WalkDir::new(root).skip_hidden(true).process_read_dir(move |_, _, _, children| {
                children.retain(|c| c.as_ref().is_ok_and(|e| !(e.file_type.is_dir() && (SKIP_DIRS.contains(&e.file_name.to_string_lossy().to_lowercase().as_str()) || inside(&e.path(), &excluded)))))
            });
            for e in walk.into_iter().flatten().filter(|e| e.file_type.is_file()) {
                let p = e.path();
                if kind_of(&p, on).is_none() {
                    continue;
                }
                let Ok(md) = e.metadata() else { continue };
                let Some(ps) = p.to_str() else { continue }; // not UTF-8: not the file on disk
                let mtime = mtime_of(&md);
                if seen.insert(ps.to_string()) && known.get(ps) != Some(&mtime) {
                    todo.push((mtime, p));
                }
            }
        }
        let switched_off = |p: &Path| kind_of(p, ALL).is_some() && kind_of(p, on).is_none() && roots.iter().any(|r| p.starts_with(r));
        let offline = offline(&roots); // after the walk, so a drive pulled out during it counts too
        *self.offline.write().unwrap() = offline.clone();
        let forget: Vec<&String> = known.keys().filter(|k| { let p = Path::new(k.as_str()); !seen.contains(*k) && (inside(p, &excluded) || (!switched_off(p) && gone(p, &roots, &offline))) }).collect();
        let t = c.unchecked_transaction()?;
        for k in forget {
            t.execute("DELETE FROM files WHERE path=?1", [k])?;
            t.execute("DELETE FROM docs WHERE path=?1", [k])?;
        }
        t.commit()?;
        todo.sort_by_key(|(m, _)| -m); // recent screenshots are the ones people search for
        let total = todo.len();
        let mut todo = todo.into_iter().map(|t| t.1);
        let mut n = 0;
        loop {
            let some: Vec<PathBuf> = todo.by_ref().take(self.readers.load(Relaxed).max(1)).collect();
            let Some(p) = some.first() else { break };
            if self.rescan.load(Relaxed) {
                return Ok(()); // folders changed: start over with the new ones
            }
            for fresh in rx.try_iter().filter(|p| !p.as_os_str().is_empty()).collect::<HashSet<_>>() {
                let _ = self.index_one(c, &fresh, None);
            }
            self.set_status("Reading text: {0}/{1} — {2}", &[&(n + 1), &total, &p.file_name().unwrap_or_default().to_string_lossy()]);
            n += some.len();
            let mut read = vec![];
            for p in &some {
                read.extend(self.wants(c, p, p.to_str().and_then(|s| known.get(s).copied()))?.map(|(kind, mtime)| (p, kind, mtime)));
            }
            // reading is the slow part and runs side by side; the database is written one at a time
            let text: Vec<String> = match read[..] {
                [(p, kind, _)] => vec![read_text(p, kind)],
                _ => std::thread::scope(|s| {
                    let t: Vec<_> = read.iter().map(|&(p, kind, _)| s.spawn(move || { low_priority_thread(); read_text(p, kind) })).collect();
                    t.into_iter().map(|t| t.join().unwrap_or_default()).collect()
                }),
            };
            for ((p, kind, mtime), text) in read.into_iter().zip(text) {
                store(c, p, kind, mtime, &text)?;
            }
        }
        self.done();
        Ok(())
    }
}

fn read_text(p: &Path, kind: &str) -> String {
    let Some(ps) = p.to_str() else { return String::new() };
    let text = match kind {
        "img" => ocr_image(ps),
        "pdf" => pdf_text_isolated(ps),
        _ => crate::docs::text(p),
    };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn store(c: &Connection, p: &Path, kind: &str, mtime: i64, text: &str) -> rusqlite::Result<()> {
    if text.is_empty() && !p.exists() {
        return Ok(()); // its drive went away while it was being read: that's not a file without text
    }
    let Some(ps) = p.to_str() else { return Ok(()) }; // never store a lossy path
    // all or nothing: a quit in between must not mark a file as read without its text
    let t = c.unchecked_transaction()?;
    t.execute("DELETE FROM docs WHERE path=?1", [&ps])?;
    t.execute("INSERT OR REPLACE INTO files(path, mtime, kind) VALUES(?1, ?2, ?3)", params![ps, mtime, kind])?;
    if !text.is_empty() {
        t.execute("INSERT INTO docs(path, kind, body) VALUES(?1, ?2, ?3)", params![ps, kind, text])?;
    }
    t.commit()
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

/// Only in a child process: a broken PDF can take it down.
pub fn pdf_all(path: &str) -> String {
    std::panic::catch_unwind(|| pdf_extract::extract_text(path)).ok().and_then(Result::ok).unwrap_or_default()
}

/// Entry point for the child process: `seek --pdf-text <file>` prints the PDF's text.
pub fn pdf_text(path: &str) -> String {
    let mut s = pdf_all(path);
    if s.len() > 400_000 {
        let mut cut = 400_000;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

/// Runs `cmd` and returns its stdout, killing it after `timeout`. stdin (if any) is written and stdout is read on
/// threads, so a child that writes a lot can't deadlock on a full pipe.
fn run_with_deadline(cmd: &mut std::process::Command, input: Option<Vec<u8>>, timeout: Duration) -> Vec<u8> {
    use std::process::Stdio;
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else { return Vec::new() };
    let writer = input.and_then(|data| {
        let mut stdin = child.stdin.take()?;
        Some(std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        }))
    });
    let mut out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        s
    });
    let deadline = Instant::now() + timeout;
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
    if let Some(w) = writer {
        let _ = w.join();
    }
    reader.join().unwrap_or_default()
}

/// Runs `pdf_text` in a child process that is killed after 30 s.
fn pdf_text_isolated(path: &str) -> String {
    let Ok(exe) = std::env::current_exe() else { return String::new() };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--pdf-text", path]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    String::from_utf8_lossy(&run_with_deadline(&mut cmd, None, Duration::from_secs(30))).into_owned()
}

/// Tiny images and square ones up to 256 px are icons, not screenshots; a small snip of text (wide, short) is kept.
fn is_icon(w: u32, h: u32) -> bool {
    h < 12 || w < 24 || (w == h && w <= 256)
}

/// A 4K screen, or a page scanned at 300 dpi. Reading a 48 MP photo at full size took 1 GB of RAM.
const MAX_PIXELS: u64 = 3840 * 2160;

/// The size to read an image at: at most `side` (the engine's limit) per side and MAX_PIXELS in all.
fn ocr_size(w: u32, h: u32, side: u32) -> (u32, u32) {
    let s = (side as f64 / w.max(h) as f64).min((MAX_PIXELS as f64 / (w as f64 * h as f64)).sqrt()).min(1.0);
    (((w as f64 * s) as u32).max(1), ((h as f64 * s) as u32).max(1))
}

/// One OCR pass over BGRA pixels: 0 as is, 1 grayscale, 2 only near-white pixels as ink (captions, meme text),
/// 3 only dark pixels as ink. Windows OCR misses outlined or colored text that the black-on-white passes catch.
fn ink(px: &mut [u8], pass: u8) {
    for p in px.chunks_exact_mut(4) {
        let lum = (p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8;
        let (mx, mn) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
        let v = match pass {
            1 => lum as u8,
            2 => if mn > 190 && mx - mn < 40 { 0 } else { 255 },
            3 => if lum < 90 { 0 } else { 255 },
            _ => return,
        };
        p[0] = v;
        p[1] = v;
        p[2] = v;
        p[3] = 255;
    }
}

/// Windows has its own OCR; Linux needs tesseract installed.
fn can_ocr() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(windows) || *HAS.get_or_init(|| std::process::Command::new("tesseract").arg("--version").output().is_ok())
}

#[cfg(windows)]
pub fn ocr_image(path: &str) -> String {
    use windows::core::HSTRING;
    use windows::Graphics::Imaging::*;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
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
        let (w, h) = ocr_size(w, h, max);
        // big ones one at a time, however many readers there are
        static BIG: Mutex<()> = Mutex::new(());
        let _one = (w as u64 * h as u64 > MAX_PIXELS / 2).then(|| BIG.lock().unwrap_or_else(|e| e.into_inner()));
        let t = BitmapTransform::new()?;
        t.SetScaledWidth(w)?;
        t.SetScaledHeight(h)?;
        t.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
        let px = dec
            .GetPixelDataTransformedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied, &t, ExifOrientationMode::RespectExifOrientation, ColorManagementMode::DoNotColorManage)?
            .join()?
            .DetachPixelData()?
            .to_vec();
        let mut text = String::new();
        for pass in 0..4 {
            // each copy is gone before the next step needs its own
            let buf = {
                let mut b = px.clone();
                ink(&mut b, pass);
                let dw = DataWriter::new()?;
                dw.WriteBytes(&b)?;
                dw.DetachBuffer()?
            };
            let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(&buf, BitmapPixelFormat::Bgra8, w as i32, h as i32, BitmapAlphaMode::Premultiplied)?;
            drop(buf);
            merge_words(&mut text, &engine.RecognizeAsync(&bmp)?.join()?.Text()?.to_string_lossy());
        }
        Ok(text)
    };
    run().unwrap_or_default()
}

#[cfg(not(windows))]
pub fn ocr_image(path: &str) -> String {
    use gdk_pixbuf::Pixbuf;
    use std::process::Command;
    // header only: skip icons and unknown formats before tesseract can decode a huge image
    let Some((_, w, h)) = Pixbuf::file_info(path) else { return String::new() };
    let (w, h) = (w as u32, h as u32);
    if is_icon(w, h) || w as u64 * h as u64 > 200_000_000 {
        // icons, and anything bigger than the largest phone photos (decompression bombs), are not decoded
        return String::new();
    }
    let to = ocr_size(w, h, 10_000);
    // tesseract finds nothing in letters hundreds of pixels tall; if a huge image can't be scaled, skip it
    let small = if to != (w, h) {
        let Some(png) = Pixbuf::from_file_at_scale(path, to.0 as i32, to.1 as i32, true).ok().and_then(|p| p.save_to_bufferv("png", &[("compression", "1")]).ok()) else {
            return String::new();
        };
        Some(png)
    } else {
        None
    };
    let mut cmd = Command::new("nice");
    cmd.args(["-n", "19", "tesseract", if small.is_some() { "stdin" } else { path }, "stdout"])
        .env("OMP_THREAD_LIMIT", "1"); // it would take 4 cores per image, and hardly get faster
    let out = run_with_deadline(&mut cmd, small, Duration::from_secs(30));
    String::from_utf8_lossy(&out).into_owned()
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
    fn ocr_sizes() {
        assert_eq!(ocr_size(3840, 2160, 10_000), (3840, 2160), "a 4K screenshot stays sharp");
        assert_eq!(ocr_size(1000, 20_000, 10_000), (500, 10_000));
        let (w, h) = ocr_size(8000, 6000, 10_000);
        assert!(w as u64 * h as u64 <= MAX_PIXELS && w > 3300 && (w as f64 / h as f64 - 8.0 / 6.0).abs() < 0.01);
    }

    #[test]
    fn ocr_passes_add_up() {
        let mut t = String::new();
        merge_words(&mut t, "NO 1 IS NO 2");
        merge_words(&mut t, "no 1 is");
        assert_eq!(t, "NO 1 IS NO 2", "a pass keeps its own repeated words");
        let mut t = String::new();
        merge_words(&mut t, "HI");
        merge_words(&mut t, "hi THERE!");
        merge_words(&mut t, "");
        assert_eq!(t, "HI THERE!");
        let mut px = vec![250, 252, 251, 255, 30, 200, 240, 255];
        ink(&mut px, 2);
        assert_eq!(px, [0, 0, 0, 255, 255, 255, 255, 255], "white text becomes ink, blue background paper");
    }

    #[test]
    fn sentence_ranking() {
        let t = terms_of("notes for the quarterly budget");
        let phrase = rank("Meeting notes for the quarterly budget review", &t).unwrap();
        let scattered = rank("budget: see notes. for the team, quarterly", &t).unwrap();
        let one_misread = rank("Meeting notes for the quarterIy budget", &t).unwrap();
        assert!(phrase > scattered && phrase > one_misread);
        assert!(rank("notes for lunch", &t).is_none(), "too few terms");
        assert!(rank("acme corp", &terms_of("acme zebra")).is_none(), "two terms: both required");
        let t = terms_of("everytime i click alt space");
        assert!(rank("i is in it, alt", &t).is_none(), "short words don't count toward the match");
        assert!(rank("EVERYTIME I CLICK ALT + SPACE", &t).is_some());
        assert_eq!(snippet("TF IS THIS", &terms_of("i this")), "TF IS «THIS»");
    }

    #[test]
    fn non_ascii_capitals() {
        assert!(rank("ÜBER ALLES", &terms_of("über")).is_some());
        assert!(rank("ПРИВЕТ МИР", &terms_of("привет")).is_some());
        assert!(rank("ÜBER ALLES", &terms_of("ÜBER")).is_some());
        assert_eq!(snippet("ÜBER ALLES", &terms_of("über")), "«ÜBER» ALLES");
        assert_eq!(snippet("ПРИВЕТ МИР", &terms_of("привет")), "«ПРИВЕТ» МИР");
        let db = std::env::temp_dir().join(format!("seek-test-nonascii-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let me = std::env::current_exe().unwrap().to_string_lossy().to_string();
        let ct = Content::new(db.clone(), vec![], vec![], ALL);
        store(&open_db(&ct.db).unwrap(), Path::new(&me), "pdf", 1, "ÜBER ALLES ПРИВЕТ").unwrap();
        assert_eq!(ct.search("über привет", "pdf", 10).len(), 1, "FTS and rank both find non-ASCII capitals");
        drop(ct);
        let _ = std::fs::remove_file(db);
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
        let ct = Content::new(db.clone(), vec![], vec![], ALL);
        assert_eq!(ct.search("ghtwat", "pdf", 10).len(), 1, "substring inside a word");
        assert_eq!(ct.search("ACME invo", "pdf", 10).len(), 1, "case-insensitive, several terms");
        assert_eq!(ct.search("acme 44", "pdf", 10).len(), 1, "short term via LIKE");
        assert_eq!(ct.search("44", "pdf", 10).len(), 1, "only short terms");
        assert!(ct.search("acme zebra", "pdf", 10).is_empty());
        assert!(ct.search("acme", "img", 10).is_empty());
        assert_eq!(ct.search("acme", "", 10)[0].kind, "pdf", "every kind at once");
        ct.pdf.store(false, Relaxed);
        assert!(ct.search("acme", "", 10).is_empty(), "but not what's switched off");
        assert!(ct.search("\" OR ( NEAR %_", "pdf", 10).is_empty(), "hostile input is literal");
        assert_eq!(ct.search("", "pdf", 10).len(), 1, "empty query lists newest");
        assert!(ct.search("bright", "pdf", 10)[0].snippet.contains("«bright»water"));
        drop(ct);
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn old_document_behind_common_words() {
        let dir = std::env::temp_dir().join(format!("seek-common-{}.db", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.pdf");
        let typo = dir.join("typo.pdf");
        std::fs::write(&old, "x").unwrap();
        std::fs::write(&typo, "x").unwrap();
        let ct = Content::new(dir.join("t.db"), vec![dir.clone()], vec![], [false, true, false]);
        let c = open_db(&ct.db).unwrap();
        store(&c, &old, "pdf", 1, "notes for the quarterly budget").unwrap();
        store(&c, &typo, "pdf", 10_000_000, "notes for the quarterly budge").unwrap();
        let t = c.unchecked_transaction().unwrap();
        for i in 0..2001 {
            let p = dir.join(format!("new-{i}.pdf"));
            let p = p.to_str().unwrap();
            t.execute("INSERT INTO files VALUES(?1, ?2, 'pdf')", params![p, 1_000 + i]).unwrap();
            t.execute("INSERT INTO docs(path, kind, body) VALUES(?1, 'pdf', 'for the report')", [p]).unwrap();
        }
        t.commit().unwrap();
        let got: HashSet<String> = ct.search("notes for the quarterly budget", "pdf", 10).into_iter().map(|h| h.path).collect();
        assert!(got.contains(old.to_str().unwrap()), "all terms match even behind 2000 newer common-word files");
        assert!(got.contains(typo.to_str().unwrap()), "the OR fallback still finds a misread word");
        drop((c, ct));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn child_deadline_and_big_output() {
        let start = Instant::now();
        let mut slow = std::process::Command::new("sleep");
        slow.arg("30");
        assert!(run_with_deadline(&mut slow, None, Duration::from_millis(300)).is_empty());
        assert!(start.elapsed() < Duration::from_secs(5), "sleep 30 was killed at the deadline");
        let mut chatty = std::process::Command::new("head");
        chatty.args(["-c", "1000000", "/dev/zero"]);
        assert_eq!(run_with_deadline(&mut chatty, None, Duration::from_secs(5)).len(), 1_000_000);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_are_skipped_not_stored_lossy() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let dir = std::env::temp_dir().join(format!("seek-content-nonutf8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join(OsString::from_vec(b"bad\xff.pdf".to_vec()));
        std::fs::write(&bad, b"%PDF-1.4").unwrap();
        let ct = Content::new(dir.join("t.db"), vec![dir.clone()], vec![], [false, true, false]);
        let c = open_db(&ct.db).unwrap();
        let count = || c.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0)).unwrap();
        assert!(ct.wants(&c, &bad, None).unwrap().is_none(), "a path that is not UTF-8 is skipped");
        ct.index_one(&c, &bad, None).unwrap();
        store(&c, &bad, "pdf", 1, "invoice").unwrap();
        let (_tx, rx) = std::sync::mpsc::channel();
        ct.pass(&c, &rx).unwrap();
        assert_eq!(count(), 0, "nothing is stored for a name that is not UTF-8");
        let ok = dir.join("ok.pdf");
        std::fs::write(&ok, b"%PDF-1.4").unwrap();
        assert!(ct.wants(&c, &ok, None).unwrap().is_some(), "a UTF-8 path is still read");
        drop((c, ct));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_off_keeps_what_was_read() {
        let dir = std::env::temp_dir().join(format!("seek-off-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ct = Content::new(dir.join("t.db"), vec![dir.clone()], vec![], [false; 3]);
        let c = open_db(&ct.db).unwrap();
        store(&c, &dir.join("a.pdf"), "pdf", 1, "kept").unwrap();
        store(&c, &std::env::temp_dir().join("seek-other-folder").join("b.pdf"), "pdf", 1, "folder was removed").unwrap();
        let left = || c.query_row("SELECT group_concat(body) FROM docs", [], |r| r.get::<_, Option<String>>(0)).unwrap();
        let (_tx, rx) = std::sync::mpsc::channel();
        ct.pass(&c, &rx).unwrap();
        assert_eq!(left().as_deref(), Some("kept"));
        ct.pdf.store(true, Relaxed);
        ct.pass(&c, &rx).unwrap();
        assert_eq!(left(), None, "on again: a file that's gone drops out");
        drop((c, ct));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unplugged_folder_keeps_its_text() {
        let dir = std::env::temp_dir().join(format!("seek-unplug-{}", std::process::id()));
        let (usb, away) = (dir.join("usb"), dir.join("away"));
        std::fs::create_dir_all(&usb).unwrap();
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let ct = Content::new(dir.join("t.db"), vec![usb.clone(), dir.join("home")], vec![], ALL);
        let c = open_db(&ct.db).unwrap();
        let (_tx, rx) = std::sync::mpsc::channel();
        let add = |p: PathBuf| {
            std::fs::write(&p, "x").unwrap();
            store(&c, &p, "pdf", mtime_of(&std::fs::metadata(&p).unwrap()), "invoice").unwrap();
        };
        (0..3).for_each(|i| add(usb.join(format!("{i}.pdf"))));
        add(dir.join("home").join("here.pdf"));
        add(dir.join("home").join("deleted.pdf"));
        let found = |q: &str, max| ct.search(q, "pdf", max).len();
        // the oldest, so files that can't be opened would come before it
        let (here, old) = (dir.join("home").join("here.pdf"), std::time::UNIX_EPOCH + Duration::from_secs(1_000_000));
        std::fs::File::options().write(true).open(&here).unwrap().set_modified(old).unwrap();
        store(&c, &here, "pdf", 1_000_000, "invoice").unwrap();
        assert_eq!((found("invoice", 9), found("in", 9)), (5, 5));
        assert!(!ct.drive_is_back());

        std::fs::rename(&usb, &away).unwrap();
        std::fs::remove_file(dir.join("home").join("deleted.pdf")).unwrap();
        ct.index_one(&c, &usb.join("0.pdf"), None).unwrap(); // what the watcher does
        store(&c, &usb.join("1.pdf"), "pdf", 1, "").unwrap(); // pulled out while it was being read
        assert!(!ct.drive_is_back());
        assert_eq!(found("invoice", 2), 1, "hidden before the next pass; the deleted file still takes a place until then");
        ct.pass(&c, &rx).unwrap();
        assert!(!ct.drive_is_back());
        assert_eq!((found("invoice", 1), found("in", 1), found("", 9)), (1, 1, 1), "what can't be opened takes no one's place");
        let kept = || c.query_row("SELECT count(*) FROM docs", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(kept(), 4, "only the deleted file is forgotten");

        std::fs::rename(&away, &usb).unwrap();
        assert!(ct.drive_is_back());
        ct.pass(&c, &rx).unwrap();
        assert_eq!(found("invoice", 9), 4, "back without reading anything again");
        *ct.excluded.write().unwrap() = vec![usb.clone()];
        assert_eq!(found("invoice", 9), 1, "an excluded folder is hidden at once");
        ct.pass(&c, &rx).unwrap();
        assert_eq!(kept(), 1, "and forgotten with the next pass");
        #[cfg(windows)]
        {
            *ct.excluded.write().unwrap() = vec![PathBuf::from(usb.to_string_lossy().to_uppercase())];
            assert_eq!(found("invoice", 9), 1, "however it is written");
        }
        ct.excluded.write().unwrap().clear();
        add(usb.join("0.pdf"));
        ct.roots.write().unwrap().retain(|r| *r != usb);
        ct.pass(&c, &rx).unwrap();
        assert_eq!(kept(), 1, "a folder removed in Settings is still forgotten");
        drop((c, ct));
        let _ = std::fs::remove_dir_all(dir);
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

    /// What a new install does, over and over: does RAM settle or keep growing?
    /// SEEK_DIR=<folder of pictures> cargo test --release soak -- --ignored --nocapture
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn soak() {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let show = |what: &str| unsafe {
            let (mut m, mut handles) = (PROCESS_MEMORY_COUNTERS_EX::default(), 0);
            let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut _, std::mem::size_of_val(&m) as u32);
            let _ = GetProcessHandleCount(GetCurrentProcess(), &mut handles);
            println!("{what:<34} {:4} MB private, {handles} handles", m.PrivateUsage >> 20);
        };
        let pics: Vec<String> = jwalk::WalkDir::new(std::env::var("SEEK_DIR").unwrap()).into_iter().flatten().map(|e| e.path()).filter(|p| super::kind_of(p, [true, false, false]).is_some()).map(|p| p.to_string_lossy().into_owned()).take(400).collect();
        show("start");
        let apps = crate::apps::load();
        show(&format!("{} apps listed", apps.len()));
        for round in 1..=3 {
            std::thread::spawn({ let t: Vec<_> = apps.iter().map(|a| a.target.clone()).collect(); move || t.iter().for_each(|t| drop(crate::icon::load(t, false))) }).join().unwrap();
            show(&format!("app icons, round {round}"));
        }
        for round in 1..=3 {
            std::thread::spawn({ let t = pics.clone(); move || t.iter().for_each(|t| drop(crate::icon::load(t, true))) }).join().unwrap();
            show(&format!("{} previews, round {round}", pics.len()));
        }
        for round in 1..=12 {
            std::thread::scope(|s| pics[..pics.len().min(150)].chunks(50).for_each(|c| { s.spawn(move || { super::low_priority_thread(); c.iter().for_each(|p| drop(super::ocr_image(p))) }); }));
            show(&format!("text of 150 pictures, round {round}"));
        }
        let bytes: usize = pics.iter().filter_map(|p| crate::icon::load(p, true)).map(|i| i.0.len()).sum();
        println!("a preview takes {} KB", bytes / pics.len().max(1) / 1024);
    }

    /// SEEK_DIR=<folder of screenshots> cargo test --release ocr_memory -- --ignored --nocapture
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn ocr_memory() {
        use super::IMG_EXT;
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
        use windows::Win32::System::Threading::GetCurrentProcess;
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
        }
        let mb = || unsafe {
            let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
            let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut _, std::mem::size_of_val(&m) as u32);
            (m.PrivateUsage >> 20, m.PeakPagefileUsage >> 20)
        };
        let mut files: Vec<_> = std::fs::read_dir(std::env::var("SEEK_DIR").unwrap()).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| IMG_EXT.contains(&e))).collect();
        files.sort();
        files.reverse();
        let t = std::time::Instant::now();
        for (i, p) in files.iter().take(40).enumerate() {
            let text = super::ocr_image(&p.to_string_lossy());
            if i % 5 == 0 {
                println!("{i:3} {:?} MB private now/peak  ({} chars) {}", mb(), text.len(), text.chars().take(90).collect::<String>().replace('\n', " "));
            }
        }
        println!("end {:?} MB private now/peak, {:?} for 40 images", mb(), t.elapsed());
    }

}
