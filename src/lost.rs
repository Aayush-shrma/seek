//! `/lost`: where did my file go? The watcher over every drive already sees what's moved, renamed and deleted; this keeps
//! a short journal of it (names and times, only on this PC) and puts it together with the Recycle Bin.

use crate::lang::{f, t};
use crate::{item, Item};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub enum Event {
    New(PathBuf),
    Gone(PathBuf),
    /// Renamed from, followed by what it's called now.
    From(PathBuf),
    To(PathBuf),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Entry {
    from: PathBuf,
    /// Where it is now; none: deleted.
    to: Option<PathBuf>,
    /// Unix seconds.
    at: u64,
}

/// The journal keeps this many, and what's older than this many seconds goes.
const KEEP: usize = 2000;
const DAYS: u64 = 60 * 86400;
/// More at once is a program at work (a git checkout, an uninstall), not someone losing a file.
const FLOOD: usize = 200;
/// A copy to another drive ends this long after it began, at most; then the original goes.
const COPYING: u64 = 600;

/// Something a person would look for, not a program's own files.
pub fn worth(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_lowercase) else { return false };
    let passing = name.starts_with(['~', '.', '$']) || [".tmp", ".temp", ".crdownload", ".part", ".partial", ".download", ".lock", ".log", ".bak", ".swp"].iter().any(|e| name.ends_with(e));
    !passing && !p.parent().is_some_and(crate::files::noisy)
}

