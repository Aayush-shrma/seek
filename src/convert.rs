//! `/convert`: a file in another format, saved next to it. The work is done by a child process (`seek --convert`), so a
//! broken file can't take Seek down, its RAM is gone when it's done, and it can be stopped.

use crate::lang::{f, t};
use crate::office::{self, tools};
use crate::{files::Files, item, paper, Item};
use serde_json::json;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

type R<T> = Result<T, String>;

const NOTHING: &str = "There is no text in this file";

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Image,
    Pdf,
    Doc,
    Slides,
    Sheet,
    Video,
    Audio,
}

/// Extension, what it's turned into for the rest of this file, and its kind.
const FROM: &[(&str, &str, Kind)] = &[
    ("jpg", "jpg", Kind::Image), ("jpeg", "jpg", Kind::Image), ("jfif", "jpg", Kind::Image), ("png", "png", Kind::Image), ("webp", "webp", Kind::Image),
    ("gif", "gif", Kind::Image), ("bmp", "bmp", Kind::Image), ("tif", "tiff", Kind::Image), ("tiff", "tiff", Kind::Image), ("ico", "ico", Kind::Image),
    ("heic", "heic", Kind::Image), ("heif", "heic", Kind::Image), ("avif", "avif", Kind::Image),
    ("pdf", "pdf", Kind::Pdf),
    ("docx", "docx", Kind::Doc), ("docm", "docm", Kind::Doc), ("doc", "doc", Kind::Doc), ("rtf", "rtf", Kind::Doc), ("odt", "odt", Kind::Doc),
    ("md", "md", Kind::Doc), ("markdown", "md", Kind::Doc), ("txt", "txt", Kind::Doc), ("html", "html", Kind::Doc), ("htm", "html", Kind::Doc),
    ("pptx", "pptx", Kind::Slides), ("pptm", "pptm", Kind::Slides), ("ppsx", "ppsx", Kind::Slides), ("ppt", "ppt", Kind::Slides), ("odp", "odp", Kind::Slides),
    ("xlsx", "xlsx", Kind::Sheet), ("xlsm", "xlsm", Kind::Sheet), ("xls", "xls", Kind::Sheet), ("ods", "ods", Kind::Sheet), ("csv", "csv", Kind::Sheet), ("tsv", "tsv", Kind::Sheet), ("json", "json", Kind::Sheet),
    ("mp4", "mp4", Kind::Video), ("m4v", "m4v", Kind::Video), ("mov", "mov", Kind::Video), ("mkv", "mkv", Kind::Video), ("avi", "avi", Kind::Video), ("webm", "webm", Kind::Video), ("wmv", "wmv", Kind::Video),
    ("mp3", "mp3", Kind::Audio), ("wav", "wav", Kind::Audio), ("flac", "flac", Kind::Audio), ("m4a", "m4a", Kind::Audio), ("ogg", "ogg", Kind::Audio), ("opus", "opus", Kind::Audio), ("aac", "aac", Kind::Audio), ("wma", "wma", Kind::Audio),
];

/// What can be made: extension, name, and other words for it.
const TO: &[(&str, &str, &[&str])] = &[
    ("pdf", "PDF", &[]),
    ("docx", "Word", &["doc"]),
    ("odt", "OpenDocument", &["libreoffice"]),
    ("xlsx", "Excel", &["xls", "spreadsheet"]),
    ("csv", "CSV", &[]),
    ("json", "JSON", &[]),
    ("html", "Web page", &["htm", "website"]),
    ("md", "Markdown", &[]),
    ("txt", "Text", &[]),
    ("jpg", "JPG", &["jpeg", "photo"]),
    ("png", "PNG", &["image", "picture"]),
    ("webp", "WebP", &[]),
    ("gif", "GIF", &[]),
    ("bmp", "BMP", &["bitmap"]),
    ("tiff", "TIFF", &["tif"]),
    ("ico", "Icon", &[]),
    ("mp4", "MP4", &["video"]),
    ("webm", "WebM", &[]),
    ("mp3", "MP3", &["audio", "music", "sound"]),
    ("m4a", "M4A", &["aac"]),
    ("wav", "WAV", &[]),
    ("flac", "FLAC", &[]),
    ("ogg", "OGG", &[]),
];

fn kind(p: &Path) -> Option<(&'static str, Kind)> {
    let ext = p.extension()?.to_str()?;
    FROM.iter().find(|e| e.0.eq_ignore_ascii_case(ext)).map(|e| (e.1, e.2)).filter(|e| !targets(*e).is_empty())
}

/// The extensions that can be converted, for the page.
pub fn known() -> Vec<&'static str> {
    FROM.iter().filter(|e| !targets((e.1, e.2)).is_empty()).map(|e| e.0).collect()
}

