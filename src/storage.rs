//! `/storage`: what fills a drive. The first look at a drive reads the size of everything on it, folder by folder on a few
//! threads, and the page fills up meanwhile. Only folders are kept; a folder's files are listed when it's opened.
//! The idea and the look of the page come from Switchblade (MIT, see THIRD-PARTY.md).

use crate::lang::{f, t};
use crate::{item, Item};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Forget the scans this long after the last look: they take tens of MB.
const KEEP: Duration = Duration::from_secs(10 * 60);
/// Folders inside a folder that get their own piece of the outer ring.
const INSIDE: usize = 8;

struct Node {
    name: Box<str>,
    parent: u32,
    /// The folders in this one are `first..first + kids`: they're added together.
    first: u32,
    kids: u32,
    size: u64,
}

#[derive(Default)]
struct Tree(Vec<Node>);

impl Tree {
    /// What reading folder `at` found: its subfolders, and the size of the files right in it. Returns the first subfolder's place.
    fn add(&mut self, at: u32, dirs: &[String], bytes: u64) -> u32 {
        let first = self.0.len() as u32;
        self.0.extend(dirs.iter().map(|d| Node { name: d.as_str().into(), parent: at, first: 0, kids: 0, size: 0 }));
        let n = &mut self.0[at as usize];
        (n.first, n.kids) = (first, dirs.len() as u32);
        self.resize(at, |s| s + bytes);
        first
    }

    fn resize(&mut self, mut at: u32, to: impl Fn(u64) -> u64) {
        loop {
            let n = &mut self.0[at as usize];
            n.size = to(n.size);
            if n.parent == at || n.name.is_empty() {
                return; // the drive, or a folder deleted while it was being read
            }
            at = n.parent;
        }
    }

    fn kids(&self, at: u32) -> impl Iterator<Item = (u32, &Node)> {
        let n = &self.0[at as usize];
        (n.first..n.first + n.kids).map(|i| (i, &self.0[i as usize])).filter(|(_, k)| !k.name.is_empty())
    }

    /// `inside`: a path from the drive on.
    fn find(&self, inside: &Path) -> Option<u32> {
        inside.components().try_fold(0, |at, c| {
            let c = c.as_os_str().to_str()?;
            self.kids(at).find(|(_, k)| if cfg!(windows) { k.name.to_lowercase() == c.to_lowercase() } else { *k.name == *c }).map(|k| k.0)
        })
    }

    fn remove(&mut self, inside: &Path, file: u64) {
        let (at, bytes) = match self.find(inside) {
            Some(0) => return,
            Some(at) => {
                self.0[at as usize].name = "".into();
                (self.0[at as usize].parent, self.0[at as usize].size)
            }
            None => match inside.parent().and_then(|p| self.find(p)) {
                Some(at) => (at, file),
                None => return,
            },
        };
        self.resize(at, |s| s.saturating_sub(bytes));
    }
}

/// Folder sizes from an earlier day, to say what grew. Folder → bytes, only the ones that matter.
#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
struct Past {
    /// Unix seconds.
    at: u64,
    sizes: HashMap<String, u64>,
}

const WORTH_KEEPING: u64 = 32 << 20;
const GREW: u64 = 256 << 20;

/// Put today's sizes with the earlier ones and return what to compare with: about a week old, never from today.
fn compare(all: &mut Vec<Past>, today: Past) -> Option<Past> {
    const DAY: u64 = 86400;
    let age = |p: &Past| today.at.saturating_sub(p.at);
    let base = all.iter().filter(|p| age(p) > DAY * 3 / 4).min_by_key(|p| age(p).abs_diff(7 * DAY)).cloned();
    if all.last().is_none_or(|p| age(p) > DAY * 3 / 4) {
        all.push(today);
        let extra = all.len().saturating_sub(8);
        all.drain(..extra);
    }
    base
}

