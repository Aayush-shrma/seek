//! Sends the question of a ChatGPT link. The link alone only fills ChatGPT's box, and not even that when an unsent draft
//! is left from before: ChatGPT puts the draft back over it. So Seek finds the tab it opened and does what you'd do there.

const HOME: &str = "https://chatgpt.com/";

/// The question in a ChatGPT address, still encoded. The page renames `q` to `prompt`, then drops it once it's loaded.
fn question(url: &str) -> Option<&str> {
    let (_, params) = url.strip_prefix(HOME)?.split_once('?')?;
    params.split('&').find_map(|p| p.strip_prefix("q=").or(p.strip_prefix("prompt="))).filter(|q| !q.is_empty())
}

/// A new, empty chat rather than an old one.
fn is_new_chat(url: &str) -> bool {
    url.strip_prefix(HOME).is_some_and(|r| r.is_empty() || r.starts_with(['?', '#']))
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Is `text`, typed into the box, there now? ChatGPT turns "- x", "1. x" or "**x**" into formatting, so signs don't count.
fn typed_in(text: &str, shown: &str) -> bool {
    let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let (t, s) = (letters(text), letters(shown));
    text == shown || !s.is_empty() && (t == s || t.trim_start_matches(|c: char| c.is_ascii_digit()) == s)
}

/// Call right after opening `url`. Does nothing for other links.
pub fn send(url: &str) {
    let Some(q) = question(url) else { return };
    let text = words(&url_decode(q));
    if text.is_empty() {
        return;
    }
    #[cfg(windows)]
    std::thread::spawn(move || win::send(&text));
}

/// Undoes `actions::url_encode`.
fn url_decode(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(if b[i] == b'+' { b' ' } else { b[i] }));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(windows)]
mod win {
    use super::{is_new_chat, question, typed_in, words};
    use crate::actions::{modifier_held, press};
    use std::time::{Duration, Instant};
    use windows::core::Result;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    fn value(e: &IUIAutomationElement) -> Result<String> {
        unsafe {
            let v = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)?.CurrentValue()?;
            Ok(String::from_utf16_lossy(&v))
        }
    }

    fn of_type(ui: &IUIAutomation, t: UIA_CONTROLTYPE_ID) -> Result<IUIAutomationCondition> {
        unsafe {
            ui.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(t.0))
        }
    }

    /// Firefox, when it was already in front, can leave the keyboard with an invisible window of its own after opening a link.
    fn leave_hidden_window() {
        unsafe {
            let pid = |w| {
                let mut p = 0;
                GetWindowThreadProcessId(w, Some(&mut p));
                p
            };
            let front = GetForegroundWindow();
            if front.is_invalid() || IsWindowVisible(front).as_bool() {
                return;
            }
            let mut next = GetTopWindow(None);
            while let Ok(w) = next {
                if IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() && GetWindowTextLengthW(w) > 0 && pid(w) == pid(front) {
                    let _ = SetForegroundWindow(w);
                    return;
                }
                next = GetWindow(w, GW_HWNDNEXT);
            }
        }
    }

    /// The ChatGPT page showing in the window in front, and its address.
    fn page(ui: &IUIAutomation) -> Result<Option<(IUIAutomationElement, String)>> {
        unsafe {
            let docs = ui.ElementFromHandle(GetForegroundWindow())?.FindAll(TreeScope_Descendants, &of_type(ui, UIA_DocumentControlTypeId)?)?;
            for i in 0..docs.Length()? {
                let d = docs.GetElement(i)?;
                if d.CurrentIsOffscreen()?.as_bool() {
                    continue; // a tab in the background
                }
                if let Some(url) = value(&d).ok().filter(|u| u.starts_with(super::HOME)) {
                    return Ok(Some((d, url)));
                }
            }
            Ok(None)
        }
    }

    fn type_text(text: &str) {
        let key = |c: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wScan: c, dwFlags: if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE }, ..Default::default() } },
        };
        let all: Vec<INPUT> = text.encode_utf16().flat_map(|c| [key(c, false), key(c, true)]).collect();
        unsafe { SendInput(&all, std::mem::size_of::<INPUT>() as i32) };
    }

    pub fn send(text: &str) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let Ok(ui) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else { return };
            let start = Instant::now();
            // our tab, known by the question in its address while it loads. An older ChatGPT tab may be in front before it: never touch that one
            let mut ours: Option<IUIAutomationElement> = None;
            let mut waiting = Instant::now();
            let mut typed = false;
            // the page can vanish between two calls, so errors only mean: look again
            let mut step = || -> Result<bool> {
                let Some((doc, url)) = page(&ui)? else { return Ok(false) };
                if question(&url).is_some() {
                    ours = Some(doc);
                    waiting = Instant::now();
                    return Ok(false);
                }
                let mine = match &ours {
                    Some(o) => ui.CompareElements(o, &doc)?.as_bool(),
                    None => false,
                };
                if !is_new_chat(&url) {
                    return Ok(mine); // sent already
                }
                let input = doc.FindFirst(TreeScope_Descendants, &of_type(&ui, UIA_EditControlTypeId)?)?; // none while a pop-up covers it
                let shown = words(&value(&input)?);
                let filled = shown == text || typed && typed_in(text, &shown);
                // it loaded before we could see its address
                let missed = ours.is_none() && filled && start.elapsed() > Duration::from_secs(5);
                if !(mine || missed) || modifier_held() {
                    return Ok(false);
                }
                if !input.CurrentHasKeyboardFocus()?.as_bool() {
                    input.SetFocus()?;
                    return Ok(false);
                }
                if filled {
                    press(&[VK_RETURN]);
                    return Ok(true);
                }
                // an old draft, or nothing: give ChatGPT a moment to fill it, then do it ourselves
                if waiting.elapsed() > Duration::from_millis(900) {
                    press(&[VK_CONTROL, VK_A]);
                    type_text(text);
                    typed = true;
                    waiting = Instant::now();
                }
                Ok(false)
            };
            while start.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(60));
                leave_hidden_window();
                if step().unwrap_or(false) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_question_back() {
        for q in ["hello", "what is 1+1?", "naïve & co = 5%", "日本 🙂 100%25"] {
            let url = format!("https://chatgpt.com/?q={}", crate::actions::url_encode(q));
            assert_eq!(url_decode(question(&url).unwrap()), q);
        }
        assert_eq!(url_decode("50%"), "50%");
        assert_eq!(question("https://chatgpt.com/?hints=search&prompt=a+b&x=1"), Some("a+b"));
        for other in ["https://chatgpt.com/", "https://chatgpt.com/?q=", "https://chatgpt.com.evil.io/?q=a", "https://google.com/search?q=a"] {
            assert_eq!(question(other), None, "{other}");
        }
        assert!(is_new_chat("https://chatgpt.com/") && is_new_chat("https://chatgpt.com/?model=x"));
        assert!(!is_new_chat("https://chatgpt.com/c/123") && !is_new_chat("https://example.com/"));
    }

    #[test]
    fn knows_its_own_typing() {
        for (t, shown) in [("- say ok", "• say ok"), ("- say ok", "say ok"), ("1. say ok", "say ok"), ("**hi** there", "hi there"), ("???", "???")] {
            assert!(typed_in(t, shown), "{t} / {shown}");
        }
        for (t, shown) in [("say ok", "say"), ("say ok", ""), ("???", "k xa"), ("???", ""), ("say ok", "k xa")] {
            assert!(!typed_in(t, shown), "{t} / {shown}");
        }
    }

    /// Really sends SEEK_ASK. SEEK_BROWSER: a browser's exe, else the default one. SEEK_PROFILE: its profile folder.
    #[test]
    #[ignore]
    fn live_chatgpt() {
        let url = format!("https://chatgpt.com/?q={}", crate::actions::url_encode(&std::env::var("SEEK_ASK").unwrap()));
        match std::env::var("SEEK_BROWSER") {
            Ok(exe) => drop(std::process::Command::new(exe).arg(format!("--user-data-dir={}", std::env::var("SEEK_PROFILE").unwrap())).args(["--no-first-run", "--disable-sync", &url]).spawn().unwrap()),
            Err(_) => crate::actions::open(&url).unwrap(),
        }
        send(&url);
        std::thread::sleep(std::time::Duration::from_secs(25));
    }
}