/// Every format this kind of file can become on this PC, the likeliest first.
fn targets((from, kind): (&str, Kind)) -> Vec<&'static str> {
    let has = tools();
    let office = has.word || has.libre.is_some();
    let (slides, media) = (has.ppt || has.libre.is_some(), cfg!(windows) || has.ffmpeg.is_some());
    let mut all: Vec<&'static str> = match kind {
        Kind::Image if matches!(from, "heic" | "avif") && !cfg!(windows) => vec![],
        Kind::Image => vec!["jpg", "png", "pdf", "webp", "docx", "txt", "ico", "gif", "tiff", "bmp"],
        Kind::Pdf if cfg!(windows) => vec!["docx", "jpg", "png", "txt", "md", "html"],
        Kind::Pdf => vec!["docx", "txt", "md", "html"],
        Kind::Doc if matches!(from, "doc" | "rtf") && !office => vec![],
        Kind::Doc => vec!["pdf", "docx", "html", "md", "txt", "odt"],
        Kind::Slides if matches!(from, "ppt" | "odp") => vec!["pdf", "jpg", "png"],
        Kind::Slides => vec!["pdf", "jpg", "png", "docx", "md", "html", "txt"],
        Kind::Sheet => vec!["xlsx", "csv", "pdf", "json", "html", "md"],
        Kind::Video | Kind::Audio if !media => vec![],
        Kind::Video => vec!["mp4", "mp3", "gif", "webm", "m4a", "wav", "flac"],
        Kind::Audio => vec!["mp3", "wav", "m4a", "flac", "ogg"],
    };
    all.retain(|to| {
        *to != from
            && match (*to, kind) {
                ("pdf", Kind::Slides) => slides,
                ("jpg" | "png", Kind::Slides) => slides && cfg!(windows),
                ("pdf", Kind::Doc) => office || has.browser.is_some(),
                ("pdf", Kind::Sheet) => (has.excel && from != "json") || has.browser.is_some(),
                ("odt", _) => office,
                ("gif" | "webm", Kind::Video) | ("ogg", _) => has.ffmpeg.is_some(),
                _ => true,
            }
    });
    all
}

/// Formats Word and LibreOffice read themselves.
fn native(from: &str) -> bool {
    matches!(from, "docx" | "docm" | "doc" | "rtf" | "odt")
}

/// One line about what you get.
fn about((from, kind): (&str, Kind), to: &str) -> String {
    let has = tools();
    let layout = |app: bool, name: &str| app.then_some(name).or(has.libre.is_some().then_some("LibreOffice")).map(|n| f("Keeps the layout, with {0}", &[n]));
    let simple = || t("Text, headings and tables, without the exact layout").to_string();
    match (kind, to) {
        (Kind::Pdf, "docx") if has.word => layout(true, "Word").unwrap(),
        (Kind::Doc, "pdf" | "docx" | "odt") if native(from) => layout(has.word, "Word").unwrap_or_else(simple),
        (Kind::Slides, "pdf") => layout(has.ppt, "PowerPoint").unwrap_or_default(),
        (Kind::Sheet, "pdf") if from != "json" && has.excel => layout(true, "Excel").unwrap(),
        (Kind::Pdf | Kind::Slides, "jpg" | "png") => t("Every page as an image, in a folder").into(),
        (Kind::Image, "docx" | "txt") => t("The text in the image").into(),
        (Kind::Pdf | Kind::Doc | Kind::Slides, "txt") => t("Only the text").into(),
        (Kind::Pdf | Kind::Slides, _) => simple(),
        (Kind::Doc, _) if native(from) => simple(),
        (Kind::Doc, "pdf") => t("Ready to print or send").into(),
        (Kind::Sheet, "json") => t("For programs").into(),
        (Kind::Sheet, _) => t("The values, without formulas and colors").into(),
        (Kind::Image, "pdf") => t("One page, as big as the image").into(),
        (_, "jpg") => t("Small, opens everywhere").into(),
        (_, "png") => t("Sharp, keeps see-through parts").into(),
        (_, "webp") => t("For websites, without loss").into(),
        (_, "ico") => t("Up to 256 pixels").into(),
        (Kind::Video, "gif") => t("Moves, without sound").into(),
        (Kind::Video, "mp4") => t("Plays everywhere").into(),
        (Kind::Video, "webm") => t("For websites").into(),
        (Kind::Video, _) => t("Only the sound").into(),
        (_, "mp3" | "m4a" | "ogg") => t("Small, for listening").into(),
        (_, "wav" | "flac") => t("Without loss").into(),
        _ => String::new(),
    }
}

/// "word", ".docx" or "wor" → docx.
fn named(s: &str) -> Option<&'static str> {
    let s = s.trim().trim_start_matches('.').to_lowercase();
    let is = |t: &&(&str, &str, &[&str])| t.0 == s || t.2.contains(&s.as_str()) || t.1.to_lowercase() == s;
    TO.iter().find(is).or_else(|| TO.iter().find(|e| s.len() >= 2 && (e.0.starts_with(&s) || e.1.to_lowercase().starts_with(&s) || t(e.1).to_lowercase().starts_with(&s)))).map(|t| t.0)
}

fn label(to: &str) -> &'static str {
    TO.iter().find(|e| e.0 == to).map_or("", |e| t(e.1))
}

/// "a to" in front of a format, in English and Spanish.
fn after_to(s: &str) -> Option<&str> {
    let s = s.trim_start();
    let (word, rest) = s.split_once(' ').unwrap_or((s, ""));
    ["to", "a", "as", "into", "en", "->"].contains(&word.to_lowercase().as_str()).then_some(rest.trim())
}

// ---------- jobs ----------

