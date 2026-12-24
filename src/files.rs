//! Everything-style file name index.
//! All names live in one big `\0`-separated byte buffer, so a search is a single
//! memmem scan over a few dozen MB, which finishes in milliseconds even with millions of files.

use memchr::memmem;
use notify::{event::ModifyKind, event::RenameMode, EventKind, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

const NONE: u32 = u32::MAX;
/// Folder names whose contents are usually noise; matches inside them rank lower.
const NOISE: &[&[u8]] = &[
    b"windows", b"winsxs", b"appdata", b"programdata", b"node_modules", b".git", b"$recycle.bin",
    b"temp", b"tmp", b"cache", b".cache", b"site-packages", b"__pycache__", b"target", b".cargo",
    b".rustup", b".npm", b"proc", b"usr", b"lib", b"share", b"system32", b"syswow64", b".local",
];

#[derive(Default)]
pub struct Index {
    /// Every name, lowercased (shortcut: ASCII only, so non-Latin names match case-sensitively).
    lower: Vec<u8>,
    /// One bit per byte of `lower`: was an ASCII capital. Rebuilds real names for display at 1/8 the cost of a copy.
    upper: Vec<u64>,
    starts: Vec<u32>,
    parent: Vec<u32>,
    dir: Vec<bool>,
    /// Path penalty per entry (depth + noise folders), so scoring a hit never walks its parents.
    pen: Vec<i16>,
}

/// Penalty a child pays for living under `parent_lname` (which itself pays `parent_pen`).
fn child_pen(parent_pen: i32, parent_lname: &[u8]) -> i32 {
    // dot-folders (.codex, .vscode, .tmp…) are tool internals, rarely what you're looking for
    parent_pen + 3 + if NOISE.contains(&parent_lname) || parent_lname.starts_with(b".") { 60 } else { 0 }
}

impl Index {
    /// Drop the spare capacity left by growing (up to half of each array).
    fn shrink(&mut self) {
        self.lower.shrink_to_fit();
        self.upper.shrink_to_fit();
        self.starts.shrink_to_fit();
        self.parent.shrink_to_fit();
        self.dir.shrink_to_fit();
        self.pen.shrink_to_fit();
    }

    fn push(&mut self, name: &str, parent: u32, dir: bool) -> u32 {
        let id = self.starts.len() as u32;
        self.lower.push(0);
        self.starts.push(self.lower.len() as u32);
        for b in name.bytes() {
            self.push_byte(b);
        }
        self.parent.push(parent);
        self.dir.push(dir);
        let pen = if parent == NONE { 0 } else { child_pen(self.pen[parent as usize] as i32, self.lname(parent)) };
        self.pen.push(pen.min(i16::MAX as i32) as i16);
        id
    }
    fn push_byte(&mut self, b: u8) {
        let at = self.lower.len();
        if at / 64 >= self.upper.len() {
            self.upper.push(0);
        }
        if b.is_ascii_uppercase() {
            self.upper[at / 64] |= 1 << (at % 64);
        }
        self.lower.push(b.to_ascii_lowercase());
    }
    /// Original bytes of `lower[range]`.
    fn cased(&self, r: std::ops::Range<usize>) -> Vec<u8> {
        r.map(|at| if self.upper[at / 64] >> (at % 64) & 1 == 1 { self.lower[at].to_ascii_uppercase() } else { self.lower[at] }).collect()
    }
    pub fn len(&self) -> usize {
        self.starts.len()
    }
    fn end(&self, i: usize) -> usize {
        self.starts.get(i + 1).map(|&n| n as usize - 1).unwrap_or(self.lower.len())
    }
    fn name(&self, i: u32) -> String {
        let i = i as usize;
        String::from_utf8(self.cased(self.starts[i] as usize..self.end(i))).unwrap_or_else(|_| "?".into())
    }
    fn lname(&self, i: u32) -> &[u8] {
        let i = i as usize;
        &self.lower[self.starts[i] as usize..self.end(i)]
    }
    pub fn path(&self, mut i: u32) -> PathBuf {
        let mut parts = vec![];
        while i != NONE {
            parts.push(self.name(i));
            i = self.parent[i as usize];
        }
        let mut p = PathBuf::from(parts.pop().unwrap_or_default());
        for s in parts.iter().rev() {
            p.push(s);
        }
        p
    }

    /// Every entry whose name contains all terms, best `limit` first.
    pub fn find(&self, terms: &[Vec<u8>], limit: usize) -> Vec<(u32, i32)> {
        let Some(main) = terms.iter().max_by_key(|t| t.len()) else { return vec![] };
        let finder = memmem::Finder::new(main);
        let mut hits = vec![];
        let mut at = 0;
        while let Some(p) = finder.find(&self.lower[at..]) {
            let pos = at + p;
            let i = self.starts.partition_point(|&s| s as usize <= pos) - 1;
            at = self.end(i) + 1; // each entry is checked once
            let ln = self.lname(i as u32);
            if terms.iter().all(|t| memmem::find(ln, t).is_some()) {
                hits.push((i as u32, score(ln, terms, self.pen[i] as i32, self.dir[i])));
            }
            if at >= self.lower.len() {
                break;
            }
        }
        top(&mut hits, limit);
        hits
    }

    /// Read one value per memory page so a trimmed index is back in RAM before the first keystroke.
    pub fn warm(&self) {
        fn touch<T: Copy>(v: &[T]) {
            for i in (0..v.len()).step_by((4096 / std::mem::size_of::<T>().max(1)).max(1)) {
                unsafe { std::ptr::read_volatile(&v[i]) };
            }
        }
        touch(&self.lower);
        touch(&self.upper);
        touch(&self.starts);
        touch(&self.parent);
        touch(&self.dir);
        touch(&self.pen);
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut w = BufWriter::new(std::fs::File::create(path)?);
        w.write_all(b"SEEK1")?;
        w.write_all(&(self.lower.len() as u64).to_le_bytes())?;
        for chunk in (0..self.lower.len()).step_by(1 << 20) {
            w.write_all(&self.cased(chunk..(chunk + (1 << 20)).min(self.lower.len())))?;
        }
        w.write_all(&(self.starts.len() as u64).to_le_bytes())?;
        for (i, s) in self.starts.iter().enumerate() {
            w.write_all(&s.to_le_bytes())?;
            w.write_all(&self.parent[i].to_le_bytes())?;
            w.write_all(&[self.dir[i] as u8])?;
        }
        w.flush()
    }

    fn load(path: &Path) -> std::io::Result<Index> {
        let mut r = BufReader::new(std::fs::File::open(path)?);
        let mut magic = [0u8; 5];
        r.read_exact(&mut magic)?;
        if &magic != b"SEEK1" {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut n = [0u8; 8];
        r.read_exact(&mut n)?;
        let mut names = vec![0u8; u64::from_le_bytes(n) as usize];
        r.read_exact(&mut names)?;
        r.read_exact(&mut n)?;
        let count = u64::from_le_bytes(n) as usize;
        let (mut starts, mut parent, mut dir) = (Vec::with_capacity(count), Vec::with_capacity(count), Vec::with_capacity(count));
        let mut rec = [0u8; 9];
        for _ in 0..count {
            r.read_exact(&mut rec)?;
            starts.push(u32::from_le_bytes(rec[0..4].try_into().unwrap()));
            parent.push(u32::from_le_bytes(rec[4..8].try_into().unwrap()));
            dir.push(rec[8] != 0);
        }
        // the file keeps real names; split them into lowercase + capital bits in place
        let mut upper = vec![0u64; names.len().div_ceil(64)];
        for (at, b) in names.iter_mut().enumerate() {
            if b.is_ascii_uppercase() {
                upper[at / 64] |= 1 << (at % 64);
                *b = b.to_ascii_lowercase();
            }
        }
        let mut ix = Index { lower: names, upper, starts, parent, dir, pen: Vec::with_capacity(count) };
        for i in 0..count {
            let p = ix.parent[i];
            // parents are always stored before their children, so their penalty is already known
            let pen = if p == NONE || p as usize >= i { 0 } else { child_pen(ix.pen[p as usize] as i32, ix.lname(p)) };
            ix.pen.push(pen.min(i16::MAX as i32) as i16);
        }
        Ok(ix)
    }
}

/// Higher is better. Exact/prefix/word matches beat mid-word matches; short, shallow, non-noise paths win.
pub fn score(ln: &[u8], terms: &[Vec<u8>], path_pen: i32, dir: bool) -> i32 {
    let mut s = 0;
    for t in terms {
        let pos = memmem::find(ln, t).unwrap_or(0);
        s += if ln == t.as_slice() {
            120
        } else if pos == 0 && ln.get(t.len()) == Some(&b'.') {
            110 // "chrome" vs "chrome.exe"
        } else if pos == 0 {
            70
        } else if !ln[pos - 1].is_ascii_alphanumeric() {
            45
        } else {
            20
        };
    }
    s -= (ln.len() as i32) / 3;
    s -= path_pen;
    if ln.ends_with(b".exe") || ln.ends_with(b".lnk") || ln.ends_with(b".appimage") {
        s += 25; // things you launch beat same-named folders
    }
    if dir {
        s += DIR_BONUS;
    }
    s
}

fn top(hits: &mut Vec<(u32, i32)>, limit: usize) {
    if hits.len() > limit {
        hits.select_nth_unstable_by_key(limit, |h| -h.1);
        hits.truncate(limit);
    }
    hits.sort_by_key(|h| -h.1);
}

pub fn lower_terms(q: &str) -> Vec<Vec<u8>> {
    q.split_whitespace().map(|t| t.as_bytes().to_ascii_lowercase()).collect()
}

fn skip_dir(p: &Path) -> bool {
    cfg!(unix) && ["/proc", "/sys", "/dev", "/run", "/snap", "/tmp"].iter().any(|s| p == Path::new(s))
}

/// `like`: the previous index, to size the arrays up front instead of doubling past the final size.
pub fn build(roots: &[PathBuf], progress: &AtomicUsize, like: Option<&Index>) -> Index {
    let mut ix = Index::default();
    if let Some(o) = like {
        let (n, b) = (o.len() + o.len() / 32, o.lower.len() + o.lower.len() / 32);
        ix.lower.reserve_exact(b);
        ix.upper.reserve_exact(b / 64 + 1);
        ix.starts.reserve_exact(n);
        ix.parent.reserve_exact(n);
        ix.dir.reserve_exact(n);
        ix.pen.reserve_exact(n);
    }
    for root in roots {
        // jwalk yields depth-first, so an entry's parent is the latest folder one level up: a stack, not a path map
        let mut stack = vec![ix.push(&root.to_string_lossy(), NONE, true)];
        // the walk is disk-bound: 4 threads are as fast as 12 and queue fewer listings in memory
        let walk = jwalk::WalkDir::new(root).parallelism(jwalk::Parallelism::RayonNewPool(4))
            .skip_hidden(false)
            .follow_links(false)
            .process_read_dir(|_, _, _, children| {
                children.retain(|c| c.as_ref().map(|e| !skip_dir(&e.path())).unwrap_or(false))
            });
        for e in walk.into_iter().flatten() {
            if e.depth == 0 {
                continue;
            }
            stack.truncate(e.depth);
            let Some(&pid) = stack.last() else { continue };
            let is_dir = e.file_type.is_dir();
            let id = ix.push(&e.file_name.to_string_lossy(), pid, is_dir);
            if is_dir {
                stack.push(id);
            }
            progress.fetch_add(1, Relaxed);
        }
    }
    ix.shrink();
    ix
}

pub fn default_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::GetDriveTypeW;
        (b'A'..=b'Z')
            .map(|c| format!("{}:\\", c as char))
            .filter(|r| unsafe { GetDriveTypeW(&HSTRING::from(r.as_str())) } == 3) // DRIVE_FIXED
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/")]
    }
}

