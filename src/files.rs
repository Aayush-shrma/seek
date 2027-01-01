//! Everything-style file name index.
//! All names live in one big `\0`-separated byte buffer, so a search is a memmem scan over a few dozen MB,
//! split over a few threads. A file is stored right after its folder, so files need no bookkeeping of their own:
//! an entry is just the position of its name, and only folders have a table.

use memchr::{memchr, memmem, memrchr};
use crate::lost::Event;
use notify::{event::ModifyKind, event::RenameMode, EventKind, RecursiveMode, Watcher};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

const NONE: u32 = u32::MAX;
/// Of the cache file: this, then three u64 (bytes of names, folders, entries).
const MAGIC: &[u8; 8] = b"SEEK3\0\0\0";
const HEAD: usize = 32;
/// Folder names whose contents are usually noise; matches inside them rank lower.
const NOISE: &[&[u8]] = &[
    b"windows", b"winsxs", b"appdata", b"programdata", b"node_modules", b".git", b"$recycle.bin",
    b"temp", b"tmp", b"cache", b".cache", b"site-packages", b"__pycache__", b"target", b".cargo",
    b".rustup", b".npm", b"proc", b"usr", b"lib", b"share", b"system32", b"syswow64", b".local",
];

/// Entries are identified by where their name starts in `lower`.
/// The arrays are either built in RAM or point into the mapped cache file (`_map`), which Windows can drop from RAM
/// and read again whenever it likes.
#[derive(Default)]
pub struct Index {
    /// Every name, lowercased (shortcut: ASCII only, so non-Latin names match case-sensitively).
    lower: Cow<'static, [u8]>,
    /// One bit per byte of `lower`: was an ASCII capital. Rebuilds real names for display at 1/8 the cost of a copy.
    upper: Cow<'static, [u64]>,
    /// Folders in the order of `lower`. Everything between two folders is a file in the first one.
    folder: Cow<'static, [u32]>,
    /// The folder each folder is in, as an index into these tables.
    parent: Cow<'static, [u32]>,
    /// Path penalty (depth + noise folders) of what's inside each folder, so scoring a hit never walks its parents.
    pen: Cow<'static, [i16]>,
    count: usize,
    /// What the borrowed arrays point into. Last, so it goes last; never hand out one of them as 'static.
    _map: Option<memmap2::Mmap>,
}

/// Below this many bytes of names, starting threads costs more than it saves.
const PARALLEL_FROM: usize = 2 << 20;
/// Half the cores, so the rest of the PC doesn't notice.
fn threads() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| (std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).clamp(4, 8))
}

/// Penalty a child pays for living under `parent_lname` (which itself pays `parent_pen`).
fn child_pen(parent_pen: i32, parent_lname: &[u8]) -> i32 {
    // dot-folders (.codex, .vscode, .tmp…) are tool internals, rarely what you're looking for
    parent_pen + 3 + if NOISE.contains(&parent_lname) || parent_lname.starts_with(b".") { 60 } else { 0 }
}

impl Index {
    /// Drop the spare capacity left by growing (up to half of each array).
    fn shrink(&mut self) {
        self.lower.to_mut().shrink_to_fit();
        self.upper.to_mut().shrink_to_fit();
        self.folder.to_mut().shrink_to_fit();
        self.parent.to_mut().shrink_to_fit();
        self.pen.to_mut().shrink_to_fit();
    }

    fn push_name(&mut self, name: &[u8]) -> u32 {
        self.push_byte(0);
        let at = self.lower.len() as u32;
        name.iter().for_each(|&b| self.push_byte(b));
        self.count += 1;
        at
    }
    /// Add a file to the folder added last.
    fn push_file(&mut self, name: &[u8]) {
        self.push_name(name);
    }
    /// Returns the folder's index, for its subfolders.
    fn push_folder(&mut self, name: &[u8], parent: u32) -> u32 {
        let at = self.push_name(name);
        self.folder.to_mut().push(at);
        self.parent.to_mut().push(parent);
        self.push_pen();
        self.folder.len() as u32 - 1
    }
    /// Work out `pen` for the next folder that has none yet (parents come before their subfolders).
    fn push_pen(&mut self) {
        let f = self.pen.len();
        let own = self.parent[f] as usize;
        let own = if own < f { self.pen[own] as i32 } else { 0 };
        let pen = child_pen(own, self.lname(self.folder[f])).min(i16::MAX as i32) as i16;
        self.pen.to_mut().push(pen);
    }
    fn push_byte(&mut self, b: u8) {
        let at = self.lower.len();
        if at / 64 >= self.upper.len() {
            self.upper.to_mut().push(0);
        }
        if b.is_ascii_uppercase() {
            self.upper.to_mut()[at / 64] |= 1 << (at % 64);
        }
        self.lower.to_mut().push(b.to_ascii_lowercase());
    }
    /// Original bytes of `lower[range]`.
    fn cased(&self, r: std::ops::Range<usize>) -> Vec<u8> {
        r.map(|at| if self.upper[at / 64] >> (at % 64) & 1 == 1 { self.lower[at].to_ascii_uppercase() } else { self.lower[at] }).collect()
    }
    pub fn len(&self) -> usize {
        self.count
    }
    fn end(&self, at: usize) -> usize {
        memchr(0, &self.lower[at..]).map_or(self.lower.len(), |n| at + n)
    }
    fn name(&self, at: u32) -> String {
        String::from_utf8(self.cased(at as usize..self.end(at as usize))).unwrap_or_else(|_| "?".into())
    }
    fn lname(&self, at: u32) -> &[u8] {
        &self.lower[at as usize..self.end(at as usize)]
    }
    /// The entry's own folder if it is one, else the folder it's in.
    fn folder_of(&self, at: u32) -> usize {
        self.folder.partition_point(|&f| f <= at) - 1
    }
    pub fn is_dir(&self, at: u32) -> bool {
        self.folder.binary_search(&at).is_ok()
    }
    pub fn path(&self, at: u32) -> PathBuf {
        let mut parts = vec![];
        let mut f = self.folder_of(at) as u32;
        if self.folder[f as usize] != at {
            parts.push(self.name(at));
        }
        while f != NONE {
            parts.push(self.name(self.folder[f as usize]));
            f = self.parent[f as usize];
        }
        let mut p = PathBuf::from(parts.pop().unwrap_or_default());
        for s in parts.iter().rev() {
            p.push(s);
        }
        p
    }