enum State {
    /// Never read: closing it is what stops the child.
    Running(#[allow(dead_code)] ChildStdin),
    Done(PathBuf),
    Failed(String),
}

struct Job {
    id: u64,
    src: PathBuf,
    to: &'static str,
    at: std::time::Instant,
    /// Of 1000; 0: not known.
    progress: u64,
    state: State,
}

#[derive(Default)]
pub struct Converter {
    jobs: Mutex<Vec<Job>>,
}

impl Converter {
    /// `done` hears how it ended, unless it was stopped.
    pub fn start(self: &Arc<Self>, src: &Path, to: &str, done: impl FnOnce(R<PathBuf>) + Send + 'static) -> R<()> {
        static ID: AtomicU64 = AtomicU64::new(0);
        let to = kind(src).and_then(|k| targets(k).into_iter().find(|x| *x == to)).ok_or("Seek can't convert that")?;
        if !src.is_file() {
            return Err("The file isn't there any more".into());
        }
        let base = std::env::temp_dir().join("seek-convert");
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.iter().any(|j| j.src == src && matches!(j.state, State::Running(_))) {
            return Ok(());
        }
        if !jobs.iter().any(|j| matches!(j.state, State::Running(_))) {
            let _ = std::fs::remove_dir_all(&base); // what a crash or a stopped one left behind
        }
        let id = ID.fetch_add(1, Relaxed);
        let dir = base.join(format!("{}-{id}", std::process::id()));
        std::fs::create_dir_all(dir.join("out")).map_err(|e| e.to_string())?;
        let mut c = office::command(&std::env::current_exe().map_err(|e| e.to_string())?);
        c.arg("--convert").arg(src).arg(to).arg(&dir).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = c.spawn().map_err(|e| e.to_string())?;
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        jobs.retain(|j| j.src != src);
        jobs.push(Job { id, src: src.into(), to, at: std::time::Instant::now(), progress: 0, state: State::Running(stdin) });
        let old = jobs.len().saturating_sub(20);
        let mut n = 0;
        jobs.retain(|j| matches!(j.state, State::Running(_)) || { n += 1; n > old });
        drop(jobs);
        let (me, src) = (self.clone(), src.to_path_buf());
        std::thread::spawn(move || {
            let mut r = Err(t("The file is damaged, or protected with a password").to_string());
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                match l.split_once(' ') {
                    Some(("p", n)) => me.edit(id, |j| j.progress = n.parse().unwrap_or(0)),
                    Some(("error", e)) => r = Err(t(e).to_string()),
                    _ if l == "ok" => r = Ok(()),
                    _ => {}
                }
            }
            let _ = child.wait();
            // stopped while it was being read: then nothing is saved
            let wanted = me.jobs.lock().unwrap().iter().any(|j| j.id == id);
            let r = r.and_then(|_| if wanted { place(&dir.join("out"), &src, to) } else { Err(String::new()) });
            let _ = std::fs::remove_dir_all(&dir);
            if wanted {
                me.edit(id, |j| j.state = match &r { Ok(p) => State::Done(p.clone()), Err(e) => State::Failed(e.clone()) });
                done(r);
            }
        });
        Ok(())
    }

    fn edit(&self, id: u64, f: impl FnOnce(&mut Job)) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            f(j);
        }
    }

    /// Forgetting the job closes the child's stdin, which tells it to stop.
    pub fn stop(&self, src: &Path) {
        self.jobs.lock().unwrap().retain(|j| j.src != src);
    }

    pub fn items(&self, rest: &str, files: &Files, max: usize) -> Vec<Item> {
        if let Some((p, tail)) = path_in(rest) {
            return self.file(&p, tail);
        }
        let row = |p: &Path, group: &str| {
            let sub = p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            Item { group: group.into(), data: self.data(p, ""), ..item("source", name(p), sub, p.to_string_lossy(), 0) }
        };
        if rest.is_empty() {
            let running: Vec<PathBuf> = self.jobs.lock().unwrap().iter().rev().filter(|j| matches!(j.state, State::Running(_))).map(|j| j.src.clone()).collect();
            let mut out: Vec<Item> = running.iter().map(|p| row(p, "Converting")).collect();
            out.extend(newest(max.min(12)).iter().filter(|p| !running.contains(p)).map(|p| row(p, "Newest files")));
            if out.is_empty() {
                out.push(item("info", t("Which file?"), t("Type its name, like: report to word"), "", 0));
            }
            return out;
        }
        // "report to word": the last "to" that has a format behind it
        let found = rest.match_indices(' ').rev().find_map(|(i, _)| Some((rest[..i].trim(), named(after_to(&rest[i..])?)?)));
        let (q, to) = found.map_or((rest, None), |(q, to)| (q, Some(to)));
        let mut out: Vec<Item> = vec![];
        for h in files.search(q, 300).into_iter().filter(|h| !h.dir) {
            let Some(k) = kind(&h.path) else { continue };
            match to {
                None => out.push(row(&h.path, "")),
                Some(to) if targets(k).contains(&to) => out.push(Item { data: self.data(&h.path, to), ..item("convert", name(&h.path), f("To {0}, next to the original", &[label(to)]), format!("{to}|{}", h.path.display()), 0) }),
                _ => {}
            }
            if out.len() == max {
                break;
            }
        }
        if out.is_empty() {
            out.push(item("info", t("No matches"), t("Images, PDFs, documents, spreadsheets, sound and video can be converted"), "", 0));
        }
        out
    }

    /// What the page draws: the file, what it becomes, and how far that is.
    fn data(&self, p: &Path, to: &str) -> serde_json::Value {
        let jobs = self.jobs.lock().unwrap();
        let job = jobs.iter().find(|j| j.src == p);
        let (state, to, more) = match job.map(|j| (&j.state, j.to)) {
            Some((State::Running(_), to)) => ("run", to, String::new()),
            Some((State::Done(out), x)) if out.exists() && (to.is_empty() || to == x) => ("done", x, name(out)),
            Some((State::Failed(why), x)) if to == x => ("fail", x, why.clone()),
            _ => ("", to, String::new()),
        };
        let ext = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        json!({ "convert": { "path": p.to_string_lossy(), "name": name(p), "from": ext, "to": to, "size": p.metadata().map(|m| m.len()).unwrap_or(0), "state": state, "more": more, "secs": job.map_or(0, |j| j.at.elapsed().as_secs()), "progress": job.map_or(0, |j| j.progress) } })
    }

    /// One file: how its conversion is going, and what else it can become.
    fn file(&self, p: &Path, tail: &str) -> Vec<Item> {
        let path = p.to_string_lossy();
        let Some(k) = kind(p) else {
            return vec![item("info", t("Seek can't convert this kind of file"), name(p), "", 0)];
        };
        let data = self.data(p, "");
        let mut out = vec![];
        if data["convert"]["state"] == "run" {
            return vec![Item { data, ..item("stop", t("Stop"), t("You can close the bar: Seek tells you when it's ready"), path, 0) }];
        }
        let ended = self.jobs.lock().unwrap().iter().find(|j| j.src == p).and_then(|j| match &j.state {
            State::Done(o) => Some((j.to, Ok(o.clone()))),
            State::Failed(e) => Some((j.to, Err(e.clone()))),
            State::Running(_) => None,
        });
        match ended {
            Some((_, Ok(o))) if o.exists() => {
                let sub = o.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                out.push(Item { group: "Ready".into(), data, ..item(if o.is_dir() { "dir" } else { "file" }, name(&o), sub, o.to_string_lossy(), 0) });
            }
            Some((to, Err(e))) if targets(k).contains(&to) => out.push(Item { group: "It couldn't be converted".into(), data: self.data(p, to), ..item("convert", f("Try {0} again", &[label(to)]), e, format!("{to}|{path}"), 0) }),
            _ => {}
        }
        // "… to w" narrows the list
        let want = after_to(tail).unwrap_or(tail.trim()).to_lowercase();
        let fits = |to: &str| want.is_empty() || to.starts_with(&want) || label(to).to_lowercase().starts_with(&want) || named(&want) == Some(to);
        let tried = out.iter().find(|i| i.kind == "convert").map(|i| i.path.clone());
        for to in targets(k).into_iter().filter(|to| fits(to) && tried != Some(format!("{to}|{path}"))) {
            let mut data = self.data(p, to);
            data["convert"]["to"] = to.into();
            data["convert"]["state"] = "".into();
            out.push(Item { group: "Convert to".into(), data, ..item("convert", label(to), about(k, to), format!("{to}|{path}"), 0) });
        }
        if out.is_empty() {
            out.push(item("info", t("It can't become that"), t("Delete the last word to see what it can"), "", 0));
        }
        out
    }
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The file at the start of `s`, and what's typed after it.
fn path_in(s: &str) -> Option<(PathBuf, &str)> {
    if !Path::new(s).is_absolute() {
        return None;
    }
    let ends = std::iter::once(s.len()).chain(s.rmatch_indices(' ').map(|m| m.0));
    ends.map(|e| (PathBuf::from(s[..e].trim_end()), &s[e..])).find(|(p, _)| p.is_file())
}

