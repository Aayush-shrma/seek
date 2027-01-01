//! The text inside Word, Excel, PowerPoint, OpenDocument and plain text files, for `/word`, `/excel`, `/ppt` and `/text`.
//! Office files are zips of XML. The old .doc, .xls and .ppt are another format and aren't read.

use quick_xml::events::Event;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const KINDS: &[(&str, &[&str])] = &[
    ("word", &["docx", "docm", "dotx", "odt"]),
    ("excel", &["xlsx", "xlsm", "xltx", "ods", "csv", "tsv"]),
    ("ppt", &["pptx", "pptm", "ppsx", "odp"]),
    ("text", &["txt", "md", "markdown"]),
];

/// Of one file; what comes after isn't searched.
const MAX_TEXT: usize = 400_000;
/// Of one unpacked part: a small zip can hold gigabytes of nothing.
const MAX_PART: u64 = 64 << 20;

pub fn kind(p: &Path) -> Option<&'static str> {
    // "~$report.docx" is what Word keeps next to a file while it's open
    if p.file_name()?.to_str()?.starts_with("~$") {
        return None;
    }
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    KINDS.iter().find(|k| k.1.contains(&ext.as_str())).map(|k| k.0)
}

pub fn text(p: &Path) -> String {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let mut out = match ext.as_str() {
        "csv" | "tsv" | "txt" | "md" | "markdown" => plain(p),
        _ => office(p, &ext),
    }
    .unwrap_or_default();
    if out.len() > MAX_TEXT {
        out.truncate((0..=MAX_TEXT).rev().find(|&i| out.is_char_boundary(i)).unwrap_or(0));
    }
    out
}

fn plain(p: &Path) -> Option<String> {
    let mut b = vec![];
    File::open(p).ok()?.take(2 * MAX_TEXT as u64).read_to_end(&mut b).ok()?;
    decode(&b, b.len() == 2 * MAX_TEXT)
}

/// `cut`: it may end in the middle of a letter.
pub fn decode(b: &[u8], cut: bool) -> Option<String> {
    let wide = |f: fn([u8; 2]) -> u16| String::from_utf16_lossy(&b[2..].chunks_exact(2).map(|c| f([c[0], c[1]])).collect::<Vec<_>>());
    Some(match *b {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        _ if b.contains(&0) => return None, // not text, whatever its name says
        _ => match std::str::from_utf8(b) {
            Ok(s) => s.trim_start_matches('\u{feff}').into(),
            // cut in the middle of a letter at the limit
            Err(e) if e.error_len().is_none() && cut => String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned(),
            // older Windows programs: one byte a letter
            Err(_) => b.iter().map(|&c| c as char).collect(),
        },
    })
}

fn office(p: &Path, ext: &str) -> Option<String> {
    let mut zip = Zip::open(p)?;
    let mut out = String::new();
    match ext {
        "odt" | "ods" | "odp" => words(&zip.read("content.xml")?, &[], &mut out),
        "xlsx" | "xlsm" | "xltx" => {
            let shared = zip.read("xl/sharedStrings.xml").map(|x| shared(&x)).unwrap_or_default();
            for name in zip.names("xl/worksheets/sheet") {
                if out.len() < MAX_TEXT {
                    cells(&zip.read(&name).unwrap_or_default(), &shared, &mut out);
                }
            }
        }
        _ => {
            let parts: &[&str] = if ext.starts_with('p') { &["ppt/slides/slide", "ppt/notesSlides/notesSlide"] } else { &["word/document", "word/header", "word/footer", "word/footnotes", "word/endnotes", "word/comments.xml"] };
            for name in parts.iter().flat_map(|p| zip.names(p)).collect::<Vec<_>>() {
                if out.len() < MAX_TEXT {
                    // only <w:t> and <a:t>: between the others are positions, field codes and what was deleted
                    words(&zip.read(&name).unwrap_or_default(), &["t"], &mut out);
                }
            }
        }
    }
    Some(out)
}

/// Calls `f` for everything in `xml` until its end, or the first mistake in it.
fn events(xml: &str, mut f: impl FnMut(Event)) {
    let mut r = quick_xml::Reader::from_str(xml);
    while let Ok(e) = r.read_event() {
        if matches!(e, Event::Eof) {
            return;
        }
        f(e);
    }
}

/// Text as it's written in XML: `&amp;` and `&#233;` come as events of their own.
fn letters(e: &Event, out: &mut String) {
    match e {
        Event::Text(t) => out.push_str(t),
        Event::CData(t) => out.push_str(t),
        Event::GeneralRef(r) => out.extend(match &**r {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            r => r.strip_prefix('#').and_then(|n| n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())).and_then(char::from_u32),
        }),
        _ => {}
    }
}

/// "w:t" of `w:t xml:space="preserve"`, without what's before the colon.
fn tag(s: &str) -> &str {
    s.split(|c: char| c.is_whitespace() || c == '/').next().and_then(|n| n.rsplit(':').next()).unwrap_or_default()
}