impl Tree {
    fn sizes(&self) -> HashMap<String, u64> {
        let mut out = HashMap::new();
        let mut todo = vec![(0, PathBuf::new())];
        while let Some((at, path)) = todo.pop() {
            for (i, k) in self.kids(at).filter(|(_, k)| k.size >= WORTH_KEEPING) {
                let p = path.join(&*k.name);
                out.insert(key(&p), k.size);
                todo.push((i, p));
            }
        }
        out
    }
}

/// A folder's name in `Past`: what's typed may have other capitals than the disk.
fn key(p: &Path) -> String {
    if cfg!(windows) { p.to_string_lossy().to_lowercase() } else { p.to_string_lossy().into_owned() }
}

pub fn size(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} GB", b as f64 / (1u64 << 30) as f64) } else { format!("{} MB", b >> 20) }
}

#[derive(Default)]
struct Todo {
    folders: Vec<(u32, PathBuf)>,
    busy: usize,
}

struct Scan {
    root: PathBuf,
    tree: Mutex<Tree>,
    todo: Mutex<Todo>,
    wake: Condvar,
    stop: AtomicBool,
    files: AtomicUsize,
    /// When it finished, and how much of the used space it couldn't see.
    done: Mutex<Option<(Instant, u64)>>,
    before: Mutex<Option<Past>>,
    #[cfg(not(windows))]
    seen: Mutex<std::collections::HashSet<(u64, u64)>>,
    #[cfg(not(windows))]
    skip: std::collections::HashSet<PathBuf>,
}

impl Scan {
    /// `past`: the file with earlier sizes, if any.
    fn start(root: &Path, past: &Path) -> Arc<Scan> {
        let s = Arc::new(Scan {
            root: root.into(),
            tree: Mutex::new(Tree(vec![Node { name: root.to_string_lossy().into(), parent: 0, first: 0, kids: 0, size: 0 }])),
            todo: Mutex::new(Todo { folders: vec![(0, root.into())], busy: 0 }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            files: AtomicUsize::new(0),
            done: Mutex::new(None),
            before: Mutex::new(None),
            #[cfg(not(windows))]
            seen: Default::default(),
            #[cfg(not(windows))]
            skip: crate::files::not_local(),
        });
        let (me, past) = (s.clone(), past.to_path_buf());
        std::thread::spawn(move || {
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
            std::thread::scope(|s| (0..threads).for_each(|_| { s.spawn(|| me.work()); }));
            let used = space(&me.root).map_or(0, |(total, free)| total - free);
            let seen = me.tree.lock().unwrap().0[0].size;
            if !past.as_os_str().is_empty() && !me.stop.load(Relaxed) {
                static ONE: Mutex<()> = Mutex::new(()); // two drives can finish together
                let _one = ONE.lock().unwrap();
                let mut all: HashMap<String, Vec<Past>> = std::fs::read_to_string(&past).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
                let sizes = me.tree.lock().unwrap().sizes();
                *me.before.lock().unwrap() = compare(all.entry(me.root.to_string_lossy().into()).or_default(), Past { at: crate::now(), sizes });
                let _ = serde_json::to_string(&all).map(|s| crate::write_whole(&past, &s));
            }
            *me.done.lock().unwrap() = Some((Instant::now(), used.saturating_sub(seen)));
        });
        s
    }

    fn work(&self) {
        loop {
            let (at, dir) = {
                let mut q = self.todo.lock().unwrap();
                loop {
                    if self.stop.load(Relaxed) || (q.folders.is_empty() && q.busy == 0) {
                        self.wake.notify_all();
                        return;
                    }
                    if let Some(next) = q.folders.pop() {
                        q.busy += 1;
                        break next;
                    }
                    q = self.wake.wait(q).unwrap();
                }
            };
            let (mut dirs, mut bytes, mut files) = (vec![], 0, 0);
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                match e.file_type() {
                    Ok(k) if k.is_dir() => dirs.extend(Some(e.file_name()).filter(|_| self.wants(&e.path()))),
                    Ok(_) => {
                        files += 1;
                        bytes += self.count(&e);
                    }
                    Err(_) => {}
                }
            }
            self.files.fetch_add(files, Relaxed);
            let names: Vec<String> = dirs.iter().map(|d: &std::ffi::OsString| d.to_string_lossy().into_owned()).collect();
            let first = self.tree.lock().unwrap().add(at, &names, bytes);
            let mut q = self.todo.lock().unwrap();
            q.busy -= 1;
            q.folders.extend(dirs.iter().enumerate().map(|(i, d)| (first + i as u32, dir.join(d))));
            drop(q);
            self.wake.notify_all();
        }
    }