/// The newest files where people keep them.
fn newest(max: usize) -> Vec<PathBuf> {
    let dirs = [dirs::download_dir(), dirs::desktop_dir(), dirs::document_dir(), dirs::picture_dir()];
    let mut all: Vec<_> = dirs.into_iter().flatten().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().filter_map(|e| {
        let p = e.path();
        kind(&p).filter(|_| !name(&p).starts_with("~$"))?;
        let m = e.metadata().ok().filter(|m| m.is_file())?;
        Some((m.modified().ok()?, p))
    }).collect();
    all.sort_by(|a, b| b.cmp(a));
    all.truncate(max);
    all.into_iter().map(|a| a.1).collect()
}

/// Move what was made next to the original, under a name that is still free. Several files get a folder.
fn place(made: &Path, src: &Path, ext: &str) -> R<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(made).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).collect();
    all.sort();
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    // a folder Seek may not write to, like a program's: then into Downloads
    let places = [src.parent().map(Path::to_path_buf), dirs::download_dir()];
    let mut why = String::new();
    for dir in places.into_iter().flatten() {
        let named = |n: u32| if n == 1 { stem.clone() } else { format!("{stem} ({n})") };
        let go = || -> std::io::Result<PathBuf> {
            for n in 1.. {
                // creating it is the only sure way to know that the name is free
                let (to, r) = if let [one] = &all[..] {
                    let to = dir.join(format!("{}.{ext}", named(n)));
                    let r = std::fs::OpenOptions::new().write(true).create_new(true).open(&to).and_then(|_| {
                        // a copy gets the rights of its new folder, a moved file would keep those of the old one
                        std::fs::copy(one, &to).inspect_err(|_| { let _ = std::fs::remove_file(&to); }).map(|_| ())
                    });
                    (to, r)
                } else {
                    let to = dir.join(named(n));
                    let r = std::fs::create_dir(&to).and_then(|_| {
                        let copy = || all.iter().try_for_each(|p| std::fs::copy(p, to.join(format!("{stem} {}", name(p)))).map(|_| ()));
                        copy().inspect_err(|_| { let _ = std::fs::remove_dir_all(&to); })
                    });
                    (to, r)
                };
                match r {
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    r => return r.map(|_| to),
                }
            }
            unreachable!()
        };
        match go() {
            Ok(p) => return Ok(p),
            Err(e) => why = e.to_string(),
        }
    }
    Err(why)
}