    /// Every entry whose name contains all terms, best `limit` first.
    pub fn find(&self, q: &Query, limit: usize) -> Vec<(u32, i32)> {
        let n = self.lower.len();
        if n == 0 || q.terms.is_empty() {
            return vec![];
        }
        let parts = if n < PARALLEL_FROM { 1 } else { threads() };
        // cut between names: each part starts at a separator
        let mut cuts: Vec<usize> = (0..parts).map(|i| self.end(n / parts * i)).collect();
        cuts.push(n);
        let mut hits = std::thread::scope(|s| {
            let rest: Vec<_> = cuts[1..].windows(2).map(|c| s.spawn(|| self.find_in(c[0], c[1], q, limit))).collect();
            let mut hits = self.find_in(cuts[0], cuts[1], q, limit);
            rest.into_iter().for_each(|t| hits.extend(t.join().unwrap()));
            hits
        });
        top(&mut hits, limit);
        hits.sort_unstable_by_key(best_first);
        hits
    }

    /// The best `limit` hits among the names in `lower[at..to]`, in any order.
    fn find_in(&self, mut at: usize, to: usize, q: &Query, limit: usize) -> Vec<(u32, i32)> {
        let mut hits = vec![];
        let mut floor = i32::MIN; // what's no better can't make the list any more
        let mut f = 0; // the first folder after the current entry; hits come in order, so it only moves forward
        while let Some(p) = q.terms[q.main].find(&self.lower[at..to]) {
            let pos = at + p;
            let start = memrchr(0, &self.lower[at..pos]).map_or(at, |n| at + n + 1);
            let end = self.end(pos);
            at = end; // each entry is checked once
            // usually a few folders on; a rare term can skip thousands
            let near = self.folder[f..].iter().take(8).take_while(|&&x| x as usize <= start).count();
            f += near;
            if near == 8 {
                f += self.folder[f..].partition_point(|&x| x as usize <= start);
            }
            let dir = self.folder[f - 1] as usize == start;
            let inside = if dir { self.parent[f - 1] } else { f as u32 - 1 };
            let pen = if inside == NONE { 0 } else { self.pen[inside as usize] as i32 };
            if let Some(s) = q.score(&self.lower[start..end], Some(pos - start), pen, dir).filter(|s| *s > floor) {
                hits.push((start as u32, s));
                if hits.len() >= limit + 4096 {
                    top(&mut hits, limit); // a single letter matches most files: keep the list short
                    floor = hits.iter().map(|h| h.1).min().unwrap_or(floor);
                }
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
        touch(&self.folder);
        touch(&self.parent);
        touch(&self.pen);
    }

    /// SEEK3: the arrays exactly as they are in RAM, the ones with the biggest items first so each one stays aligned.
    /// Written next to `path` and then swapped in, so a crash leaves the old file or the new one. Windows can't
    /// overwrite a mapped file, only rename it: the old one is moved aside and deleted by the next save.
    fn save(&self, path: &Path) -> std::io::Result<()> {
        fn bytes<T: Copy>(v: &[T]) -> &[u8] {
            unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
        }
        let (new, old) = (path.with_extension("new"), path.with_extension("old"));
        let mut w = BufWriter::new(std::fs::File::create(&new)?);
        w.write_all(MAGIC)?;
        for n in [self.lower.len(), self.folder.len(), self.count] {
            w.write_all(&(n as u64).to_le_bytes())?;
        }
        for part in [bytes(&self.upper), bytes(&self.folder), bytes(&self.parent), bytes(&self.pen), &self.lower] {
            w.write_all(part)?;
        }
        w.into_inner()?.sync_all()?;
        let _ = std::fs::remove_file(&old);
        if path.exists() {
            std::fs::rename(path, &old)?;
        }
        std::fs::rename(&new, path)?;
        let _ = std::fs::remove_file(&old); // fails while the old index is still in use; next time then
        Ok(())
    }

    /// Point into the cache file instead of reading it. None if it's another version or was cut short.
    fn map(path: &Path) -> Option<Index> {
        let map = unsafe { memmap2::Mmap::map(&std::fs::File::open(path).ok()?).ok()? };
        let head = map.get(..HEAD)?;
        if &head[..8] != MAGIC {
            return None;
        }
        let n = |i: usize| usize::try_from(u64::from_le_bytes(head[i * 8..i * 8 + 8].try_into().unwrap())).ok().filter(|&n| n <= map.len());
        let (names, folders, count) = (n(1)?, n(2)?, n(3)?);
        let words = names.div_ceil(64);
        if map.len() != HEAD + words * 8 + folders * 10 + names {
            return None;
        }
        let mut at = HEAD;
        fn part<T: Copy>(map: &memmap2::Mmap, at: &mut usize, n: usize) -> Cow<'static, [T]> {
            let p = map[*at..*at + n * std::mem::size_of::<T>()].as_ptr().cast::<T>();
            assert!(p.is_aligned());
            *at += n * std::mem::size_of::<T>();
            Cow::Borrowed(unsafe { std::slice::from_raw_parts(p, n) }) // lives as long as the map, kept next to it
        }
        let upper = part(&map, &mut at, words);
        let folder = part(&map, &mut at, folders);
        let parent = part(&map, &mut at, folders);
        let pen = part(&map, &mut at, folders);
        let lower = part(&map, &mut at, names);
        // The header only checked the size: a bad sector or a copy cut short can leave the right size with
        // impossible contents. Refuse the cache here (the caller rescans) instead of panicking or looping later.
        if names > 0 {
            // every file is found through the folder before it, so the first entry has to be a folder
            if lower[0] != 0 || folder.first() != Some(&1) {
                return None;
            }
            let mut prev = 0usize;
            for (i, &f) in folder.iter().enumerate() {
                let f = f as usize;
                if f <= prev || f >= names || lower[f - 1] != 0 {
                    return None;
                }
                prev = f;
                let parent = parent[i];
                if parent != NONE && parent as usize >= i {
                    return None;
                }
            }
        }
        Some(Index { lower, upper, folder, parent, pen, count, _map: Some(map) })
    }

    fn load(path: &Path) -> std::io::Result<Index> {
        if let Some(ix) = Index::map(path) {
            return Ok(ix);
        }
        // Seek 0.3.6 and older; the rescan at startup replaces it
        let mut r = BufReader::new(std::fs::File::open(path)?);
        let mut magic = [0u8; 5];
        r.read_exact(&mut magic)?;
        if &magic != b"SEEK1" && &magic != b"SEEK2" {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut n = [0u8; 8];
        r.read_exact(&mut n)?;
        let mut names = vec![0u8; u64::from_le_bytes(n) as usize];
        r.read_exact(&mut names)?;
        r.read_exact(&mut n)?;
        let count = u64::from_le_bytes(n) as usize;
        if &magic == b"SEEK1" {
            return Index::load_v1(r, &names, count);
        }
        let mut u32s = || -> std::io::Result<Vec<u32>> {
            let mut b = [0u8; 4];
            (0..count).map(|_| r.read_exact(&mut b).map(|_| u32::from_le_bytes(b))).collect()
        };
        let (folder, parent) = (u32s()?, u32s()?);
        // the file keeps real names; split them into lowercase + capital bits in place
        let mut upper = vec![0u64; names.len().div_ceil(64)];
        let mut entries = 0;
        for (at, b) in names.iter_mut().enumerate() {
            entries += (*b == 0) as usize;
            if b.is_ascii_uppercase() {
                upper[at / 64] |= 1 << (at % 64);
                *b = b.to_ascii_lowercase();
            }
        }
        let mut ix = Index { lower: names.into(), upper: upper.into(), folder: folder.into(), parent: parent.into(), count: entries, ..Default::default() };
        ix.shrink();
        (0..count).for_each(|_| ix.push_pen());
        Ok(ix)
    }

    /// The cache of Seek 0.3.4 and older: (name start, parent entry, is a folder) per entry, files anywhere after their folder.
    /// Read once after updating, so search works during the first rescan.
    fn load_v1(mut r: impl Read, names: &[u8], count: usize) -> std::io::Result<Index> {
        let mut starts = Vec::with_capacity(count);
        let (mut folders, mut files) = (vec![], vec![]); // (parent entry, entry)
        let mut rec = [0u8; 9];
        for i in 0..count {
            r.read_exact(&mut rec)?;
            starts.push(u32::from_le_bytes(rec[0..4].try_into().unwrap()) as usize);
            let parent = u32::from_le_bytes(rec[4..8].try_into().unwrap());
            if rec[8] != 0 { &mut folders } else { &mut files }.push((parent, i as u32));
        }
        files.sort_unstable();
        let mut files = files.into_iter().peekable();
        let name = |i: u32| &names[starts[i as usize]..starts.get(i as usize + 1).map_or(names.len(), |n| n - 1)];
        let mut ix = Index::default();
        for &(parent, i) in &folders {
            let parent = folders.binary_search_by_key(&parent, |f| f.1).map_or(NONE, |f| f as u32);
            ix.push_folder(name(i), parent);
            while let Some((_, file)) = files.next_if(|f| f.0 == i) {
                ix.push_file(name(file));
            }
        }
        ix.shrink();
        Ok(ix)
    }
}

/// A search, prepared once instead of for every name it's compared to.
pub struct Query<'a> {
    terms: Vec<memmem::Finder<'a>>,
    /// The longest term: the rarest, so the one to scan for.
    main: usize,
}

impl<'a> Query<'a> {
    pub fn new(terms: &'a [Vec<u8>]) -> Query<'a> {
        // no name contains the separator
        let terms = if terms.iter().any(|t| t.contains(&0)) { &[] } else { terms };
        Query { terms: terms.iter().map(memmem::Finder::new).collect(), main: (0..terms.len()).max_by_key(|&i| terms[i].len()).unwrap_or(0) }
    }

    /// None if a term is missing. Higher is better: exact/prefix/word matches beat mid-word matches; short, shallow,
    /// non-noise paths win. `main_at`: where the main term first occurs, if already known.
    fn score(&self, ln: &[u8], main_at: Option<usize>, path_pen: i32, dir: bool) -> Option<i32> {
        let mut s = 0;
        for (i, t) in self.terms.iter().enumerate() {
            let pos = main_at.filter(|_| i == self.main).or_else(|| t.find(ln))?;
            let len = t.needle().len();
            s += if pos == 0 && ln.len() == len {
                120
            } else if pos == 0 && ln.get(len) == Some(&b'.') {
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
        Some(s)
    }
}

/// Ties go to the entry stored first, so equal results never swap places.
fn best_first(h: &(u32, i32)) -> (i32, u32) {
    (-h.1, h.0)
}

/// Keep the best `limit`, in any order.
fn top(hits: &mut Vec<(u32, i32)>, limit: usize) {
    if hits.len() > limit {
        hits.select_nth_unstable_by_key(limit, best_first);
        hits.truncate(limit);
    }
}

pub fn lower_terms(q: &str) -> Vec<Vec<u8>> {
    q.split_whitespace().map(|t| t.as_bytes().to_ascii_lowercase()).collect()
}

/// Folders the scan of `/` stays out of: the system's own, and drives that aren't local disks (a network share or
/// WSL's /mnt/c can take hours). A disk mounted twice is read once.
fn skipped(mounts: &str) -> HashSet<PathBuf> {
    const DISKS: &[&str] = &["ext2", "ext3", "ext4", "btrfs", "xfs", "zfs", "f2fs", "jfs", "bcachefs", "vfat", "exfat", "ntfs", "ntfs3", "fuseblk", "fuse.mergerfs"];
    let mut last: BTreeMap<PathBuf, (String, bool)> = BTreeMap::new(); // a mount hides an earlier one at the same place
    for line in mounts.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let left: Vec<&str> = left.split(' ').collect();
        let [_, _, dev, inside, at, ..] = left[..] else { continue };
        let at = ["\\040", " ", "\\011", "\t", "\\012", "\n", "\\134", "\\"].chunks(2).fold(at.to_string(), |s, c| s.replace(c[0], c[1]));
        last.insert(at.into(), (format!("{dev} {inside}"), right.split(' ').next().is_some_and(|t| DISKS.contains(&t))));
    }
    let mut seen = HashSet::new(); // sorted, so `/` comes first and stays
    let mut out: HashSet<PathBuf> = last.into_iter().filter(|(_, (id, disk))| !(seen.insert(id.clone()) && *disk)).map(|(at, _)| at).collect();
    out.extend(["/proc", "/sys", "/dev", "/run", "/snap", "/tmp"].map(PathBuf::from));
    out
}

/// Is a program's folder (AppData, node_modules, .git…) on the way to `dir`? On Windows "share" and "lib" are people's own.
pub fn noisy(dir: &Path) -> bool {
    dir.components().any(|c| { let n = c.as_os_str().as_encoded_bytes().to_ascii_lowercase(); n.starts_with(b".") || (NOISE.contains(&&n[..]) && !(cfg!(windows) && matches!(&n[..], b"share" | b"lib"))) })
}

/// `skipped` for this PC.
pub fn not_local() -> HashSet<PathBuf> {
    if cfg!(windows) { HashSet::new() } else { skipped(&std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default()) }
}

/// Is `p` one of these folders, or in one? Without a look at the disk; capitals don't matter on Windows.
pub fn inside(p: &Path, dirs: &[PathBuf]) -> bool {
    let p = p.as_os_str().as_encoded_bytes();
    dirs.iter().any(|d| {
        let d = d.as_os_str().as_encoded_bytes();
        let d = d.strip_suffix(std::path::MAIN_SEPARATOR_STR.as_bytes()).unwrap_or(d);
        let same = p.get(..d.len()).is_some_and(|start| if cfg!(windows) { start.eq_ignore_ascii_case(d) } else { start == d });
        same && p.get(d.len()).is_none_or(|&b| std::path::is_separator(b as char))
    })
}

/// `like`: the previous index, to size the arrays up front instead of doubling past the final size.
pub fn build(roots: &[PathBuf], progress: &AtomicUsize, like: Option<&Index>, excluded: &[PathBuf]) -> Index {
    let mut ix = Index::default();
    if let Some(o) = like {
        let (n, b) = (o.folder.len() + o.folder.len() / 32, o.lower.len() + o.lower.len() / 32);
        ix.lower.to_mut().reserve_exact(b);
        ix.upper.to_mut().reserve_exact(b / 64 + 1);
        ix.folder.to_mut().reserve_exact(n);
        ix.parent.to_mut().reserve_exact(n);
        ix.pen.to_mut().reserve_exact(n);
    }
    let skip = Arc::new((not_local(), excluded.to_vec()));
    for root in roots.iter().filter(|r| !inside(r, excluded)) {
        // A root that is not UTF-8 cannot be stored without corrupting its path: skip the whole root.
        let Some(root_name) = root.to_str() else { continue };
        let skip = skip.clone();
        // jwalk yields depth-first, so an entry's parent is the latest folder one level up: a stack, not a path map
        let mut stack = vec![ix.push_folder(root_name.as_bytes(), NONE)];
        // the walk is disk-bound: 4 threads are as fast as 12 and queue fewer listings in memory
        let walk = jwalk::WalkDir::new(root).parallelism(jwalk::Parallelism::RayonNewPool(4))
            .skip_hidden(false)
            .follow_links(false)
            .process_read_dir(move |_, _, _, children| {
                let (places, excluded) = &*skip;
                if !places.is_empty() || !excluded.is_empty() {
                    children.retain(|c| c.as_ref().is_ok_and(|e| !e.file_type.is_dir() || { let p = e.path(); !places.contains(&p) && !inside(&p, excluded) }));
                }
                // files first: the index needs them right after their folder, before any subfolder
                children.sort_by_key(|c| c.as_ref().is_ok_and(|e| e.file_type.is_dir()));
            });
        let mut skip_subtree: Option<usize> = None;
        for e in walk.into_iter().flatten() {
            if e.depth == 0 {
                continue;
            }
            if let Some(skipped) = skip_subtree {
                if e.depth > skipped {
                    continue; // still inside a folder whose name was skipped
                }
                skip_subtree = None;
            }
            stack.truncate(e.depth);
            let Some(&pid) = stack.last() else { continue };
            // A lossy name is not the file on disk (and two names can collapse into one): skip the entry,
            // and for a folder its whole subtree.
            let Some(name) = e.file_name.to_str() else {
                if e.file_type.is_dir() {
                    skip_subtree = Some(e.depth);
                }
                continue;
            };
            if e.file_type.is_dir() {
                stack.push(ix.push_folder(name.as_bytes(), pid));
            } else {
                debug_assert_eq!(pid as usize, ix.folder.len() - 1);
                ix.push_file(name.as_bytes());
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
/// Changes were missed: how soon after such a rescan the next one may start.
const RESCAN_GAP: Duration = Duration::from_secs(5 * 60);
/// A drive that can't be watched is rescanned this often instead.
const UNWATCHED: Duration = Duration::from_secs(60 * 60);

/// `Index::pen` for a path that isn't in the index yet.
fn path_pen(p: &Path) -> i32 {
    p.ancestors().skip(1).filter_map(|a| a.file_name()).fold(3, |pen, a| child_pen(pen, &a.to_string_lossy().as_bytes().to_ascii_lowercase()))
}

/// Changes seen by the file watcher since the last full scan.
#[derive(Default)]
struct Delta {
    /// With the path penalty, worked out once here instead of on every keystroke. Sorted: a folder's contents follow it.
    added: BTreeMap<PathBuf, (Instant, i32)>,
    /// Hides these and everything in them from the index's results, not from `added`: whatever came back is in there.
    removed: HashMap<PathBuf, Instant>,
}

impl Delta {
    fn add(&mut self, p: &Path, t: Instant) {
        if p.to_str().is_none() {
            return; // not UTF-8: skipped by `build` too
        }
        self.added.insert(p.to_path_buf(), (t, path_pen(p)));
    }
    fn remove(&mut self, p: &Path, t: Instant) {
        let inside: Vec<PathBuf> = self.added.range(p.to_path_buf()..).map(|(q, _)| q).take_while(|q| q.starts_with(p)).cloned().collect();
        for q in &inside {
            self.added.remove(q);
        }
        self.removed.insert(p.to_path_buf(), t);
    }
    /// Was it, or a folder it's in, removed (at `since` or later)?
    fn hides(&self, p: &Path, since: Option<Instant>) -> bool {
        !self.removed.is_empty() && p.ancestors().any(|a| self.removed.get(a).is_some_and(|t| since.is_none_or(|s| *t >= s)))
    }
}

#[derive(Default)]
pub struct Files {
    pub ix: RwLock<Arc<Index>>,
    delta: Mutex<Delta>,
    pub progress: AtomicUsize,
    pub building: AtomicBool,
    /// Off (Settings → Performance): nothing is indexed, watched or kept in RAM.
    on: AtomicBool,
    cache: PathBuf,
    roots: Vec<PathBuf>,
    watchers: Mutex<Vec<notify::RecommendedWatcher>>,
    /// New paths, for `follow` to look inside; an empty one only wakes it.
    fresh: Mutex<Option<Sender<PathBuf>>>,
    /// Changes were missed: the index needs a rescan.
    stale: AtomicBool,
    /// Something isn't being watched.
    unwatched: AtomicBool,
    /// Folders the user doesn't want to find anything from.
    excluded: RwLock<Vec<PathBuf>>,
    /// Hears what comes and goes, for `/lost`.
    pub journal: Mutex<Option<Sender<Event>>>,
    /// `excluded` changed during a scan: do another one after it.
    again: AtomicBool,
}

pub struct FileHit {
    pub path: PathBuf,
    pub dir: bool,
    pub score: i32,
}

impl Files {
    pub fn new(cache: PathBuf, on: bool, excluded: Vec<PathBuf>) -> Arc<Files> {
        let ix = if on { Index::load(&cache).unwrap_or_default() } else { Index::default() };
        Arc::new(Files {
            ix: RwLock::new(Arc::new(ix)),
            on: AtomicBool::new(on),
            cache,
            roots: default_roots(),
            excluded: RwLock::new(excluded),
            ..Default::default()
        })
    }

    pub fn set_on(self: &Arc<Self>, on: bool) {
        if self.on.swap(on, Relaxed) == on {
            return;
        }
        if on {
            self.rebuild();
            self.watch();
        } else {
            self.watchers.lock().unwrap().clear();
            *self.fresh.lock().unwrap() = None; // ends `follow`
            self.stale.store(false, Relaxed);
            *self.delta.lock().unwrap() = Default::default();
            *self.ix.write().unwrap() = Default::default();
        }
    }

    /// Results from these folders are gone at once; what's no longer excluded shows up after the rescan.
    pub fn exclude(self: &Arc<Self>, dirs: Vec<PathBuf>) {
        *self.excluded.write().unwrap() = dirs;
        self.again.store(true, Relaxed);
        self.rebuild();
    }

    pub fn rebuild(self: &Arc<Self>) {
        if !self.on.load(Relaxed) || self.building.swap(true, Relaxed) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            me.progress.store(0, Relaxed);
            let old = me.ix.read().unwrap().clone();
            me.again.store(false, Relaxed);
            let excluded = me.excluded.read().unwrap().clone();
            let mut ix = build(&me.roots, &me.progress, Some(&old), &excluded);
            drop(old);
            if ix.save(&me.cache).is_ok() {
                ix = Index::map(&me.cache).unwrap_or(ix); // the copy in RAM has done its job
            }
            {
                let mut now = me.ix.write().unwrap();
                if me.on.load(Relaxed) { // could have been switched off during the scan
                    *now = Arc::new(ix);
                }
            }
            let mut d = me.delta.lock().unwrap();
            d.added.retain(|_, (t, _)| *t >= started);
            d.removed.retain(|_, t| *t >= started);
            drop(d);
            me.building.store(false, Relaxed);
            #[cfg(not(windows))]
            crate::trim_memory(); // what the scan used
            if me.again.load(Relaxed) {
                me.rebuild();
            }
        });
    }

    pub fn watch(self: &Arc<Self>) {
        if !self.on.load(Relaxed) {
            return;
        }
        // inotify can't watch all of `/` cheaply, so on Linux only home is live; the rest refreshes on rescan.
        let roots = if cfg!(windows) { self.roots.clone() } else { dirs::home_dir().into_iter().collect() };
        let (tx, rx) = std::sync::mpsc::channel();
        *self.fresh.lock().unwrap() = Some(tx.clone());
        self.unwatched.store(false, Relaxed);
        for root in roots {
            let (me, tx) = (Arc::downgrade(self), tx.clone());
            let w = notify::recommended_watcher(move |res| {
                if let Some(me) = me.upgrade() {
                    me.changed(res, &tx);
                }
            });
            match w.and_then(|mut w| w.watch(&root, RecursiveMode::Recursive).map(|_| w)) {
                Ok(w) => self.watchers.lock().unwrap().push(w),
                Err(e) => {
                    eprintln!("can't watch {}: {e}", root.display());
                    self.unwatched.store(true, Relaxed);
                }
            }
        }
        if !self.on.load(Relaxed) {
            self.watchers.lock().unwrap().clear(); // switched off meanwhile
        }
        let me = Arc::downgrade(self);
        std::thread::spawn(move || Files::follow(me, rx));
    }

    /// What the watcher saw. No disk access here: while this runs, Windows can only remember so many changes.
    fn changed(self: &Arc<Self>, res: notify::Result<notify::Event>, fresh: &Sender<PathBuf>) {
        let ev = match res {
            Ok(ev) if !ev.need_rescan() => ev,
            lost => {
                if lost.is_err() {
                    self.unwatched.store(true, Relaxed); // it may have stopped for good
                }
                self.stale.store(true, Relaxed);
                let _ = fresh.send(PathBuf::new());
                return;
            }
        };
        let excluded = self.excluded.read().unwrap();
        if let Some(j) = &*self.journal.lock().unwrap() {
            let kind: &[fn(PathBuf) -> Event] = match ev.kind {
                EventKind::Create(_) => &[Event::New],
                EventKind::Remove(_) => &[Event::Gone],
                EventKind::Modify(ModifyKind::Name(RenameMode::From)) => &[Event::From],
                EventKind::Modify(ModifyKind::Name(RenameMode::To)) => &[Event::To],
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => &[Event::From, Event::To],
                _ => &[],
            };
            for (p, kind) in ev.paths.iter().zip(kind).filter(|(p, _)| p.parent().is_some_and(|d| !noisy(d)) && !inside(p, &excluded)) {
                let _ = j.send(kind(p.clone()));
            }
        }
        let mut d = self.delta.lock().unwrap();
        let now = Instant::now();
        let add = |d: &mut Delta, p: &PathBuf| {
            if inside(p, &excluded) {
                return;
            }
            d.add(p, now);
            let _ = fresh.send(p.clone());
        };
        match ev.kind {
            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => ev.paths.iter().for_each(|p| add(&mut d, p)),
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => ev.paths.iter().for_each(|p| d.remove(p, now)),
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if ev.paths.len() == 2 => {
                d.remove(&ev.paths[0], now);
                add(&mut d, &ev.paths[1]);
            }
            EventKind::Modify(ModifyKind::Name(_)) => ev.paths.iter().for_each(|p| if p.exists() { add(&mut d, p) } else { d.remove(p, now) }),
            _ => {}
        }
        // every search scans the changes, so fold them into a fresh index before the list gets long
        let full = d.added.len() + d.removed.len() > MAX_DELTA;
        drop(d);
        drop(excluded);
        if full {
            self.rebuild();
        }
    }

    /// The slow part of watching: adds what's inside new folders (one that was moved or renamed is reported without its
    /// contents), and rescans after changes were missed. Ends when the watchers do.
    fn follow(me: Weak<Files>, rx: Receiver<PathBuf>) {
        let mut last: Option<Instant> = None;
        loop {
            let Some(waiting) = me.upgrade().map(|f| f.stale.load(Relaxed) || f.unwatched.load(Relaxed)) else { return };
            let first = match rx.recv_timeout(Duration::from_secs(if waiting { 10 } else { 3600 })) {
                Ok(p) => Some(p),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if first.is_some() {
                std::thread::sleep(Duration::from_millis(500)); // whatever is making them is still busy
            }
            let Some(f) = me.upgrade() else { return };
            let mut new: Vec<PathBuf> = first.into_iter().chain(rx.try_iter()).filter(|p| !p.as_os_str().is_empty()).collect();
            new.sort_unstable();
            new.dedup_by(|p, before| p.starts_with(before)); // looked at along with the folder it's in
            new.iter().for_each(|p| f.look_inside(p));

            let due = |gap| last.is_none_or(|t: Instant| t.elapsed() >= gap);
            if last.is_none() && !f.stale.load(Relaxed) {
                last = f.unwatched.load(Relaxed).then(Instant::now); // the scan at startup counts as the first
            } else if !f.building.load(Relaxed) && ((f.stale.load(Relaxed) && due(RESCAN_GAP)) || (f.unwatched.load(Relaxed) && due(UNWATCHED))) {
                last = Some(Instant::now());
                f.stale.store(false, Relaxed); // before it starts: what's missed from now on needs another
                f.rebuild();
            }
        }
    }

    fn look_inside(self: &Arc<Self>, dir: &Path) {
        if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return;
        }
        let t = Instant::now();
        let walk = jwalk::WalkDir::new(dir).parallelism(jwalk::Parallelism::Serial).skip_hidden(false).follow_links(false);
        let inside: Vec<PathBuf> = walk.into_iter().flatten().filter(|e| e.depth > 0).map(|e| e.path()).take(MAX_DELTA + 1).collect();
        if inside.len() > MAX_DELTA {
            self.stale.store(true, Relaxed); // as much work as a rescan
            return;
        }
        for some in inside.chunks(500) { // searches need the lock too
            let mut d = self.delta.lock().unwrap();
            let now = Instant::now(); // not `t`: a rescan that began during the walk would drop them, and may have missed them
            for p in some {
                if !d.hides(p, Some(t)) { // not if it was deleted meanwhile
                    d.add(p, now);
                }
            }
        }
    }

    pub fn search(&self, q: &str, limit: usize) -> Vec<FileHit> {
        let terms = lower_terms(q);
        if terms.is_empty() || !self.on.load(Relaxed) {
            return vec![];
        }
        let q = Query::new(&terms);
        let ix = self.ix.read().unwrap().clone();
        let excluded = self.excluded.read().unwrap().clone();
        // over-fetch so deleted files can be dropped without leaving the list short
        let mut want = limit + self.delta.lock().unwrap().removed.len().min(50);
        let mut out: Vec<FileHit> = loop {
            let mut hits: Vec<FileHit> = ix.find(&q, want).into_iter().map(|(at, score)| FileHit { path: ix.path(at), dir: ix.is_dir(at), score }).collect();
            let all = hits.len() < want;
            let d = self.delta.lock().unwrap();
            hits.retain(|h| !d.hides(&h.path, None));
            let before = hits.len();
            hits.retain(|h| !inside(&h.path, &excluded));
            let left_out = hits.len() < before; // only until the rescan without that folder is done
            // a removed folder can hold more matches than that; look further, but not forever
            if all || hits.len() >= limit || (want > 5000 && !left_out) {
                break hits;
            }
            want *= 8;
        };
        let mut added: Vec<(PathBuf, i32)> = vec![];
        {
            // the watcher needs this lock too: no disk access while holding it
            let d = self.delta.lock().unwrap();
            let known: HashSet<&PathBuf> = out.iter().map(|h| &h.path).collect();
            let mut ln = vec![]; // reused: this runs for every change on every keystroke
            let mut found: Vec<(&PathBuf, i32)> = vec![];
            for (p, (_, pen)) in &d.added {
                let full = p.as_os_str().as_encoded_bytes();
                let name = &full[full.iter().rposition(|&b| std::path::is_separator(b as char)).map_or(0, |n| n + 1)..];
                if name.is_empty() {
                    continue;
                }
                ln.clear();
                ln.extend(name.iter().map(u8::to_ascii_lowercase));
                found.extend(q.score(&ln, None, *pen, false).filter(|_| !inside(p, &excluded)).map(|s| (p, s)));
            }
            // a short query matches thousands of changes: only the ones that can make the list are copied and looked up on disk
            let best = |(p, s): &(&PathBuf, i32)| (-s, p.as_os_str().len());
            let keep = limit + known.len();
            if found.len() > keep {
                found.select_nth_unstable_by_key(keep, best);
                found.truncate(keep);
            }
            found.sort_unstable_by(|a, b| best(a).cmp(&best(b)).then_with(|| a.0.as_os_str().cmp(b.0.as_os_str())));
            added.extend(found.into_iter().filter(|(p, _)| !known.contains(p)).take(limit).map(|(p, s)| (p.clone(), s)));
        }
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
        let root = ix.push_folder(if cfg!(windows) { b"C:\\" } else { b"/" }, NONE);
        let users = ix.push_folder(b"Users", root);
        ix.push_file(b"report.txt");
        ix.push_folder(b"node_modules", users);
        ix.push_file(b"report.js");
        ix.push_folder(b"Docs", users);
        ix.push_file(b"Report Final.PDF");

        let find = |ix: &Index, q: &str| ix.find(&Query::new(&lower_terms(q)), 10);
        let hits = find(&ix, "report");
        assert_eq!(hits.len(), 3);
        assert_eq!(ix.name(hits[0].0), "report.txt"); // stem match, shallow
        assert_eq!(ix.name(hits[2].0), "report.js"); // inside node_modules ranks last
        assert_eq!(find(&ix, "FINAL rep").len(), 1);
        assert!(find(&ix, "nothing").is_empty());
        let p = ix.path(hits[1].0);
        assert!(ix.is_dir(find(&ix, "docs")[0].0) && !ix.is_dir(hits[1].0));
        assert!(find(&ix, "report\0").is_empty(), "a name never contains the separator");
        assert!(p.ends_with("Users/Docs/Report Final.PDF") || p.ends_with("Users\\Docs\\Report Final.PDF"));
        let long = ix.push_name("AbC".repeat(40).as_bytes()); // capitals across a 64-byte bit word
        assert_eq!(ix.name(long), "AbC".repeat(40));

        let f = std::env::temp_dir().join("seek-test.idx");
        ix.save(&f).unwrap();
        let back = Index::load(&f).unwrap();
        assert_eq!(find(&back, "report").len(), 3);
        assert_eq!(back.name(long), "AbC".repeat(40), "real names survive save + load");
        assert_eq!((back.len(), &back.pen, &back.upper), (ix.len(), &ix.pen, &ix.upper));
        assert!(back._map.is_some(), "used from the file, not copied");
        ix.save(&f).unwrap(); // over a file that is in use
        assert_eq!(back.name(long), "AbC".repeat(40), "the index in use doesn't notice");
        assert_eq!(find(&Index::load(&f).unwrap(), "report").len(), 3);
        let cut = std::env::temp_dir().join("seek-test-cut.idx");
        std::fs::write(&cut, &std::fs::read(&f).unwrap()[..100]).unwrap();
        assert!(Index::map(&cut).is_none(), "half a file is no index");
        let _ = std::fs::remove_file(cut);
        drop(back);

        // the old cache format: a file after a subfolder must still end up in its own folder
        let names = b"\0C:\\\0Sub\0in.txt\0Out.txt";
        let mut v1 = [&b"SEEK1"[..], &(names.len() as u64).to_le_bytes(), names, &4u64.to_le_bytes()].concat();
        for (start, parent, dir) in [(1u32, NONE, 1u8), (5, 0, 1), (9, 1, 0), (16, 0, 0)] {
            v1.extend([&start.to_le_bytes()[..], &parent.to_le_bytes(), &[dir]].concat());
        }
        std::fs::write(&f, v1).unwrap();
        let old = Index::load(&f).unwrap();
        assert_eq!(old.path(find(&old, "out")[0].0), Path::new("C:\\").join("Out.txt"));
        assert_eq!(old.path(find(&old, "in.")[0].0), Path::new("C:\\").join("Sub").join("in.txt"));
        let _ = std::fs::remove_file(f);
    }

    /// A cache of the right size with corrupt contents must be refused, not trusted.
    #[test]
    fn corrupt_cache_is_refused() {
        let mut ix = Index::default();
        let root = ix.push_folder(b"/", NONE);
        let a = ix.push_folder(b"aaa", root);
        ix.push_folder(b"bbb", a);
        ix.push_file(b"hello.txt");
        ix.push_file(b"world.txt");
        let f = std::env::temp_dir().join(format!("seek-corrupt-{}.idx", std::process::id()));
        ix.save(&f).unwrap();
        assert!(Index::map(&f).is_some(), "the intact cache is accepted");
        let bytes = std::fs::read(&f).unwrap();
        let (names, folders) = (ix.lower.len(), ix.folder.len());
        let words = names.div_ceil(64);
        let (off_folder, off_parent, off_lower) = (HEAD + words * 8, HEAD + words * 8 + folders * 4, HEAD + words * 8 + folders * 10);
        let u32_at = |b: &[u8], off: usize| u32::from_le_bytes(b[off..off + 4].try_into().unwrap());
        let check = |what: &str, edit: &dyn Fn(&mut Vec<u8>)| {
            let mut b = bytes.clone();
            edit(&mut b);
            let p = std::env::temp_dir().join(format!("seek-corrupt-{}-{}.idx", std::process::id(), what.replace(' ', "-")));
            std::fs::write(&p, &b).unwrap();
            assert!(Index::map(&p).is_none(), "{what}: must be refused");
            let _ = std::fs::remove_file(p);
        };
        let put = |b: &mut Vec<u8>, off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());
        check("first byte not zero", &|b| b[off_lower] = b'x');
        check("folder not increasing", &|b| put(b, off_folder + 4, u32_at(b, off_folder)));
        check("folder at zero", &|b| put(b, off_folder, 0));
        check("first entry not a folder", &|b| {
            let second = u32_at(b, off_folder + 4);
            put(b, off_folder, second);
            put(b, off_folder + 4, u32_at(b, off_folder + 8));
            put(b, off_folder + 8, names as u32 - 9); // world.txt
        });
        check("folder past names", &|b| put(b, off_folder, names as u32));
        check("folder name not after separator", &|b| {
            let at = u32_at(b, off_folder + 4) as usize;
            b[off_lower + at - 1] = b'x';
        });
        check("parent at itself", &|b| put(b, off_parent + 4, 1));
        check("parent past table", &|b| put(b, off_parent + 4, folders as u32 + 5));
        let _ = std::fs::remove_file(&f);
    }

    /// Names that are not UTF-8 are skipped with their subtree, so no stored path is a lossy one.
    #[cfg(unix)]
    #[test]
    fn build_skips_names_that_are_not_utf8() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let dir = std::env::temp_dir().join(format!("seek-nonutf8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plain")).unwrap();
        std::fs::write(dir.join("keep.txt"), "x").unwrap();
        std::fs::write(dir.join("plain").join("note.txt"), "x").unwrap();
        std::fs::write(dir.join(OsString::from_vec(b"bad\xff.txt".to_vec())), "x").unwrap();
        let bad_dir = dir.join(OsString::from_vec(b"bad\xffdir".to_vec()));
        std::fs::create_dir_all(bad_dir.join("nested")).unwrap();
        std::fs::write(bad_dir.join("hidden.txt"), "x").unwrap();
        std::fs::write(bad_dir.join("nested").join("deep.txt"), "x").unwrap();
        let ix = build(std::slice::from_ref(&dir), &AtomicUsize::new(0), None, &[]);
        let find = |q: &str| ix.find(&Query::new(&lower_terms(q)), 20);
        assert_eq!(find("keep").len(), 1);
        assert_eq!(find("note").len(), 1);
        assert!(find("bad").is_empty(), "a name that is not UTF-8 is not indexed");
        assert!(find("hidden").is_empty(), "the subtree of a skipped folder is not indexed");
        assert!(find("deep").is_empty());
        for (at, _) in find("txt") {
            let p = ix.path(at);
            assert!(p.exists(), "every indexed path is a real one: {p:?}");
        }
        let mut d = Delta::default();
        d.add(&bad_dir.join("hidden.txt"), Instant::now());
        assert!(d.added.is_empty(), "nor is it added by the watcher");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_local_disks_are_scanned() {
        let skip = skipped("22 1 8:2 / / rw shared:1 - ext4 /dev/sda2 rw\n\
            23 22 8:3 / /home rw - ext4 /dev/sda3 rw\n\
            24 22 0:50 / /mnt/nas rw - nfs4 nas:/x rw\n\
            25 22 0:51 / /mnt/c rw - 9p C: rw\n\
            26 22 8:17 / /media/me/My\\040Disk rw - ntfs3 /dev/sdb1 rw\n\
            27 22 8:3 / /srv/again rw - ext4 /dev/sda3 rw\n\
            28 22 0:52 / /mnt/usb rw - autofs x rw\n\
            29 28 8:33 / /mnt/usb rw - vfat /dev/sdc1 rw\n\
            30 22 0:53 / /home/me/My\\040Cloud rw - fuse.rclone r: rw\n\
            broken line");
        let has = |p: &str| skip.contains(Path::new(p));
        assert!(["/mnt/nas", "/mnt/c", "/srv/again", "/home/me/My Cloud", "/proc", "/tmp"].into_iter().all(has));
        assert!(!["/", "/home", "/media/me/My Disk", "/mnt/usb"].into_iter().any(has));
    }

    /// The threaded search must return exactly what checking every name one by one does.
    #[test]
    fn threads_miss_nothing() {
        let mut ix = Index::default();
        let root = ix.push_folder(b"C:\\", NONE);
        for d in 0..4000 {
            ix.push_folder(format!("{}{d}", ["src", ".git", "Photos"][d % 3]).as_bytes(), if d % 2 == 0 { root } else { d as u32 });
            (0..d % 90).for_each(|i| ix.push_file(format!("report {} of {d}.{}", i * d, ["txt", "exe", "pdf"][i % 3]).as_bytes()));
        }
        assert!(ix.lower.len() > PARALLEL_FROM);
        for q in ["r", "7", "report", "git", "exe 77", "3999", "photos2", "zzz"] {
            let terms = lower_terms(q);
            let q = Query::new(&terms);
            let mut all = vec![];
            let mut at = 1;
            while at < ix.lower.len() {
                let f = ix.folder_of(at as u32);
                let dir = ix.is_dir(at as u32);
                let inside = if dir { ix.parent[f] } else { f as u32 };
                let pen = if inside == NONE { 0 } else { ix.pen[inside as usize] as i32 };
                all.extend(q.score(ix.lname(at as u32), None, pen, dir).map(|s| (at as u32, s)));
                at = ix.end(at) + 1;
            }
            all.sort_by_key(best_first);
            all.truncate(40);
            assert_eq!(ix.find(&q, 40), all);
        }
    }
}

/// One letter matches nearly every recent change; that must not stall the searches behind it.
#[cfg(test)]
#[test]
fn many_recent_changes_stay_fast() {
    let f = Files { on: AtomicBool::new(true), ..Default::default() };
    let dir = std::env::temp_dir().join("seek-none");
    f.delta.lock().unwrap().added.extend((0..MAX_DELTA).map(|i| (dir.join(format!("test{i}.txt")), (Instant::now(), 3))));
    let t = Instant::now();
    assert_eq!(f.search("t", 40).len(), 40);
    let took = t.elapsed();
    println!("{MAX_DELTA} changes: {took:?}");
    assert!(took.as_millis() < 500, "took {took:?}");
}

/// Whole folders, on a real disk with the real watcher: Windows reports only the folder itself.
#[cfg(all(test, windows))]
#[test]
fn folders_come_and_go() {
    let tmp = std::env::temp_dir().canonicalize().unwrap().join(format!("seek-watch-{}", std::process::id()));
    let tmp = PathBuf::from(tmp.to_string_lossy().trim_start_matches(r"\\?\"));
    let (root, out) = (tmp.join("root"), tmp.join("out"));
    let _ = std::fs::remove_dir_all(&tmp);
    for d in [root.join("Proj").join("sub"), root.join("keep"), out.clone()] {
        std::fs::create_dir_all(d).unwrap();
    }
    let write = |p: PathBuf| std::fs::write(p, "x").unwrap();
    (0..200).for_each(|i| write(root.join("Proj").join("sub").join(format!("note{i}.txt"))));
    write(root.join("keep").join("a longer name with note.txt"));
    let f = Arc::new(Files { on: AtomicBool::new(true), cache: tmp.join("t.idx"), roots: vec![root.clone()], ..Default::default() });
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed().as_secs() < 15, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let n = |q: &str| f.search(q, 1000).len();
    f.rebuild();
    wait("first scan", &|| !f.building.load(Relaxed) && n("note") == 201);
    f.watch();

    std::fs::rename(root.join("Proj"), out.join("Proj")).unwrap();
    wait("moved away", &|| n("note") == 1);
    assert_eq!(f.search("note", 5).len(), 1, "200 gone matches don't crowd out the one that's left");
    std::fs::create_dir(root.join("Proj")).unwrap();
    wait("new folder", &|| n("proj") == 1);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(n("note"), 1, "a new folder of the same name doesn't bring the old files back");
    std::fs::remove_dir(root.join("Proj")).unwrap();
    std::fs::rename(out.join("Proj"), root.join("Moved")).unwrap();
    wait("moved in", &|| n("note") == 201);
    assert!(f.search("note7.txt", 5)[0].path.ends_with(r"Moved\sub\note7.txt"));
    std::fs::rename(root.join("Moved"), root.join("Proj")).unwrap();
    wait("renamed", &|| n("note") == 201 && n("moved") == 0 && f.search("note7.txt", 5)[0].path.starts_with(root.join("Proj")));
    std::fs::remove_dir_all(root.join("Proj")).unwrap();
    wait("deleted", &|| n("note") == 1);

    // a folder the user excludes: gone at once, nothing new from it, and back when it's no longer excluded
    std::fs::create_dir(root.join("keep").join("Private")).unwrap();
    std::fs::create_dir(root.join("keep").join("Private too")).unwrap();
    write(root.join("keep").join("Private").join("secret.txt"));
    write(root.join("keep").join("Private too").join("secret2.txt"));
    wait("both found", &|| n("secret") == 2);
    f.exclude(vec![PathBuf::from(root.join("keep").join("private").to_string_lossy().to_uppercase())]);
    assert_eq!(n("secret"), 1, "at once, and not the folder whose name only starts the same");
    write(root.join("keep").join("Private").join("secret3.txt"));
    wait("rescanned", &|| !f.building.load(Relaxed));
    assert_eq!((n("secret"), f.ix.read().unwrap().find(&Query::new(&lower_terms("secret")), 10).len()), (1, 1), "not in the index either");
    f.exclude(vec![]);
    f.exclude(vec![]); // while the first one's scan runs
    wait("back again", &|| n("secret") == 3 && !f.building.load(Relaxed) && !f.again.load(Relaxed));
    std::fs::remove_dir_all(root.join("keep").join("Private")).unwrap();
    std::fs::remove_dir_all(root.join("keep").join("Private too")).unwrap();
    wait("cleaned up", &|| n("secret") == 0);

    // Windows lost some changes: only a rescan can find them
    f.watchers.lock().unwrap().clear();
    write(root.join("keep").join("unseen note.txt"));
    let tx = f.fresh.lock().unwrap().clone().unwrap();
    f.changed(Ok(notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)), &tx);
    wait("rescan", &|| n("note") == 2);
    f.set_on(false);
    drop(tx);
    wait("the thread ends", &|| Arc::weak_count(&f) == 0);
    let _ = std::fs::remove_dir_all(&tmp);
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
    let ix = build(&default_roots(), &AtomicUsize::new(0), old.as_ref(), &[]);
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
    println!("RAM: {} MB", (ix.lower.len() + ix.upper.len() * 8 + ix.folder.len() * 10) >> 20);
    for q in ["v", "va", "val", "valorant", "chrome", "report pdf", "a"] {
        let terms = lower_terms(q);
        let mut took: Vec<_> = (0..21).map(|_| {
            let t = Instant::now();
            std::hint::black_box(ix.find(&Query::new(&terms), 40));
            t.elapsed()
        }).collect();
        took.sort();
        println!("{q:>12}: median {:?}, worst {:?}", took[10], took[20]);
    }
    // the worst case: a huge folder that was just deleted hides nearly every match
    let f = Files { on: AtomicBool::new(true), ix: RwLock::new(Arc::new(ix)), ..Default::default() };
    for gone in ["", r"C:\Windows"] {
        f.delta.lock().unwrap().removed.insert(gone.into(), Instant::now());
        for q in ["dll", "a"] {
            let mut took: Vec<_> = (0..11).map(|_| {
                let t = Instant::now();
                std::hint::black_box(f.search(q, 40));
                t.elapsed()
            }).collect();
            took.sort();
            println!("{q:>12} without {gone:?}: median {:?}, worst {:?}", took[5], took[10]);
        }
    }
}