/// The text inside `only` (empty: everywhere). Words stay whole when their letters are formatted differently, so only
/// the end of a paragraph, a cell, a tab or a new line makes a space.
fn words(xml: &str, only: &[&str], out: &mut String) {
    let space = |t: &str| ["p", "h", "tc", "tab", "br", "cr", "s", "line-break", "table-cell"].contains(&t);
    let mut inside = only.is_empty();
    events(xml, |e| match &e {
        _ if out.len() > MAX_TEXT => {}
        Event::Start(s) if only.contains(&tag(s)) => inside = true,
        Event::Empty(s) if space(tag(s)) => out.push(' '),
        Event::End(s) => {
            let t = tag(s);
            if only.contains(&t) {
                inside = false;
            }
            if space(t) {
                out.push(' ');
            }
        }
        e if inside => letters(e, out),
        _ => {}
    });
}

/// Excel keeps each text once, and the cells say which.
fn shared(xml: &str) -> Vec<String> {
    let (mut all, mut inside) = (vec![], false);
    events(xml, |e| match &e {
        Event::Start(s) if tag(s) == "si" => all.push(String::new()),
        Event::Empty(s) if tag(s) == "si" => all.push(String::new()),
        Event::Start(s) if tag(s) == "t" => inside = true,
        Event::End(s) if tag(s) == "t" => inside = false,
        e if inside => all.last_mut().into_iter().for_each(|o| letters(e, o)),
        _ => {}
    });
    all
}

/// A sheet row by row, so what stands next to each other is found together: "rent 1200".
fn cells(xml: &str, shared: &[String], out: &mut String) {
    let (mut by_number, mut inside, mut value) = (false, false, String::new());
    events(xml, |e| match &e {
        _ if out.len() > MAX_TEXT => {}
        Event::Start(s) if tag(s) == "c" => by_number = s.attributes().flatten().any(|a| a.key.as_ref() == "t" && a.value.as_ref() == "s"),
        Event::Start(s) if ["v", "t"].contains(&tag(s)) => inside = true,
        Event::End(s) if ["v", "t"].contains(&tag(s)) => {
            inside = false;
            let v = std::mem::take(&mut value);
            out.push_str(&match v.parse::<f64>() {
                Ok(_) if by_number => v.parse().ok().and_then(|i: usize| shared.get(i)).cloned().unwrap_or_default(),
                // 0.1 + 0.2 is saved as 0.30000000000000004
                Ok(n) if n.is_finite() && v.len() > 15 => crate::calc::fmt(n),
                _ => v,
            });
            out.push(' ');
        }
        e if inside => letters(e, &mut value),
        _ => {}
    });
}

/// As much of a zip file as Office uses.
pub struct Zip {
    file: File,
    /// Name, whether it's packed, packed size, where it starts.
    parts: Vec<(String, bool, u64, u64)>,
}

fn number(b: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(b.get(at..at + len)?.iter().rev().fold(0, |n, &x| n << 8 | x as u64))
}

impl Zip {
    pub fn open(p: &Path) -> Option<Zip> {
        let mut file = File::open(p).ok()?;
        let size = file.metadata().ok()?.len();
        // the list of parts is at the end, found through a note behind it
        let mut end = vec![];
        file.seek(SeekFrom::Start(size.saturating_sub(66_000))).ok()?;
        file.read_to_end(&mut end).ok()?;
        let note = memchr::memmem::rfind(&end, b"PK\x05\x06")?;
        let (len, at) = (number(&end, note + 12, 4)?, number(&end, note + 16, 4)?);
        let mut list = vec![];
        file.seek(SeekFrom::Start(at)).ok()?;
        (&file).take(len.min(MAX_PART)).read_to_end(&mut list).ok()?;
        let (mut parts, mut i) = (vec![], 0);
        while list.get(i..i + 4) == Some(b"PK\x01\x02") {
            let n = |at, len| number(&list, i + at, len);
            let (name, extra, note) = (n(28, 2)? as usize, n(30, 2)? as usize, n(32, 2)? as usize);
            parts.push((String::from_utf8_lossy(list.get(i + 46..i + 46 + name)?).replace('\\', "/"), n(10, 2)? != 0, n(20, 4)?, n(42, 4)?));
            i += 46 + name + extra + note;
        }
        Some(Zip { file, parts })
    }

    /// The XML parts that start with this, slide2 before slide10.
    pub fn names(&self, start: &str) -> Vec<String> {
        let mut n: Vec<String> = self.parts.iter().map(|p| &p.0).filter(|n| n.starts_with(start) && n.ends_with(".xml")).cloned().collect();
        n.sort_by_key(|n| (n.len(), n.clone()));
        n
    }