/// A notification when the bar isn't open. A click on it opens the file.
pub fn notify(src: &Path, r: &R<PathBuf>) {
    let (title, text) = match r {
        Ok(p) => (name(p), f("Converted from {0}", &[&name(src)])),
        Err(e) => (f("{0} couldn't be converted", &[&name(src)]), e.clone()),
    };
    #[cfg(windows)]
    {
        let open = r.as_ref().map(|p| format!(r#" activationType="protocol" launch="{}""#, paper::safe(&office::file_url(p)))).unwrap_or_default();
        crate::timer::toast(&format!(r#"<toast{open}><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual></toast>"#, paper::safe(&title), paper::safe(&text)));
    }
    #[cfg(not(windows))]
    let _ = std::process::Command::new("notify-send").args(["-a", "Seek", &title, &text]).spawn();
}

// ---------- the child process ----------

static STOP: AtomicBool = AtomicBool::new(false);

pub fn stopped() -> bool {
    STOP.load(Relaxed)
}

fn progress(part: f64) {
    println!("p {}", (part * 1000.0).clamp(1.0, 1000.0) as u32);
}

/// `seek --convert <file> <format> <folder>`: the result goes into the folder's `out`.
pub fn child(src: &str, to: &str, dir: &str) {
    std::thread::spawn(|| {
        // closed: Seek doesn't want it any more, or is gone itself
        let _ = std::io::stdin().read(&mut [0]);
        STOP.store(true, Relaxed);
        // time for ffmpeg and the browser to be ended; Office finishes and closes by itself
        std::thread::sleep(std::time::Duration::from_secs(300));
        std::process::exit(1);
    });
    let src = Path::new(src);
    let r = kind(src).ok_or_else(|| "Seek can't convert this kind of file".to_string()).and_then(|k| make(src, k, to, Path::new(dir)));
    match r {
        _ if stopped() => { let _ = std::fs::remove_dir_all(dir); }
        Ok(()) => println!("ok"),
        Err(e) => println!("error {}", e.trim().lines().next().unwrap_or_default()),
    }
}

fn make(src: &Path, (from, kind): (&str, Kind), to: &str, dir: &Path) -> R<()> {
    let out = dir.join("out").join(format!("1.{to}"));
    let title = src.file_stem().unwrap_or_default().to_string_lossy();
    let has = tools();
    let text = |s: &str| if s.trim().is_empty() { Err(NOTHING.to_string()) } else if to == "txt" { std::fs::write(&out, s).map_err(|e| e.to_string()) } else { paper::write(&paper::lines(s), &title, to, &out) };
    // HTML of Seek's own: nothing in it runs or loads from the internet, pictures come from the file's folder
    let print = |body: &str| {
        let page = dir.join("page.html");
        let base = src.parent().map(|d| paper::safe(&office::file_url(&d.join("x")))).unwrap_or_default();
        let head = format!("<base href=\"{}\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src file: data:; style-src 'unsafe-inline'\">\n", base.trim_end_matches('x'));
        std::fs::write(&page, paper::page(&title, body, &head)).map_err(|e| e.to_string())?;
        office::print(&page, &out, dir)
    };
    let office = |from: &Path, to: &str, out: &Path| if has.word { office::microsoft("Word", from, to, out) } else { office::libre(from, to, out, dir) };
    match (kind, to) {
        (Kind::Image, "docx" | "txt") => text(&crate::content::ocr_image(&src.to_string_lossy())),
        (Kind::Image, _) => image_to(src, to, &out),
        _ if src.metadata().is_ok_and(|m| m.len() == 0) => Err("This file is empty".into()),
        (Kind::Pdf, "png" | "jpg") => pages(src, to, &dir.join("out"), 1.0),
        (Kind::Pdf, _) => {
            let plain = crate::content::pdf_all(&src.to_string_lossy());
            if plain.trim().is_empty() {
                return text(&scanned(src, dir)?);
            }
            // Word knows what belongs together: words, headings, tables
            let docx = if to == "docx" { out.clone() } else { dir.join("read.docx") };
            // a copy: Word asks, unseen, whether to open a file again that it was closed by force with
            let copy = dir.join("read.pdf");
            if has.word && std::fs::copy(src, &copy).is_ok() && office(&copy, "docx", &docx).is_ok() {
                if to == "docx" {
                    return Ok(());
                }
                let blocks = paper::read(&docx, "docx")?;
                // unless Word took much of it for a picture
                if paper::size(&blocks) * 10 > paper::size(&paper::lines(&plain)) * 7 {
                    return paper::write(&blocks, &title, to, &out);
                }
            }
            text(&plain)
        }
        (Kind::Doc, "pdf") if from == "html" => office::print(src, &out, dir),
        (Kind::Doc, "pdf") if from == "md" => print(&paper::markdown(&paper::text_of(src)?)),
        (Kind::Doc, "html") if from == "md" => std::fs::write(&out, paper::page(&title, &paper::markdown(&paper::text_of(src)?), "")).map_err(|e| e.to_string()),
        (Kind::Doc, _) => {
            if native(from) && matches!(to, "pdf" | "docx" | "odt") && (has.word || has.libre.is_some()) {
                let r = office(src, to, &out);
                if r.is_ok() || matches!(from, "doc" | "rtf") || to == "odt" {
                    return r;
                }
            }
            // the old formats are read by Office first
            let docx = dir.join("read.docx");
            let blocks = if matches!(from, "doc" | "rtf") {
                office(src, "docx", &docx)?;
                paper::read(&docx, "docx")?
            } else {
                paper::read(src, from)?
            };
            if blocks.is_empty() {
                return Err(NOTHING.into());
            }
            match to {
                "pdf" => print(&paper::html(&blocks)),
                "odt" => {
                    paper::write(&blocks, &title, "docx", &docx)?;
                    office(&docx, to, &out)
                }
                _ => paper::write(&blocks, &title, to, &out),
            }
        }
        (Kind::Slides, "pdf" | "png" | "jpg") => {
            let pdf = if to == "pdf" { out } else { dir.join("slides.pdf") };
            if has.ppt { office::microsoft("PowerPoint", src, "pdf", &pdf)? } else { office::libre(src, "pdf", &pdf, dir)? }
            if to == "pdf" { Ok(()) } else { pages(&pdf, to, &dir.join("out"), 1.0) }
        }
        (Kind::Slides, _) => {
            let blocks = paper::read(src, from)?;
            if blocks.is_empty() { Err(NOTHING.into()) } else { paper::write(&blocks, &title, to, &out) }
        }
        (Kind::Sheet, _) => {
            if to == "pdf" && has.excel && from != "json" && office::microsoft("Excel", src, to, &out).is_ok() {
                return Ok(());
            }
            let sheets = paper::sheets(src, from)?;
            match to {
                "pdf" => print(&paper::html(&paper::tables(&sheets))),
                "xlsx" => paper::xlsx(&sheets, &out),
                "json" => std::fs::write(&out, paper::to_json(&sheets)).map_err(|e| e.to_string()),
                "csv" => sheets.iter().enumerate().try_for_each(|(i, (name, rows))| {
                    // one file for each sheet
                    let name: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
                    std::fs::write(dir.join("out").join(format!("{}.csv", format!("{:02} {name}", i + 1).trim())), paper::to_csv(rows)).map_err(|e| e.to_string())
                }),
                _ => paper::write(&paper::tables(&sheets), &title, to, &out),
            }
        }
        (Kind::Video | Kind::Audio, _) => match &has.ffmpeg {
            Some(exe) => ffmpeg(exe, src, to, &out),
            None => media(src, to, &out),
        },
    }
}

/// The text of a PDF that is only pictures of its pages.
fn scanned(src: &Path, dir: &Path) -> R<String> {
    if !cfg!(windows) {
        return Ok(String::new());
    }
    let scans = dir.join("scans");
    std::fs::create_dir_all(&scans).map_err(|e| e.to_string())?;
    pages(src, "png", &scans, 0.4)?;
    let mut all: Vec<PathBuf> = std::fs::read_dir(&scans).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).collect();
    all.sort();
    Ok(all.iter().enumerate().take_while(|_| !stopped()).map(|(i, p)| {
        let text = crate::content::ocr_image(&p.to_string_lossy());
        progress(0.4 + 0.55 * (i + 1) as f64 / all.len() as f64);
        text
    }).collect::<Vec<_>>().join("\n\n"))
}

// ---------- images ----------

type Picture = (image::DynamicImage, Option<Vec<u8>>);

/// The right way up, with its color profile.
fn load(p: &Path) -> image::ImageResult<Picture> {
    use image::{DynamicImage, ImageDecoder, ImageReader};
    let mut d = ImageReader::open(p)?.with_guessed_format()?.into_decoder()?;
    let (turn, icc) = (d.orientation()?, d.icc_profile()?);
    let mut i = DynamicImage::from_decoder(d)?;
    i.apply_orientation(turn);
    Ok((i, icc))
}

/// What Windows can read: HEIC and AVIF, if their extension from the Store is there.
#[cfg(windows)]
fn load_windows(p: &Path) -> windows::core::Result<image::DynamicImage> {
    use windows::Graphics::Imaging::*;
    use windows::Storage::{FileAccessMode, StorageFile};
    let file = StorageFile::GetFileFromPathAsync(&p.as_os_str().into())?.join()?;
    let dec = BitmapDecoder::CreateAsync(&file.OpenAsync(FileAccessMode::Read)?.join()?)?.join()?;
    let (w, h) = (dec.OrientedPixelWidth()?, dec.OrientedPixelHeight()?);
    let px = dec.GetPixelDataTransformedAsync(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Straight, &BitmapTransform::new()?, ExifOrientationMode::RespectExifOrientation, ColorManagementMode::ColorManageToSRgb)?.join()?.DetachPixelData()?.to_vec();
    image::RgbaImage::from_raw(w, h, px).map(Into::into).ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))
}

/// See-through parts become white.
fn on_white(i: image::DynamicImage) -> image::RgbImage {
    if !i.color().has_alpha() {
        return i.into_rgb8();
    }
    let i = i.into_rgba8();
    image::RgbImage::from_fn(i.width(), i.height(), |x, y| {
        let [r, g, b, a] = i.get_pixel(x, y).0;
        image::Rgb([r, g, b].map(|c| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8))
    })
}

fn image_to(src: &Path, to: &str, out: &Path) -> R<()> {
    use image::{codecs, ImageEncoder, ImageFormat};
    let got = load(src);
    #[cfg(windows)]
    let got = got.or_else(|e| load_windows(src).map(|i| (i, None)).map_err(|_| e));
    let (i, icc) = got.map_err(|_| "The image is damaged, or Windows needs an extension from the Store to open it")?;
    let jpg = |i: image::RgbImage, icc: Option<Vec<u8>>| -> image::ImageResult<Vec<u8>> {
        let mut b = vec![];
        let mut e = codecs::jpeg::JpegEncoder::new_with_quality(&mut b, 92);
        icc.map(|p| e.set_icc_profile(p));
        e.encode_image(&i)?;
        Ok(b)
    };
    let go = || -> image::ImageResult<()> {
        match to {
            "jpg" => std::fs::write(out, jpg(on_white(i), icc)?)?,
            "pdf" => {
                let i = on_white(i);
                let (w, h) = i.dimensions();
                std::fs::write(out, picture_pdf(&jpg(i, icc)?, w, h))?;
            }
            "ico" => if i.width().max(i.height()) > 256 { i.thumbnail(256, 256) } else { i }.into_rgba8().save_with_format(out, ImageFormat::Ico)?,
            "webp" => i.into_rgba8().save_with_format(out, ImageFormat::WebP)?,
            "gif" => i.into_rgba8().save_with_format(out, ImageFormat::Gif)?,
            "bmp" => on_white(i).save_with_format(out, ImageFormat::Bmp)?,
            "tiff" => i.save_with_format(out, ImageFormat::Tiff)?,
            _ => {
                let mut e = codecs::png::PngEncoder::new(std::io::BufWriter::new(std::fs::File::create(out)?));
                icc.map(|p| e.set_icc_profile(p));
                i.write_with_encoder(e)?;
            }
        }
        Ok(())
    };
    go().map_err(|e| e.to_string())
}

/// A PDF of one page that is the JPEG `b`, as long as a sheet of A4.
fn picture_pdf(b: &[u8], w: u32, h: u32) -> Vec<u8> {
    let scale = 842.0 / w.max(h) as f64;
    let (pw, ph) = (w as f64 * scale, h as f64 * scale);
    let draw = format!("q {pw:.2} 0 0 {ph:.2} 0 0 cm /I Do Q");
    let parts: [(String, &[u8]); 5] = [
        ("<</Type/Catalog/Pages 2 0 R>>".into(), b""),
        ("<</Type/Pages/Kids[3 0 R]/Count 1>>".into(), b""),
        (format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {pw:.2} {ph:.2}]/Resources<</XObject<</I 5 0 R>>>>/Contents 4 0 R>>"), b""),
        (format!("<</Length {}>>", draw.len()), draw.as_bytes()),
        (format!("<</Type/XObject/Subtype/Image/Width {w}/Height {h}/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/DCTDecode/Length {}>>", b.len()), b),
    ];
    let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut at = String::new();
    for (i, (about, data)) in parts.iter().enumerate() {
        at += &format!("{:010} 00000 n \n", out.len());
        out.extend(format!("{} 0 obj\n{about}\n", i + 1).bytes());
        if !data.is_empty() {
            out.extend([b"stream\n", *data, b"\nendstream\n"].concat());
        }
        out.extend(b"endobj\n");
    }
    let end = out.len();
    out.extend(format!("xref\n0 6\n0000000000 65535 f \n{at}trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n{end}\n%%EOF\n").bytes());
    out
}

/// Every page of a PDF as an image, sharp enough to read and print. `part`: how much of the whole job this is.
#[cfg(windows)]
fn pages(src: &Path, to: &str, into: &Path, part: f64) -> R<()> {
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Graphics::Imaging::BitmapEncoder;
    use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
    use windows::Storage::StorageFile;
    let go = || -> windows::core::Result<()> {
        let doc = PdfDocument::LoadFromFileAsync(&StorageFile::GetFileFromPathAsync(&src.as_os_str().into())?.join()?)?.join()?;
        let n = doc.PageCount()?;
        let digits = n.to_string().len();
        for i in 0..n {
            if stopped() {
                return Ok(());
            }
            let page = doc.GetPage(i)?;
            let how = PdfPageRenderOptions::new()?;
            // sizes are in 1/96 inch: 200 dots an inch, a poster not over 6000
            let size = page.Size()?;
            let scale = (200.0 / 96.0f32).min(6000.0 / size.Width.max(size.Height).max(1.0));
            how.SetDestinationWidth(((size.Width * scale) as u32).max(1))?;
            if to == "jpg" {
                how.SetBitmapEncoderId(BitmapEncoder::JpegEncoderId()?)?;
            }
            let mem = InMemoryRandomAccessStream::new()?;
            page.RenderWithOptionsToStreamAsync(&mem, &how)?.join()?;
            let len = mem.Size()? as u32;
            let r = DataReader::CreateDataReader(&mem.GetInputStreamAt(0)?)?;
            r.LoadAsync(len)?.join()?;
            let mut b = vec![0; len as usize];
            r.ReadBytes(&mut b)?;
            std::fs::write(into.join(format!("{:0digits$}.{to}", i + 1)), b).map_err(|e| windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e.to_string()))?;
            progress(part * (i + 1) as f64 / n as f64);
        }
        Ok(())
    };
    go().map_err(|e| if e.code() == windows::Win32::Foundation::E_FAIL { e.message() } else { "The file is damaged, or protected with a password".into() })
}