fn there(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Are these on different drives?
fn other_drive(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    return a.components().next() != b.components().next();
    #[cfg(not(windows))]
    {
        // paths don't say it there; the files may be gone, their folders rarely are
        use std::os::unix::fs::MetadataExt;
        let drive = |p: &Path| std::fs::metadata(p.parent()?).ok().map(|m| m.dev());
        matches!((drive(a), drive(b)), (Some(a), Some(b)) if a != b)
    }
}

#[derive(Default)]
struct Journal {
    all: Vec<Entry>,
    /// Lately created, to tell a move from a deletion.
    new: Vec<(PathBuf, u64)>,
}

impl Journal {
    /// `there`: is that path on the disk now? Asked a moment after the changes, when programs that save by renaming are done.
    fn note(&mut self, batch: Vec<Event>, now: u64, there: impl Fn(&Path) -> bool) -> bool {
        let (mut gone, mut moved, mut from): (Vec<PathBuf>, Vec<(PathBuf, PathBuf)>, Vec<PathBuf>) = Default::default();
        let mut just = false; // the event before was a `From`
        for e in batch {
            let after = std::mem::replace(&mut just, matches!(e, Event::From(_)));
            match e {
                Event::New(p) => self.new.push((p, now)),
                Event::Gone(p) => gone.push(p),
                Event::From(p) => from.push(p),
                Event::To(p) => match from.iter().rposition(|f| f.parent() == p.parent()).or(from.len().checked_sub(1).filter(|_| after)) {
                    Some(i) => moved.push((from.remove(i), p)),
                    None => self.new.push((p, now)),
                },
            }
        }
        gone.extend(from);
        self.new.retain(|n| now.saturating_sub(n.1) <= COPYING);
        let extra = self.new.len().saturating_sub(5000);
        self.new.drain(..extra);
        // a deleted folder counts as one, whatever was in it
        gone.sort_unstable();
        gone.dedup_by(|p, before| p.starts_with(before));
        gone.retain(|p| worth(p) && !there(p));
        if gone.len() > FLOOD {
            gone.clear();
        }
        // build folders say what they are, whatever they're called
        gone.retain(|p| !p.ancestors().skip(1).any(|d| ["CACHEDIR.TAG", ".rustc_info.json"].iter().any(|m| there(&d.join(m)))));
        for p in gone {
            // the same name appeared somewhere else: at the same moment on this drive, some time before on another
            let to = self.new.iter().rev().map(|n| (&n.0, now.saturating_sub(n.1))).find(|(n, ago)| {
                n.file_name() == p.file_name() && **n != p && (*ago < 10 || other_drive(n, &p)) && worth(n) && there(n)
            });
            // made minutes ago and gone already: a program's temporary file, nothing lost
            if to.is_none() && self.new.iter().any(|n| n.0 == p) {
                continue;
            }
            moved.push((p.clone(), to.map_or(PathBuf::new(), |t| t.0.clone())));
        }
        // a name it had for a second is how programs save, nobody knew it by that
        moved.retain(|(a, _)| !self.new.iter().any(|n| n.0 == *a && n.1 == now));
        moved.retain(|(a, b)| worth(a) && !there(a) && (b.as_os_str().is_empty() || there(b)));
        if moved.len() > FLOOD {
            return false;
        }
        for (from, to) in &moved {
            let to = Some(to.clone()).filter(|t| !t.as_os_str().is_empty());
            // moved again: what was noted before follows it. Deleted: it still says what the file was called last.
            if to.is_some() {
                self.all.iter_mut().filter(|e| e.to.as_ref() == Some(from)).for_each(|e| (e.to, e.at) = (to.clone(), now));
            }
            self.all.retain(|e| e.from != *from && Some(&e.from) != e.to.as_ref());
            self.all.push(Entry { from: from.clone(), to, at: now });
        }
        self.all.retain(|e| now.saturating_sub(e.at) < DAYS);
        let extra = self.all.len().saturating_sub(KEEP);
        self.all.drain(..extra);
        !moved.is_empty()
    }
}

#[derive(Default)]
pub struct Lost {
    journal: Mutex<Journal>,
    path: PathBuf,
}

impl Lost {
    /// What the watcher sees goes into the sender.
    pub fn new(path: PathBuf) -> (Arc<Lost>, Sender<Event>) {
        let all = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let me = Arc::new(Lost { journal: Mutex::new(Journal { all, new: vec![] }), path });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn({ let me = me.clone(); move || me.listen(rx) });
        (me, tx)
    }

    fn listen(&self, rx: Receiver<Event>) {
        while let Ok(first) = rx.recv() {
            std::thread::sleep(Duration::from_secs(2)); // the other half of a move, or of a save, is on its way
            let batch = std::iter::once(first).chain(rx.try_iter()).collect();
            if self.journal.lock().unwrap().note(batch, crate::now(), there) {
                self.save();
            }
        }
    }

    fn save(&self) {
        let j = self.journal.lock().unwrap(); // until it's written: two at once would mix in the same .tmp
        let Ok(s) = serde_json::to_string(&j.all) else { return };
        let _ = crate::write_whole(&self.path, &s);
    }

    pub fn clear(&self) {
        self.journal.lock().unwrap().all.clear();
        self.save();
    }

    /// Leave out what was noted from folders that are excluded now.
    pub fn exclude(&self, dirs: &[PathBuf]) {
        self.journal.lock().unwrap().all.retain(|e| !crate::files::inside(&e.from, dirs) && !e.to.as_ref().is_some_and(|t| crate::files::inside(t, dirs)));
        self.save();
    }

    /// Files that used to be called this, for the normal search: (now, what it was called).
    pub fn renamed(&self, q: &str) -> Vec<(PathBuf, String)> {
        let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_string).collect();
        let has = |p: &Path| { let n = name(p).to_lowercase(); words.iter().all(|w| n.contains(w)) };
        let found: Vec<(PathBuf, String)> = self.journal.lock().unwrap().all.iter().rev().filter_map(|e| Some((e.to.clone().filter(|t| has(&e.from) && !has(t))?, name(&e.from)))).take(20).collect();
        found.into_iter().filter(|f| there(&f.0)).take(3).collect()
    }

    /// What this was called, or where it was, before.
    pub fn before(&self, p: &Path) -> Vec<PathBuf> {
        self.journal.lock().unwrap().all.iter().filter(|e| e.to.as_deref() == Some(p)).map(|e| e.from.clone()).collect()
    }

    pub fn items(&self, q: &str, max: usize) -> Vec<Item> {
        let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_string).collect();
        let named = |p: &Path| { let n = name(p).to_lowercase(); words.iter().all(|w| n.contains(w)) };
        let now = crate::now();
        let mut out: Vec<(u64, Item)> = vec![];
        let bin = bin();
        let noted = self.journal.lock().unwrap().all.clone();
        for b in &bin {
            let from = b.original_path();
            // also by a name it had before
            if named(&from) || noted.iter().any(|e| e.to.as_ref() == Some(&from) && named(&e.from)) {
                let at = b.time_deleted.max(0) as u64;
                let place = if cfg!(windows) { t("Recycle Bin") } else { t("Trash") };
                out.push((at, item("bin", name(&from), f("In the {0}, deleted {1} from {2}", &[place, &ago(now, at), &folder(&from)]), b.id.to_string_lossy(), 0)));
            }
        }
        let binned: std::collections::HashSet<PathBuf> = bin.iter().map(|b| b.original_path()).collect();
        for e in noted.into_iter().rev().filter(|e| named(&e.from) || e.to.as_deref().is_some_and(named)) {
            if out.len() >= max * 4 {
                break;
            }
            let to = e.to.as_ref().filter(|p| there(p));
            if to.is_none() && (there(&e.from) || binned.contains(&e.from) || e.to.as_ref().is_some_and(|t| binned.contains(t))) {
                continue; // it's back, or it's listed above
            }
            let when = ago(now, e.at);
            out.push((e.at, match to {
                Some(to) => {
                    let sub = if to.parent() == e.from.parent() { f("Renamed {0}, it was {1}", &[&when, &name(&e.from)]) } else { f("Moved {0} from {1} to {2}", &[&when, &folder(&e.from), &folder(to)]) };
                    item(if to.is_dir() { "dir" } else { "file" }, name(to), sub, to.to_string_lossy(), 0)
                }
                None => item("info", name(&e.from), f("Deleted {0} from {1}, not in the {2}", &[&when, &folder(&e.from), if cfg!(windows) { t("Recycle Bin") } else { t("Trash") }]), "", 0),
            }));
        }
        out.sort_by_key(|o| std::cmp::Reverse(o.0));
        out.truncate(max);
        if out.is_empty() {
            let title = if words.is_empty() { "Nothing was moved or deleted yet" } else { "Nothing with that name was moved or deleted" };
            return vec![item("info", t(title), t("Seek notes what moves while it's running, on this PC only"), "", 0)];
        }
        out.into_iter().map(|o| o.1).collect()
    }
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The last folder's name says enough, except right on a drive.
fn folder(p: &Path) -> String {
    let d = p.parent().unwrap_or(p);
    d.file_name().unwrap_or(d.as_os_str()).to_string_lossy().into_owned()
}