    #[cfg(windows)]
    fn wants(&self, _: &Path) -> bool {
        true
    }
    #[cfg(not(windows))]
    fn wants(&self, dir: &Path) -> bool {
        !self.skip.contains(dir)
    }

    // shortcut: a file with several names (hard links) counts once per name on Windows, where telling costs opening every
    // file. Mostly C:\Windows\WinSxS; ask for the file id there if the numbers bother people.
    #[cfg(windows)]
    fn count(&self, e: &std::fs::DirEntry) -> u64 {
        e.metadata().map_or(0, |m| on_disk(&m, &e.path()))
    }
    #[cfg(not(windows))]
    fn count(&self, e: &std::fs::DirEntry) -> u64 {
        use std::os::unix::fs::MetadataExt;
        let Ok(m) = e.metadata() else { return 0 };
        if m.nlink() > 1 && !self.seen.lock().unwrap().insert((m.dev(), m.ino())) {
            return 0;
        }
        on_disk(&m, &e.path())
    }
}

/// The space a file really takes: nothing for what's only in OneDrive, less for compressed files and half-empty disk images.
fn on_disk(m: &std::fs::Metadata, p: &Path) -> u64 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::*;
        let has = |a: FILE_FLAGS_AND_ATTRIBUTES| m.file_attributes() & a.0 != 0;
        if has(FILE_ATTRIBUTE_OFFLINE) || has(FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) {
            return 0;
        }
        if has(FILE_ATTRIBUTE_SPARSE_FILE) || has(FILE_ATTRIBUTE_COMPRESSED) {
            let mut high = 0;
            let low = unsafe { GetCompressedFileSizeW(&HSTRING::from(p), Some(&mut high)) };
            if low != u32::MAX {
                return (high as u64) << 32 | low as u64;
            }
        }
        m.len().next_multiple_of(4096) // disks hand out space in blocks of this size
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = p;
        m.blocks() * 512
    }
}

/// (size, free) of the drive `root`.
fn space(root: &Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let (mut total, mut free) = (0, 0);
        unsafe { GetDiskFreeSpaceExW(&HSTRING::from(root), None, Some(&mut total), Some(&mut free)) }.ok()?;
        Some((total, free))
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("df").args(["-B1", "--output=size,avail"]).arg(root).output().ok()?;
        let out = String::from_utf8(out.stdout).ok()?;
        let mut n = out.lines().nth(1)?.split_whitespace().map(|n| n.parse().ok());
        Some((n.next()??, n.next()??))
    }
}

/// "C:\Users\me\do" → the drive C:\, the folder Users\me on it, and "do" to look for in there.
fn split(typed: &str) -> Option<(PathBuf, PathBuf, String)> {
    #[cfg(windows)]
    {
        let p = typed.replace('/', "\\");
        let b = p.as_bytes();
        if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":\\") {
            return None;
        }
        let (dir, name) = p.rsplit_once('\\')?;
        Some((p[..3].to_uppercase().into(), dir.get(3..).unwrap_or_default().into(), name.to_lowercase()))
    }
    #[cfg(not(windows))]
    {
        let (dir, name) = typed.strip_prefix('/')?.rsplit_once('/').unwrap_or(("", &typed[1..]));
        Some(("/".into(), dir.into(), name.to_lowercase()))
    }
}

