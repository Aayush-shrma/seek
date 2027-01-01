//! `/clip`: what was copied lately. Kept in memory only, so it's gone when Seek quits and never touches the disk.

use crate::lang::{f, t};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX: usize = 200;
const MAX_BYTES: usize = 4 << 20;

struct Clip {
    id: u64,
    text: String,
    at: Instant,
}

#[derive(Default)]
pub struct Clips {
    /// Newest first.
    list: Mutex<Vec<Clip>>,
    on: AtomicBool,
}

impl Clips {
    pub fn is_on(&self) -> bool {
        self.on.load(Relaxed)
    }
    /// Turning it off also forgets everything.
    pub fn set_on(&self, on: bool) {
        self.on.store(on, Relaxed);
        if !on {
            self.clear();
        }
    }
    pub fn clear(&self) {
        self.list.lock().unwrap().clear();
    }

    fn add(&self, text: String) {
        if text.trim().is_empty() || text.len() > MAX_BYTES / 4 {
            return;
        }
        let mut l = self.list.lock().unwrap();
        static NEXT: AtomicU64 = AtomicU64::new(1); // never reused, so an outdated list can't act on another clip
        let id = NEXT.fetch_add(1, Relaxed);
        l.retain(|c| c.text != text); // copied again: move it to the top
        l.insert(0, Clip { id, text, at: Instant::now() });
        l.truncate(MAX);
        while l.iter().map(|c| c.text.len()).sum::<usize>() > MAX_BYTES {
            l.pop();
        }
    }

    /// (id, first line, details, its beginning) of the entries containing every word of `q`, newest first.
    pub fn search(&self, q: &str, limit: usize) -> Vec<(u64, String, String, String)> {
        let terms: Vec<String> = q.to_lowercase().split_whitespace().map(String::from).collect();
        let l = self.list.lock().unwrap();
        let hits = l.iter().filter(|c| {
            let t = if terms.is_empty() { String::new() } else { c.text.to_lowercase() };
            terms.iter().all(|w| t.contains(w))
        });
        hits.take(limit)
            .map(|c| {
                let lines = c.text.trim().lines().count();
                let first: String = c.text.trim().lines().next().unwrap_or("").chars().take(200).collect();
                let chars = c.text.chars().count();
                let size = if lines > 1 { f("{0} lines · ", &[&lines.to_string()]) } else { String::new() };
                let chars = if chars == 1 { t("1 character").to_string() } else { f("{0} characters", &[&chars.to_string()]) };
                (c.id, first, format!("{size}{chars} · {}", ago(c.at.elapsed())), c.text.trim().chars().take(400).collect())
            })
            .collect()
    }
    pub fn get(&self, id: &str) -> Option<String> {
        self.list.lock().unwrap().iter().find(|c| c.id.to_string() == id).map(|c| c.text.clone())
    }
    /// (id, text) of the last thing copied, if that was within `age` and is still on the clipboard: not when a file was copied since.
    pub fn latest(&self, age: Duration) -> Option<(u64, String)> {
        let last = self.list.lock().unwrap().first().filter(|c| c.at.elapsed() < age).map(|c| (c.id, c.text.clone()))?;
        let now = arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok()?;
        (now == last.1).then_some(last)
    }
    pub fn remove(&self, id: &str) {
        self.list.lock().unwrap().retain(|c| c.id.to_string() != id);
    }

    pub fn watch(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            let mut last = version(); // what was copied before Seek started isn't ours to record
            loop {
                std::thread::sleep(Duration::from_millis(400));
                let now = version();
                if !me.is_on() {
                    last = now;
                    continue;
                }
                if now == last && now.is_some() {
                    continue;
                }
                if now.is_some() && private() {
                    last = now;
                    continue;
                }
                match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                    // still the version checked above, not a password copied since
                    Ok(t) if version() == now && me.is_on() => {
                        // without versions the check comes after reading, so a password copied in between isn't missed
                        if now.is_some() || me.list.lock().unwrap().first().is_none_or(|c| c.text != t) && !private() {
                            me.add(t);
                        }
                        last = now;
                    }
                    Err(arboard::Error::ContentNotAvailable) => last = now, // an image or files
                    _ => {} // another app has it open: next round
                }
            }
        });
    }
}

/// Changes whenever the clipboard does. None: this system can't tell, compare the text instead.
fn version() -> Option<u32> {
    #[cfg(windows)]
    return Some(unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() });
    #[cfg(not(windows))]
    None
}