#[cfg(not(windows))]
fn pages(_: &Path, _: &str, _: &Path, _: f64) -> R<()> {
    Err("Seek can't convert that".into())
}

// ---------- sound and video ----------

fn ffmpeg(exe: &Path, src: &Path, to: &str, out: &Path) -> R<()> {
    let mut c = office::command(exe);
    // a playlist dressed up as a video must not fetch anything
    c.args(["-hide_banner", "-nostdin", "-nostats", "-progress", "pipe:2", "-protocol_whitelist", "file", "-i"]).arg(src);
    c.args(match to {
        "mp4" => &["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-pix_fmt", "yuv420p", "-movflags", "+faststart"][..],
        "webm" => &["-deadline", "realtime", "-cpu-used", "5", "-crf", "32", "-b:v", "0"],
        "gif" => &["-an", "-vf", "fps=12,scale='min(640,iw)':-2:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse"],
        "mp3" => &["-vn", "-q:a", "2"],
        "m4a" => &["-vn", "-b:a", "192k"],
        "ogg" => &["-vn", "-q:a", "5"],
        _ => &["-vn"],
    });
    let mut child = c.arg(out).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let err = child.stderr.take().unwrap();
    let silent = Arc::new(AtomicBool::new(false));
    let heard = silent.clone();
    let reader = std::thread::spawn(move || {
        let mut long = 0.0;
        let secs = |s: &str| s.trim().split(':').try_fold(0.0, |n, x| Some(n * 60.0 + x.parse::<f64>().ok()?));
        for l in BufReader::new(err).split(b'\n').map_while(Result::ok) {
            let l = String::from_utf8_lossy(&l);
            if let Some(d) = l.trim().strip_prefix("Duration: ").and_then(|d| secs(d.split(',').next()?)) {
                long = d;
            } else if let Some(n) = l.strip_prefix("out_time=").and_then(secs).filter(|_| long > 0.0) {
                progress(n / long);
            } else if l.contains("does not contain any stream") {
                heard.store(true, Relaxed);
            }
        }
    });
    let r = office::wait(child, None);
    let _ = reader.join();
    if silent.load(Relaxed) { Err("There is no sound in this video".into()) } else { r }
}

