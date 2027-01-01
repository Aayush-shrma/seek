//! Seek's language. The English text is the key, so what a translation misses stays English.
//! A new language: `ui/lang/<code>.json` plus its line in `LANGS`. `ui/lang.js` does the same for the pages.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::LazyLock;

/// Code, its own name for itself, its texts.
pub const LANGS: &[(&str, &str, &str)] = &[("es", "Español", include_str!("../ui/lang/es.json"))];

static DICTS: LazyLock<Vec<HashMap<String, String>>> = LazyLock::new(|| LANGS.iter().map(|l| serde_json::from_str(l.2).unwrap_or_default()).collect());
/// Place in `LANGS` plus one; 0 is English.
static NOW: AtomicUsize = AtomicUsize::new(0);

/// `code`: one of `LANGS`, "en", or "system" for the language of Windows.
pub fn set(code: &str) {
    NOW.store(find(if code == "system" { system() } else { code.into() }.as_str()), Relaxed);
}

/// "es-MX", "es_ES.UTF-8" and "es" are all Spanish.
fn find(code: &str) -> usize {
    let base = code.split(['-', '_', '.']).next().unwrap_or_default();
    LANGS.iter().position(|l| l.0.eq_ignore_ascii_case(base)).map_or(0, |i| i + 1)
}

fn system() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
        let mut name = [0u16; 85];
        let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut name), 0) };
        String::from_utf16_lossy(&name[..(n - 1).max(0) as usize])
    }
    #[cfg(not(windows))]
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default()
}

/// The language in use, like "es".
pub fn code() -> &'static str {
    NOW.load(Relaxed).checked_sub(1).map_or("en", |i| LANGS[i].0)
}

/// What the pages need: the language in use and its texts.
pub fn page() -> serde_json::Value {
    let i = NOW.load(Relaxed);
    let names: Vec<_> = LANGS.iter().map(|l| (l.0, l.1)).collect();
    serde_json::json!({ "code": code(), "dict": if i == 0 { None } else { Some(&DICTS[i - 1]) }, "langs": names })
}

pub fn t(s: &str) -> &str {
    match NOW.load(Relaxed) {
        0 => s,
        i => DICTS[i - 1].get(s).map_or(s, String::as_str),
    }
}

/// `t` with {0}, {1}… filled in.
pub fn f(s: &str, args: &[&str]) -> String {
    let mut parts = t(s).split('{');
    let mut out = parts.next().unwrap_or_default().to_string();
    for p in parts {
        match p.split_once('}').and_then(|(n, rest)| Some((args.get(n.parse::<usize>().ok()?)?, rest))) {
            Some((a, rest)) => out.extend([a, rest]),
            None => out.extend(["{", p]),
        }
    }
    out
}

/// Lowercase and without accents, so "sesion" finds "sesión".
pub fn plain(s: &str) -> String {
    let bare = |c| match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        c => c,
    };
    s.to_lowercase().chars().map(bare).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // tests share one process, so none of them may switch the language
    #[test]
    fn languages() {
        assert_eq!((find("es-MX"), find("es_ES.UTF-8"), find("ES"), find("en-US"), find("est"), find("")), (1, 1, 1, 0, 0, 0));
        assert!(DICTS.iter().all(|d| !d.is_empty()), "a language file isn't valid JSON");
        assert_eq!(DICTS[0]["Settings…"], "Ajustes…");
        assert_eq!(f("{1} and {0}, {query} {9}", &["a{1}", "b"]), "b and a{1}, {query} {9}", "what's filled in isn't filled in again");
        assert_eq!(plain("Cerrar SESIÓN"), "cerrar sesion");
    }
}