/// A disk in this PC or plugged into it: a network drive could take hours.
fn local(root: &Path) -> bool {
    #[cfg(windows)]
    return matches!(unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&windows::core::HSTRING::from(root)) }, 2 | 3);
    #[cfg(not(windows))]
    return root == Path::new("/");
}

#[derive(Default)]
pub struct Storage {
    scans: Mutex<Vec<Arc<Scan>>>,
    looked: Mutex<Option<Instant>>,
    /// The file with sizes from earlier days.
    past: PathBuf,
}

impl Storage {
    pub fn new(past: PathBuf) -> Arc<Storage> {
        Arc::new(Storage { past, ..Default::default() })
    }

    /// The scan of a drive, started if there's none yet (or `again`).
    fn scan(self: &Arc<Self>, root: &Path, again: bool) -> Arc<Scan> {
        let first = self.looked.lock().unwrap().replace(Instant::now()).is_none();
        if first {
            let me = self.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(60));
                let mut looked = me.looked.lock().unwrap();
                if looked.is_some_and(|t| t.elapsed() > KEEP) {
                    *looked = None;
                    drop(looked);
                    me.scans.lock().unwrap().drain(..).for_each(|s| s.stop.store(true, Relaxed));
                    return;
                }
            });
        }
        let mut all = self.scans.lock().unwrap();
        if let Some(i) = all.iter().position(|s| s.root == root) {
            if !again {
                return all[i].clone();
            }
            all.remove(i).stop.store(true, Relaxed);
        }
        let s = Scan::start(root, &self.past);
        all.push(s.clone());
        s
    }

    pub fn again(self: &Arc<Self>, root: &str) {
        self.scan(Path::new(root), true);
    }

    /// The size of a file, for `removed`: ask before it's deleted.
    pub fn size(p: &str) -> u64 {
        std::fs::symlink_metadata(p).map_or(0, |m| on_disk(&m, Path::new(p)))
    }

    pub fn removed(&self, p: &str, file: u64) {
        for s in self.scans.lock().unwrap().iter() {
            if let Ok(inside) = Path::new(p).strip_prefix(&s.root) {
                s.tree.lock().unwrap().remove(inside, file);
            }
        }
    }

    pub fn items(self: &Arc<Self>, typed: &str, max: usize) -> Vec<Item> {
        let Some((root, dir, name)) = split(typed) else {
            let drives = crate::files::default_roots();
            if let ([one], true) = (&drives[..], typed.is_empty()) {
                return self.folder(one, Path::new(""), "", max);
            }
            let typed = typed.to_lowercase();
            let mut all = 0;
            let mut out: Vec<Item> = drives.iter().filter(|d| d.to_string_lossy().to_lowercase().starts_with(&typed)).filter_map(|d| {
                let (total, free) = space(d)?;
                all += total;
                let name = d.to_string_lossy();
                Some(Item { data: json!({ "bytes": total, "free": free }), ..item("dir", name.as_ref(), f("{0} free", &[&size(free)]), name.as_ref(), 0) })
            }).collect();
            if out.is_empty() {
                return vec![item("info", t("No matches"), "", "", 0)];
            }
            out.push(Item { data: json!({ "page": { "path": "", "total": all } }), ..item("info", t("Pick a drive to see what fills it"), "", "", 0) });
            return out;
        };
        if !local(&root) {
            return vec![item("info", t("Only disks in this PC can be measured"), "", "", 0)];
        }
        self.folder(&root, &dir, &name, max)
    }

    fn folder(self: &Arc<Self>, root: &Path, dir: &Path, name: &str, max: usize) -> Vec<Item> {
        let scan = self.scan(root, false);
        let path = root.join(dir);
        // files first: no disk access while the scan waits for the lock
        let files = std::fs::read_dir(&path).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|k| !k.is_dir()));
        let mut found: Vec<(u64, String, Option<serde_json::Value>)> = files.map(|e| (e.metadata().map_or(0, |m| on_disk(&m, &e.path())), e.file_name().to_string_lossy().into_owned(), None)).collect();
        let done = *scan.done.lock().unwrap();
        let total = {
            let tree = scan.tree.lock().unwrap();
            let Some(at) = tree.find(dir) else {
                return vec![item("info", t(if done.is_some() { "That folder isn't in the last scan" } else { "Still scanning…" }), path.to_string_lossy(), "", 0), status(&scan, done, 0, &path)];
            };
            found.extend(tree.kids(at).map(|(i, k)| {
                let mut inside: Vec<_> = tree.kids(i).filter(|(_, g)| g.size > k.size / 50).map(|(_, g)| (g.size, &g.name)).collect();
                inside.sort_unstable_by(|a, b| b.cmp(a));
                inside.truncate(INSIDE);
                (k.size, k.name.to_string(), Some(json!(inside)))
            }));
            tree.0[at as usize].size
        };
        let everything = found.len();
        found.retain(|f| f.1.to_lowercase().contains(name));
        found.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let rest = found.split_off(found.len().min(max));
        let before = scan.before.lock().unwrap();
        let mut out: Vec<Item> = found.into_iter().map(|(bytes, name, inside)| {
            let kind = if inside.is_some() { "dir" } else { "file" };
            let p = path.join(&name);
            let grew = before.as_ref().filter(|_| inside.is_some()).and_then(|b| {
                let more = bytes.checked_sub(b.sizes.get(&key(&dir.join(&name))).copied().unwrap_or(0)).filter(|m| *m >= GREW)?;
                Some(f("{0} more than {1}", &[&size(more), &crate::clip::ago(Duration::from_secs(crate::now().saturating_sub(b.at)))]))
            });
            Item { data: json!({ "bytes": bytes, "inside": inside }), ..item(kind, name, grew.unwrap_or_default(), p.to_string_lossy(), 0) }
        }).collect();
        drop(before);
        let more = |title: String, bytes: u64| Item { data: json!({ "bytes": bytes }), ..item("info", title, "", "", 0) };
        if !rest.is_empty() {
            out.push(more(f("{0} smaller ones", &[&rest.len().to_string()]), rest.iter().map(|r| r.0).sum()));
        }
        let hidden = done.map_or(0, |d| d.1);
        if dir.as_os_str().is_empty() && name.is_empty() && hidden > 1 << 30 {
            out.push(more(t("Kept by the system, or only for administrators").into(), hidden));
        }
        if out.is_empty() {
            out.push(item("info", t(if everything == 0 { "Nothing in here" } else { "No matches" }), "", "", 0));
        }
        out.push(status(&scan, done, total, &path));
        out
    }
}