/// Is a picture on the clipboard right now? Windows only: elsewhere asking means fetching it.
pub fn has_image() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::System::DataExchange::{IsClipboardFormatAvailable, RegisterClipboardFormatW};
        // 8: CF_DIB; some programs offer only a PNG
        [8, unsafe { RegisterClipboardFormatW(windows::core::w!("PNG")) }].into_iter().any(|f| unsafe { IsClipboardFormatAvailable(f) }.is_ok()) && !private()
    }
    #[cfg(not(windows))]
    false
}

/// The picture on the clipboard, as a PNG file.
pub fn save_image(to: &std::path::Path) -> Result<(), String> {
    let i = arboard::Clipboard::new().and_then(|mut c| c.get_image()).map_err(|_| t("The image is no longer on the clipboard").to_string())?;
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(to)?), i.width as u32, i.height as u32);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let mut w = e.write_header()?;
        w.write_image_data(&i.bytes)?;
        Ok(w.finish()?) // or a full disk goes unnoticed
    };
    write().map_err(|e| e.to_string())
}

/// Password managers mark what they copy with these formats, so clipboard histories leave it alone.
fn private() -> bool {
    #[cfg(windows)]
    {
        use windows::core::w;
        use windows::Win32::System::DataExchange::{IsClipboardFormatAvailable, RegisterClipboardFormatW};
        [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("CanIncludeInClipboardHistory"), w!("Clipboard Viewer Ignore")]
            .into_iter()
            .any(|f| unsafe { IsClipboardFormatAvailable(RegisterClipboardFormatW(f)) }.is_ok())
    }
    // not known for sure: leave it alone
    #[cfg(not(windows))]
    targets().is_none_or(|(all, hint)| all.contains(&hint))
}

/// The types the clipboard's owner offers, and the one KeePassXC and others add to passwords. Through X11 (XWayland on
/// Wayland), like arboard reads the text. None: no answer.
#[cfg(not(windows))]
fn targets() -> Option<(Vec<u32>, u32)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::{xproto::*, Event};
    let (c, screen) = x11rb::connect(None).ok()?;
    let atom = |n: &str| Some(c.intern_atom(false, n.as_bytes()).ok()?.reply().ok()?.atom);
    let (clipboard, targets, hint) = (atom("CLIPBOARD")?, atom("TARGETS")?, atom("x-kde-passwordManagerHint")?);
    let w = c.generate_id().ok()?;
    c.create_window(0, w, c.setup().roots[screen].root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).ok()?;
    c.convert_selection(w, clipboard, targets, targets, x11rb::CURRENT_TIME).ok()?;
    c.flush().ok()?;
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        match c.poll_for_event().ok()? {
            Some(Event::SelectionNotify(e)) if e.property == x11rb::NONE => return None,
            Some(Event::SelectionNotify(_)) => return Some((c.get_property(false, w, targets, AtomEnum::ANY, 0, 4096).ok()?.reply().ok()?.value32()?.collect(), hint)),
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    None
}

pub fn ago(d: Duration) -> String {
    match d.as_secs() {
        0..=59 => t("just now").into(),
        s @ 60..=3599 => f("{0} min ago", &[&(s / 60).to_string()]),
        s @ 3600..=86399 => f("{0} h ago", &[&(s / 3600).to_string()]),
        s => f("{0} d ago", &[&(s / 86400).to_string()]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Linux, with something on the clipboard: cargo test live_private -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_private() {
        println!("private: {}, text: {:?}", private(), arboard::Clipboard::new().and_then(|mut c| c.get_text()));
    }

    #[test]
    fn history() {
        let c = Clips::default();
        c.set_on(true);
        ["one", "Two words\nmore", "  \n", "one"].into_iter().for_each(|t| c.add(t.into()));
        let all = c.search("", 10);
        assert_eq!(all.iter().map(|h| h.1.as_str()).collect::<Vec<_>>(), ["one", "Two words"], "blank skipped, repeat moved up");
        let two = c.search("MORE two", 10);
        assert_eq!(two[0].2, "2 lines · 14 characters · just now");
        assert_eq!(c.get(&two[0].0.to_string()).unwrap(), "Two words\nmore");
        c.remove(&two[0].0.to_string());
        assert_eq!(c.search("", 10).len(), 1);
        (0..MAX + 50).for_each(|i| c.add(format!("n{i}")));
        assert_eq!(c.search("", 999).len(), MAX);
        (0..9).for_each(|i| c.add(format!("{i}").repeat(MAX_BYTES / 4)));
        assert_eq!(c.search("", 999).len(), 4, "capped by size too");
        c.set_on(false);
        assert!(c.search("", 10).is_empty(), "off forgets everything");
    }
}