    pub fn read(&mut self, name: &str) -> Option<String> {
        let &(_, packed, size, at) = self.parts.iter().find(|p| p.0 == name)?;
        let mut head = [0; 30];
        self.file.seek(SeekFrom::Start(at)).ok()?;
        self.file.read_exact(&mut head).ok()?;
        self.file.seek(SeekFrom::Current((number(&head, 26, 2)? + number(&head, 28, 2)?) as i64)).ok()?;
        let (raw, mut out) = ((&self.file).take(size), vec![]);
        // a damaged part: what could be read of it
        let _ = if packed { flate2::read::DeflateDecoder::new(raw).take(MAX_PART).read_to_end(&mut out) } else { raw.take(MAX_PART).read_to_end(&mut out) };
        Some(String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip(parts: &[(&str, &str)]) -> Vec<u8> {
        let (mut out, mut list) = (vec![], vec![]);
        for (name, text) in parts {
            let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::fast());
            e.write_all(text.as_bytes()).unwrap();
            let (data, at) = (e.finish().unwrap(), out.len() as u32);
            let sizes = [[0; 4], (data.len() as u32).to_le_bytes(), (text.len() as u32).to_le_bytes(), [name.len() as u8, 0, 0, 0]].concat();
            out.extend([b"PK\x03\x04\x14\0\0\0\x08\0\0\0\0\0", &sizes[..], name.as_bytes(), &data].concat());
            list.extend([b"PK\x01\x02\x14\0\x14\0\0\0\x08\0\0\0\0\0", &sizes[..], &[0; 10], &at.to_le_bytes(), name.as_bytes()].concat());
        }
        let n = [(parts.len() as u16).to_le_bytes(); 2].concat();
        let end = [b"PK\x05\x06\0\0\0\0", &n[..], &(list.len() as u32).to_le_bytes(), &(out.len() as u32).to_le_bytes(), &[0, 0]].concat();
        [out, list, end].concat()
    }

    #[test]
    fn reads_them_all() {
        let dir = std::env::temp_dir().join(format!("seek-docs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let read = |name: &str, b: &[u8]| {
            std::fs::write(dir.join(name), b).unwrap();
            text(&dir.join(name)).split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let word = zip(&[("word/document.xml", "<w:document><w:p><w:r><w:t>Inv</w:t></w:r><w:r><w:t>oice &amp; caf&#xE9;</w:t></w:r></w:p><w:p><w:instrText>PAGE</w:instrText><wp:posOffset>777</wp:posOffset><w:t>Two</w:t><w:tab/><w:t>tabs</w:t></w:p></w:document>"), ("word/footer1.xml", "<w:p><w:t>foot</w:t></w:p>"), ("word/styles.xml", "<w:t>no</w:t>")]);
        assert_eq!(read("a.docx", &word), "Invoice & café Two tabs foot");
        let sheet = r#"<worksheet><row><c r="A1" t="s"><v>1</v></c><c r="B1"><v>1200</v></c></row><row><c t="inlineStr"><is><t>Gas</t></is></c><c><v>0.30000000000000004</v></c><c t="s"><v>99</v></c></row></worksheet>"#;
        assert_eq!(read("a.xlsx", &zip(&[("xl/sharedStrings.xml", "<sst><si><t>x</t></si><si><r><t>Re</t></r><r><t>nt</t></r></si></sst>"), ("xl/worksheets/sheet1.xml", sheet)])), "Rent 1200 Gas 0.3");
        let slide = |s: &str| format!("<p:sld><a:p><a:r><a:t>{s}</a:t></a:r></a:p></p:sld>");
        assert_eq!(read("a.pptx", &zip(&[("ppt/slides/slide10.xml", &slide("ten")), ("ppt/slides/slide2.xml", &slide("two")), ("ppt/notesSlides/notesSlide1.xml", &slide("note"))])), "two ten note");
        assert_eq!(read("a.odt", &zip(&[("content.xml", "<office:body><text:p>one<text:s/>two</text:p><text:p>three</text:p></office:body>")])), "one two three");
        assert_eq!(read("a.txt", b"\xff\xfeh\0i\0"), "hi");
        assert_eq!(read("b.txt", b"caf\xe9"), "café");
        assert_eq!(read("c.txt", b"\x01\0\x02"), "");
        // damaged, cut off or not a zip at all: no text, no crash
        for cut in (0..word.len()).step_by(7) {
            read("cut.docx", &word[..cut]);
            let mut b = word.clone();
            b[cut] ^= 0xff;
            read("bad.docx", &b);
        }
        assert_eq!((kind(Path::new("B.XLSX")), kind(Path::new("~$a.docx")), kind(Path::new("a.exe"))), (Some("excel"), None, None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Numbers only: SEEK_DIR=<folder> cargo test --release live_docs -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_docs() {
        let all: Vec<_> = jwalk::WalkDir::new(std::env::var("SEEK_DIR").unwrap()).into_iter().flatten().map(|e| e.path()).filter(|p| kind(p).is_some()).collect();
        for (k, _) in KINDS {
            let t = std::time::Instant::now();
            let sizes: Vec<usize> = all.iter().filter(|p| kind(p) == Some(k)).map(|p| text(p).len()).collect();
            println!("{k}: {} files, {} without text, {} KB of text, {:?}", sizes.len(), sizes.iter().filter(|s| **s == 0).count(), sizes.iter().sum::<usize>() / 1024, t.elapsed());
        }
    }
}