/// The last row: how the scan is doing, and in `page` what the chart needs to know about the folder itself.
fn status(scan: &Scan, done: Option<(Instant, u64)>, total: u64, path: &Path) -> Item {
    let page = json!({ "page": { "path": path.to_string_lossy(), "total": total, "free": space(&scan.root).map(|s| s.1), "scanning": done.is_none() } });
    let files = scan.files.load(Relaxed).to_string();
    let i = match done {
        None => item("info", f("Scanning… {0} files so far", &[&files]), "", "", 0),
        Some((at, _)) => {
            item("sys", t("Scan again"), f("{0} files, {1}", &[&files, &crate::clip::ago(at.elapsed())]), format!("storage-scan:{}", scan.root.to_string_lossy()), 0)
        }
    };
    Item { data: page, ..i }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_a_folder() {
        let tmp = std::env::temp_dir().join(format!("seek-storage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("Big").join("deep")).unwrap();
        std::fs::create_dir_all(tmp.join("empty")).unwrap();
        let write = |p: &str, n: usize| std::fs::write(tmp.join(p), vec![1u8; n]).unwrap();
        write("Big/deep/a.bin", 1 << 20);
        write("Big/b.bin", 8192);
        write("c.txt", 1 << 16);
        let s = Arc::new(Storage::default());
        let scan = s.scan(&tmp, false);
        let t = Instant::now();
        while scan.done.lock().unwrap().is_none() {
            assert!(t.elapsed().as_secs() < 10);
            std::thread::sleep(Duration::from_millis(5));
        }
        let size = |p: &str| { let t = scan.tree.lock().unwrap(); t.find(Path::new(p)).map(|i| t.0[i as usize].size) };
        let near = |got: Option<u64>, want: u64| got.is_some_and(|g| g.abs_diff(want) <= 16384);
        assert!(near(size("Big"), (1 << 20) + 8192) && near(size("Big/deep"), 1 << 20) && size("empty") == Some(0));
        assert!(near(size(""), (1 << 20) + 8192 + (1 << 16)));
        let page = |dir: &str, name: &str, max| s.folder(&tmp, Path::new(dir), name, max);
        let names = |v: &[Item]| v.iter().map(|i| i.title.clone()).collect::<Vec<_>>();
        let top = page("", "", 40);
        assert_eq!(names(&top)[..3], ["Big", "c.txt", "empty"], "biggest first");
        assert_eq!((top[0].kind.as_str(), &top[0].data["inside"][0][1]), ("dir", &json!("deep")));
        assert_eq!(names(&page("", "C.T".to_lowercase().as_str(), 40))[0], "c.txt", "what's typed after the folder filters it");
        assert_eq!(page("", "", 1)[1].title, "2 smaller ones");
        assert_eq!(page("nope", "", 40)[0].title, "That folder isn't in the last scan");
        // deleting takes the size off every folder above
        s.removed(&tmp.join("Big").join("deep").to_string_lossy(), 0);
        s.removed(&tmp.join("c.txt").to_string_lossy(), size("").unwrap() - size("Big").unwrap());
        assert_eq!((size("Big/deep"), size(""), size("Big")), (None, size("Big"), Some(8192)));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn compares_with_last_week() {
        let day = |d: u64| Past { at: d * 86400, sizes: HashMap::from([("x".into(), d)]) };
        let mut all = vec![];
        assert!(compare(&mut all, day(1)).is_none(), "nothing to compare with the first time");
        assert!(compare(&mut all, Past { at: 86400 + 60, ..day(1) }).is_none() && all.len() == 1, "a minute later is the same day");
        assert_eq!(compare(&mut all, day(3)).unwrap().sizes["x"], 1);
        assert_eq!(compare(&mut all, day(11)).unwrap().sizes["x"], 3, "the one nearest to a week ago");
        (12..30).for_each(|d| { compare(&mut all, day(d)); });
        assert_eq!(all.len(), 8);
    }

    #[test]
    #[cfg(windows)]
    fn reads_what_is_typed() {
        let s = |p: &str| split(p).map(|(r, d, n)| (r.to_string_lossy().into_owned(), d.to_string_lossy().into_owned(), n));
        let is = |r: &str, d: &str, n: &str| Some((r.to_string(), d.to_string(), n.to_string()));
        assert_eq!(s(r"c:\"), is("C:\\", "", ""));
        assert_eq!(s(r"C:\Us"), is("C:\\", "", "us"));
        assert_eq!(s("C:/Users/me/Do"), is("C:\\", r"Users\me", "do"));
        assert_eq!(s(r"C:\Users\"), is("C:\\", "Users", ""));
        assert_eq!((s("C:"), s("vid"), s(r"\\server\x\"), s("é:\\")), (None, None, None, None));
    }

    /// cargo test --release live_storage -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_storage() {
        for root in crate::files::default_roots() {
            let t = Instant::now();
            let s = Scan::start(&root, Path::new(""));
            while s.done.lock().unwrap().is_none() {
                std::thread::sleep(Duration::from_millis(50));
            }
            let (total, free) = space(&root).unwrap();
            let tree = s.tree.lock().unwrap();
            println!("{root:?}: {:?}, {} files, {} folders, found {} MB, used {} MB", t.elapsed(), s.files.load(Relaxed), tree.0.len(), tree.0[0].size >> 20, (total - free) >> 20);
        }
    }
}