fn ago(now: u64, at: u64) -> String {
    crate::clip::ago(Duration::from_secs(now.saturating_sub(at)))
}

fn bin() -> Vec<trash::TrashItem> {
    #[cfg(any(windows, target_os = "linux"))]
    return trash::os_limited::list().unwrap_or_default();
    #[cfg(not(any(windows, target_os = "linux")))]
    vec![]
}

/// Put a deleted file back where it was.
pub fn restore(id: &str) -> Result<(), String> {
    let i = bin().into_iter().find(|b| b.id.to_string_lossy() == id).ok_or("It isn't in the Recycle Bin any more")?;
    let to = i.original_path();
    if there(&to) {
        return Err(f("There's another {0} there now", &[&name(&to)]));
    }
    #[cfg(any(windows, target_os = "linux"))]
    trash::os_limited::restore_all([i]).map_err(|e| e.to_string())?;
    if there(&to) { Ok(()) } else { Err(t("It couldn't be put back").into()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Event::*;

    #[test]
    fn tells_moves_from_saves() {
        let p = |s: &str| PathBuf::from(if cfg!(windows) { s.to_string() } else { s.replace("C:\\", "/c/").replace("D:\\", "/d/").replace('\\', "/") });
        let mut j = Journal::default();
        let go = |j: &mut Journal, b: Vec<Event>, now: u64, there: &[&str]| {
            let there: Vec<PathBuf> = there.iter().map(|s| p(s)).collect();
            j.note(b, now, |x| there.iter().any(|t| t == x))
        };
        let last = |j: &Journal| j.all.last().map(|e| (e.from.clone(), e.to.clone()));
        // dragged to another folder: Windows says gone here, new there
        assert!(go(&mut j, vec![Gone(p(r"C:\a\tax.pdf")), New(p(r"C:\b\tax.pdf"))], 1000, &[r"C:\b\tax.pdf"]));
        assert_eq!(last(&j), Some((p(r"C:\a\tax.pdf"), Some(p(r"C:\b\tax.pdf")))));
        // then renamed: both places it was in lead to the new one
        assert!(go(&mut j, vec![From(p(r"C:\b\tax.pdf")), To(p(r"C:\b\tax 2026.pdf"))], 1100, &[r"C:\b\tax 2026.pdf"]));
        assert!(j.all.len() == 2 && j.all.iter().all(|e| e.to == Some(p(r"C:\b\tax 2026.pdf"))));
        // then deleted
        assert!(go(&mut j, vec![Gone(p(r"C:\b\tax 2026.pdf"))], 1200, &[]));
        assert!(j.all.len() == 3 && last(&j) == Some((p(r"C:\b\tax 2026.pdf"), None)));
        // moved and renamed in one go
        assert!(go(&mut j, vec![From(p(r"C:\a\one.pdf")), To(p(r"C:\b\two.pdf"))], 1250, &[r"C:\b\two.pdf"]));
        assert_eq!(last(&j).unwrap().1, Some(p(r"C:\b\two.pdf")));
        let before = j.all.len();
        // Word saves: the old one becomes a .tmp, the new one takes its name. Browsers rename when a download is done.
        assert!(!go(&mut j, vec![From(p(r"C:\a\cv.docx")), To(p(r"C:\a\D1.tmp")), New(p(r"C:\a\cv.docx")), Gone(p(r"C:\a\D1.tmp"))], 1300, &[r"C:\a\cv.docx"]));
        assert!(!go(&mut j, vec![From(p(r"C:\a\x.zip.crdownload")), To(p(r"C:\a\x.zip"))], 1300, &[r"C:\a\x.zip"]));
        assert!(!go(&mut j, vec![New(p(r"C:\a\sedX1")), From(p(r"C:\a\sedX1")), To(p(r"C:\a\main.rs"))], 1300, &[r"C:\a\main.rs"]));
        assert!(!go(&mut j, vec![Gone(p(r"C:\me\AppData\x.db")), Gone(p(r"C:\p\node_modules\a.js"))], 1300, &[]));
        assert_eq!(j.all.len(), before);
        // to another drive: a copy first, the original goes when it's done
        assert!(!go(&mut j, vec![New(p(r"D:\film.mkv"))], 1400, &[r"D:\film.mkv", r"C:\a\film.mkv"]));
        assert!(go(&mut j, vec![Gone(p(r"C:\a\film.mkv"))], 1700, &[r"D:\film.mkv"]));
        #[cfg(windows)] // elsewhere the folders would have to be there to know their drive
        assert_eq!(last(&j).unwrap().1, Some(p(r"D:\film.mkv")));
        // on the same drive a file of that name from minutes ago is another one
        assert!(!go(&mut j, vec![New(p(r"C:\x\notes.txt"))], 2000, &[r"C:\x\notes.txt"]));
        assert!(go(&mut j, vec![Gone(p(r"C:\y\notes.txt"))], 2300, &[r"C:\x\notes.txt"]));
        assert_eq!(last(&j).unwrap().1, None);
        assert!(!go(&mut j, vec![Gone(p(r"C:\my-build\deps\a.bin"))], 2340, &[r"C:\my-build\CACHEDIR.TAG"]));
        assert!(!go(&mut j, vec![New(p(r"C:\p\rmetaX"))], 2350, &[r"C:\p\rmetaX"]));
        assert!(!go(&mut j, vec![Gone(p(r"C:\p\rmetaX"))], 2360, &[]), "a temporary file");
        // a whole folder is one thing; a program cleaning up is nothing
        let n = j.all.len();
        assert!(go(&mut j, vec![Gone(p(r"C:\y\Old\1.txt")), Gone(p(r"C:\y\Old\2.txt")), Gone(p(r"C:\y\Old"))], 2400, &[]));
        assert_eq!((j.all.len(), last(&j).unwrap().0), (n + 1, p(r"C:\y\Old")));
        assert!(!go(&mut j, (0..500).map(|i| Gone(p(&format!(r"C:\repo\f{i}.txt")))).collect(), 2500, &[]));
        // back where it was: nothing is lost
        assert!(go(&mut j, vec![Gone(p(r"C:\a\back.txt")), New(p(r"C:\b\back.txt"))], 2600, &[r"C:\b\back.txt"]));
        go(&mut j, vec![Gone(p(r"C:\b\back.txt")), New(p(r"C:\a\back.txt"))], 2700, &[r"C:\a\back.txt"]);
        assert!(!j.all.iter().any(|e| e.from == p(r"C:\a\back.txt")));
    }

    /// Deletes a file of its own and gets it back, through the real Recycle Bin.
    #[test]
    #[cfg(windows)]
    fn back_from_the_bin() {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("seek-lost-{}", std::process::id()));
        let dir = PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("lost {}.txt", std::process::id()));
        std::fs::write(&file, "precious").unwrap();
        crate::actions::delete(&file.to_string_lossy(), false).unwrap();
        let l = Lost::default();
        let t = std::time::Instant::now();
        let found = l.items(&format!("LOST {}", std::process::id()), 10);
        println!("{} in the bin, {:?}", bin().len(), t.elapsed());
        assert_eq!((found.len(), found[0].kind.as_str()), (1, "bin"), "{:?}", found[0].title);
        std::fs::write(&file, "another one").unwrap();
        assert!(restore(&found[0].path).is_err(), "never over a file that's there now");
        std::fs::remove_file(&file).unwrap();
        restore(&found[0].path).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "precious");
        assert!(restore(&found[0].path).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