/// With what Windows has itself.
#[cfg(windows)]
fn media(src: &Path, to: &str, out: &Path) -> R<()> {
    use windows::Media::MediaProperties::{AudioEncodingQuality, MediaEncodingProfile, VideoEncodingQuality};
    use windows::Media::Transcoding::MediaTranscoder;
    use windows::Storage::StorageFile;
    let go = || -> windows::core::Result<bool> {
        let from = StorageFile::GetFileFromPathAsync(&src.as_os_str().into())?.join()?;
        let dest = StorageFile::GetFileFromPathAsync(&out.as_os_str().into())?.join()?;
        let high = AudioEncodingQuality::High;
        let profile = match to {
            "mp4" => {
                // as big as the original, with the quality for that size
                let was = MediaEncodingProfile::CreateFromFileAsync(&from)?.join()?.Video()?;
                let (w, h) = (was.Width()? & !1, was.Height()? & !1);
                let p = MediaEncodingProfile::CreateMp4(match w.min(h) {
                    0..=480 => VideoEncodingQuality::Vga,
                    481..=720 => VideoEncodingQuality::HD720p,
                    721..=1080 => VideoEncodingQuality::HD1080p,
                    _ => VideoEncodingQuality::Uhd2160p,
                })?;
                p.Video()?.SetWidth(w)?;
                p.Video()?.SetHeight(h)?;
                p
            }
            "m4a" => MediaEncodingProfile::CreateM4a(high)?,
            "wav" => MediaEncodingProfile::CreateWav(high)?,
            "flac" => MediaEncodingProfile::CreateFlac(high)?,
            _ => MediaEncodingProfile::CreateMp3(high)?,
        };
        let ready = MediaTranscoder::new()?.PrepareFileTranscodeAsync(&from, &dest, &profile)?.join()?;
        if !ready.CanTranscode()? {
            return Ok(false);
        }
        let run = ready.TranscodeAsync()?;
        run.SetProgress(&windows::Foundation::AsyncActionProgressHandler::new(|_, p| {
            progress(p / 100.0);
            if stopped() {
                std::process::exit(1);
            }
            Ok(())
        }))?;
        run.join()?;
        Ok(true)
    };
    // it only writes into a file that's there
    std::fs::write(out, b"").map_err(|e| e.to_string())?;
    match go() {
        Ok(true) => Ok(()),
        Ok(false) => Err("Windows can't read this kind of video or sound. With ffmpeg installed, Seek can".into()),
        Err(e) => Err(e.message()),
    }
}