const MAX_DELTA: usize = 20_000;
const DIR_BONUS: i32 = 8;

/// Changes seen by the file watcher since the last full scan.
#[derive(Default)]
struct Delta {
    added: HashMap<PathBuf, Instant>,
    removed: HashMap<PathBuf, Instant>,
}

pub struct Files {
    pub ix: RwLock<Arc<Index>>,
    delta: Mutex<Delta>,
    pub progress: AtomicUsize,
    pub building: AtomicBool,
    cache: PathBuf,
    roots: Vec<PathBuf>,
    watchers: Mutex<Vec<notify::RecommendedWatcher>>,
}

pub struct FileHit {
    pub path: PathBuf,
    pub dir: bool,
    pub score: i32,
}

impl Files {
    pub fn new(cache: PathBuf) -> Arc<Files> {
        let ix = Index::load(&cache).unwrap_or_default();
        Arc::new(Files {
            ix: RwLock::new(Arc::new(ix)),
            delta: Default::default(),
            progress: AtomicUsize::new(0),
            building: AtomicBool::new(false),
            cache,
            roots: default_roots(),
            watchers: Default::default(),
        })
    }

    pub fn rebuild(self: &Arc<Self>) {
        if self.building.swap(true, Relaxed) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            me.progress.store(0, Relaxed);
            let old = me.ix.read().unwrap().clone();
            let ix = build(&me.roots, &me.progress, Some(&old));
            drop(old);
            let _ = ix.save(&me.cache);
            *me.ix.write().unwrap() = Arc::new(ix);
            let mut d = me.delta.lock().unwrap();
            d.added.retain(|_, t| *t >= started);
            d.removed.retain(|_, t| *t >= started);
            drop(d);
            me.building.store(false, Relaxed);
        });
    }

    pub fn watch(self: &Arc<Self>) {
        // inotify can't watch all of `/` cheaply, so on Linux only home is live; the rest refreshes on rescan.
        let roots = if cfg!(windows) { self.roots.clone() } else { dirs::home_dir().into_iter().collect() };
        for root in roots {
            let me = Arc::downgrade(self);
            let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let (Ok(ev), Some(me)) = (res, me.upgrade()) else { return };
                let mut d = me.delta.lock().unwrap();
                let now = Instant::now();
                let add = |d: &mut Delta, p: &PathBuf| {
                    d.removed.remove(p);
                    d.added.insert(p.clone(), now);
                };
                let rm = |d: &mut Delta, p: &PathBuf| {
                    d.added.remove(p);
                    d.removed.insert(p.clone(), now);
                };
                match ev.kind {
                    EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => ev.paths.iter().for_each(|p| add(&mut d, p)),
                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => ev.paths.iter().for_each(|p| rm(&mut d, p)),
                    EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if ev.paths.len() == 2 => {
                        rm(&mut d, &ev.paths[0]);
                        add(&mut d, &ev.paths[1]);
                    }
                    EventKind::Modify(ModifyKind::Name(_)) => ev.paths.iter().for_each(|p| if p.exists() { add(&mut d, p) } else { rm(&mut d, p) }),
                    _ => {}
                }
                // every search scans the changes, so fold them into a fresh index before the list gets long
                let full = d.added.len() + d.removed.len() > MAX_DELTA;
                drop(d);
                if full {
                    me.rebuild();
                }
            });
            if let Ok(mut w) = w {
                if w.watch(&root, RecursiveMode::Recursive).is_ok() {
                    self.watchers.lock().unwrap().push(w);
                }
            }
        }
    }

    pub fn search(&self, q: &str, limit: usize) -> Vec<FileHit> {
        let terms = lower_terms(q);
        if terms.is_empty() {
            return vec![];
        }
        let ix = self.ix.read().unwrap().clone();
        // over-fetch so deleted files can be dropped without leaving the list short
        let extra = self.delta.lock().unwrap().removed.len().min(50);
        let mut out: Vec<FileHit> = ix.find(&terms, limit + extra).into_iter().map(|(i, score)| FileHit { path: ix.path(i), dir: ix.dir[i as usize], score }).collect();
        let mut added: Vec<(PathBuf, i32)> = vec![];
        {
            // the watcher needs this lock too: no disk access while holding it
            let d = self.delta.lock().unwrap();
            out.retain(|h| !d.removed.contains_key(&h.path));
            let known: HashSet<&PathBuf> = out.iter().map(|h| &h.path).collect();
            for p in d.added.keys() {
                let Some(name) = p.file_name() else { continue };
                let ln = name.to_string_lossy().as_bytes().to_ascii_lowercase();
                if terms.iter().all(|t| memmem::find(&ln, t).is_some()) && !known.contains(p) {
                    let pen = p.ancestors().skip(1).filter_map(|a| a.file_name()).fold(3, |pen, a| child_pen(pen, &a.to_string_lossy().as_bytes().to_ascii_lowercase()));
                    added.push((p.clone(), score(&ln, &terms, pen, false)));
                }
            }
        }
        // a short query matches thousands of changes: only the ones that can make the list are looked up on disk
        added.sort_by_key(|(_, s)| -s);
        added.truncate(limit);
        out.extend(added.into_iter().map(|(path, s)| {
            let dir = path.is_dir();
            FileHit { score: s + if dir { DIR_BONUS } else { 0 }, dir, path }
        }));
        out.sort_by_key(|h| -h.score);
        out.truncate(limit);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_find_and_paths() {
        let mut ix = Index::default();
        let root = ix.push(if cfg!(windows) { "C:\\" } else { "/" }, NONE, true);
        let users = ix.push("Users", root, true);
        let docs = ix.push("Docs", users, true);
        ix.push("Report Final.PDF", docs, false);
        ix.push("report.txt", users, false);
        let nm = ix.push("node_modules", users, true);
        ix.push("report.js", nm, false);

        let hits = ix.find(&lower_terms("report"), 10);
        assert_eq!(hits.len(), 3);
        assert_eq!(ix.name(hits[0].0), "report.txt"); // stem match, shallow
        assert_eq!(ix.name(hits[2].0), "report.js"); // inside node_modules ranks last
        assert_eq!(ix.find(&lower_terms("FINAL rep"), 10).len(), 1);
        assert!(ix.find(&lower_terms("nothing"), 10).is_empty());
        let p = ix.path(hits[1].0);
        assert!(p.ends_with("Users/Docs/Report Final.PDF") || p.ends_with("Users\\Docs\\Report Final.PDF"));
        let long = ix.push(&"AbC".repeat(40), docs, false); // capitals across a 64-byte bit word
        assert_eq!(ix.name(long), "AbC".repeat(40));

        let f = std::env::temp_dir().join("seek-test.idx");
        ix.save(&f).unwrap();
        let back = Index::load(&f).unwrap();
        assert_eq!(back.find(&lower_terms("report"), 10).len(), 3);
        assert_eq!(back.name(long), "AbC".repeat(40), "real names survive save + load");
        let _ = std::fs::remove_file(f);
    }
}