#[cfg(not(windows))]
fn media(_: &Path, _: &str, _: &Path) -> R<()> {
    Err("It needs ffmpeg".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_what_is_typed() {
        for (s, to) in [("word", "docx"), (".PDF", "pdf"), ("wor", "docx"), ("jpeg", "jpg"), ("xls", "xlsx"), ("text", "txt"), ("Markdown", "md")] {
            assert_eq!(named(s), Some(to), "{s}");
        }
        assert_eq!((named("p"), named(""), named("zip")), (None, None, None));
        assert_eq!((after_to(" to word"), after_to(" TO"), after_to(" tomato")), (Some("word"), Some(""), None));
        for (ext, from, k) in FROM {
            assert!(!targets((from, *k)).contains(from), "{ext}");
            assert!(targets((from, *k)).iter().all(|t| TO.iter().any(|x| x.0 == *t)), "{ext}");
        }
    }

    #[test]
    fn never_overwrites() {
        let d = std::env::temp_dir().join(format!("seek-place-{}", std::process::id()));
        let out = d.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let src = d.join("a b.md");
        std::fs::write(&src, "x").unwrap();
        assert_eq!(path_in(&format!("{} to wo", src.display())), Some((src.clone(), " to wo")));
        std::fs::write(d.join("a b.txt"), "mine").unwrap();
        std::fs::write(out.join("1.txt"), "new").unwrap();
        assert_eq!(place(&out, &src, "txt").unwrap(), d.join("a b (2).txt"));
        assert_eq!(std::fs::read_to_string(d.join("a b.txt")).unwrap(), "mine");
        std::fs::write(out.join("2.txt"), "new").unwrap();
        assert_eq!(place(&out, &src, "txt").unwrap(), d.join("a b"));
        assert_eq!(place(&out, &src, "txt").unwrap(), d.join("a b (2)"));
        assert!(d.join("a b").join("a b 2.txt").is_file());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn images_change() {
        let d = std::env::temp_dir().join(format!("seek-images-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut i = image::RgbaImage::from_pixel(600, 300, image::Rgba([200, 30, 30, 255]));
        i.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let src = d.join("a.png");
        i.save(&src).unwrap();
        for to in ["jpg", "webp", "gif", "bmp", "tiff", "ico"] {
            let out = d.join(format!("b.{to}"));
            image_to(&src, to, &out).unwrap();
            let back = load(&out).unwrap().0;
            assert_eq!((back.width(), back.height()), if to == "ico" { (256, 128) } else { (600, 300) }, "{to}");
            image_to(&out, "png", &d.join("c.png")).unwrap();
        }
        assert!(load(&d.join("b.bmp")).unwrap().0.into_rgb8().get_pixel(0, 0).0 == [255; 3], "see-through is white, not black");
        image_to(&src, "pdf", &d.join("b.pdf")).unwrap();
        #[cfg(windows)]
        pages(&d.join("b.pdf"), "png", &d, 1.0).unwrap();
        #[cfg(windows)]
        assert!(load(&d.join("1.png")).unwrap().0.width() > 1500);
        std::fs::remove_dir_all(d).unwrap();
    }
}