/// One letter matches nearly every recent change; that must not stall the searches behind it.
#[cfg(test)]
#[test]
fn many_recent_changes_stay_fast() {
    let f = Files { ix: Default::default(), delta: Default::default(), progress: AtomicUsize::new(0), building: AtomicBool::new(false), cache: PathBuf::new(), roots: vec![], watchers: Default::default() };
    let dir = std::env::temp_dir().join("seek-none");
    f.delta.lock().unwrap().added.extend((0..MAX_DELTA).map(|i| (dir.join(format!("test{i}.txt")), Instant::now())));
    let t = Instant::now();
    assert_eq!(f.search("t", 40).len(), 40);
    let took = t.elapsed();
    println!("{MAX_DELTA} changes: {took:?}");
    assert!(took.as_millis() < 500, "took {took:?}");
}

/// cargo test --release bench_rebuild -- --ignored --nocapture
#[cfg(all(test, windows))]
#[test]
#[ignore]
fn bench_rebuild() {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mem = || unsafe {
        let mut m = PROCESS_MEMORY_COUNTERS::default();
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut m, std::mem::size_of_val(&m) as u32);
        (m.PagefileUsage >> 20, m.PeakPagefileUsage >> 20)
    };
    let t = Instant::now();
    let old = Index::load(&dirs::config_dir().unwrap().join("dev.seek.launcher/files.idx")).ok();
    let base = mem();
    let ix = build(&default_roots(), &AtomicUsize::new(0), old.as_ref());
    println!("old index loaded: {base:?}");
    println!("{} entries in {:?}; private now/peak MB: {:?}", ix.len(), t.elapsed(), mem());
}

#[cfg(test)]
#[test]
#[ignore]
fn bench_real_index() {
    // cargo test --release bench_real_index -- --ignored --nocapture
    let p = dirs::config_dir().unwrap().join("dev.seek.launcher/files.idx");
    let t = Instant::now();
    let ix = Index::load(&p).unwrap();
    println!("load {} entries in {:?}", ix.len(), t.elapsed());
    for q in ["v", "va", "val", "valorant", "chrome", "report pdf", "a"] {
        let t = Instant::now();
        let n = ix.find(&lower_terms(q), 40).len();
        println!("{q:>12}: {n} hits in {:?}", t.elapsed());
    }
    let hits = ix.find(&lower_terms("chrome.exe"), 3);
    hits.iter().for_each(|h| println!("{}", ix.path(h.0).display()));
}
