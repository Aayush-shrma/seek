//! Documents and tables for `/convert`: reads Word, OpenDocument, PowerPoint, HTML and Markdown into paragraphs and tables,
//! spreadsheets into rows, and writes them as Word, Excel, HTML, Markdown, text, CSV or JSON.
//! What isn't kept (pictures, colors, the exact layout) is what Word or LibreOffice are used for when they're installed.

use crate::docs::{decode, Zip};
use serde_json::{Map, Number, Value};
use std::io::Write;
use std::path::Path;

type R<T> = Result<T, String>;

const PLAIN: u8 = 0; // 1 to 6 are headings
const CODE: u8 = 8;
const BULLET: u8 = 9;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Run {
    text: String,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(u8, Vec<Run>),
    Table(Vec<Vec<String>>),
}

pub type Sheet = (String, Vec<Vec<Value>>);

fn plain(style: u8, text: impl Into<String>) -> Block {
    Block::Text(style, vec![Run { text: text.into(), ..Default::default() }])
}

// ---------- reading ----------

/// The whole text of a file, whatever it was saved as.
pub fn text_of(p: &Path) -> R<String> {
    decode(&std::fs::read(p).map_err(|e| e.to_string())?, false).ok_or_else(|| "This file isn't text".into())
}

pub fn read(p: &Path, ext: &str) -> R<Vec<Block>> {
    const BAD: &str = "The file is damaged, or protected with a password";
    Ok(match ext {
        "txt" => lines(&text_of(p)?),
        "md" => marked(&markdown(&text_of(p)?), Kind::Html, &[]),
        "html" => marked(&text_of(p)?, Kind::Html, &[]),
        "odt" => marked(&Zip::open(p).and_then(|mut z| z.read("content.xml")).ok_or(BAD)?, Kind::Odt, &[]),
        "pptx" | "pptm" | "ppsx" => {
            let mut zip = Zip::open(p).ok_or(BAD)?;
            let mut out = vec![];
            for name in zip.names("ppt/slides/slide") {
                let mut slide = marked(&zip.read(&name).unwrap_or_default(), Kind::Office, &[]);
                if let Some(Block::Text(style, _)) = slide.first_mut() {
                    *style = 2;
                }
                out.append(&mut slide);
            }
            out
        }
        _ => {
            let mut zip = Zip::open(p).ok_or(BAD)?;
            let levels = levels(&zip.read("word/styles.xml").unwrap_or_default());
            marked(&zip.read("word/document.xml").ok_or(BAD)?, Kind::Office, &levels)
        }
    })
}

/// How many letters there are.
pub fn size(blocks: &[Block]) -> usize {
    text(blocks).chars().filter(|c| !c.is_whitespace()).count()
}

/// Plain text: an empty line ends a paragraph, a short line keeps its end.
pub fn lines(s: &str) -> Vec<Block> {
    let s = s.replace("\r\n", "\n");
    let mut out = vec![];
    let mut now = String::new();
    for l in s.lines().chain([""]) {
        if l.trim().is_empty() {
            if !now.is_empty() {
                out.push(plain(PLAIN, std::mem::take(&mut now).trim_end()));
            }
            continue;
        }
        now.push_str(l.trim_end());
        now.push(if l.chars().count() > 60 { ' ' } else { '\n' });
    }
    out
}

pub fn markdown(s: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let mut out = String::new();
    html::push_html(&mut out, Parser::new_ext(s, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS));
    out
}

enum Mark<'a> {
    /// Name without what's before the colon, in small letters; attributes; whether it ends right here.
    Open(&'a str, &'a str, bool),
    Close(&'a str),
    Text(&'a str),
}

/// Tags and texts of XML or HTML. Forgiving, because web pages are rarely right.
fn walk(s: &str, mut f: impl FnMut(Mark)) {
    let b = s.as_bytes();
    let (mut i, mut text) = (0, 0);
    while let Some(at) = memchr::memchr(b'<', &b[i..]).map(|n| n + i) {
        if !b.get(at + 1).is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?')) {
            i = at + 1; // "a < b"
            continue;
        }
        if at > text {
            f(Mark::Text(&s[text..at]));
        }
        let rest = &s[at..];
        let past = |end: &str| at + rest.find(end).map_or(rest.len(), |e| e + end.len());
        if rest.starts_with("<!--") {
            i = past("-->");
        } else if rest.starts_with("<![CDATA[") {
            i = past("]]>");
            f(Mark::Text(rest[9..i - at].trim_end_matches("]]>")));
        } else {
            let mut quote = 0;
            let end = rest.bytes().position(|c| {
                match c {
                    b'"' | b'\'' if quote == 0 => quote = c,
                    c if c == quote => quote = 0,
                    _ => {}
                }
                c == b'>' && quote == 0
            });
            // a quote that never closes: the first > will do
            let Some(end) = end.or_else(|| rest.find('>')) else { return };
            i = at + end + 1;
            let body = &rest[1..end];
            let closes = body.starts_with('/');
            let bare = body.trim_matches('/');
            let (name, attrs) = bare.split_at(bare.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(bare.len()));
            let raw = ["script", "style"].iter().any(|r| r.eq_ignore_ascii_case(name)); // not Word's <wps:style>
            let name = name.rsplit(':').next().unwrap_or_default().to_ascii_lowercase();
            if closes {
                f(Mark::Close(&name));
            } else if !body.starts_with(['!', '?']) {
                f(Mark::Open(&name, attrs, body.ends_with('/')));
                if raw && !body.ends_with('/') {
                    // not markup: nothing counts until its end
                    while let Some(n) = s[i..].find("</") {
                        i += n;
                        if s[i + 2..].get(..name.len()).is_some_and(|t| t.eq_ignore_ascii_case(&name)) {
                            break;
                        }
                        i += 2;
                    }
                }
            }
        }
        text = i;
    }
    if text < s.len() {
        f(Mark::Text(&s[text..]));
    }
}

/// `w:val="2"`: the value of "val".
fn attr(attrs: &str, name: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = attrs[from..].find(name).map(|n| n + from) {
        from = at + name.len();
        let value = attrs[from..].trim_start().strip_prefix('=').map(str::trim_start);
        if let Some(v) = value.filter(|_| attrs[..at].ends_with([':', ' ', '\n', '\t'])) {
            let q = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            return v[1..].split(q).next().map(unescape);
        }
    }
    None
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|c| c == b';');
        let c = end.and_then(|e| match &rest[1..e] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            "hellip" => Some('…'),
            "lsquo" => Some('‘'),
            "rsquo" => Some('’'),
            "ldquo" => Some('“'),
            "rdquo" => Some('”'),
            "bull" => Some('•'),
            "euro" => Some('€'),
            "copy" => Some('©'),
            n => {
                let n = n.strip_prefix('#')?;
                n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32)
            }
        });
        out.push(c.unwrap_or('&'));
        rest = &rest[if c.is_some() { end.unwrap() + 1 } else { 1 }..];
    }
    out + rest
}

/// Word's headings are styles with a level; their names are in Word's language.
fn levels(styles: &str) -> Vec<(String, u8)> {
    let (mut out, mut id) = (vec![], String::new());
    walk(styles, |m| {
        if let Mark::Open(name, attrs, _) = m {
            match name {
                "style" => id = attr(attrs, "styleId").unwrap_or_default(),
                "outlinelvl" => out.extend(attr(attrs, "val").and_then(|v| v.parse::<u8>().ok()).filter(|l| *l < 6).map(|l| (id.clone(), l + 1))),
                _ => {}
            }
        }
    });
    out.push(("Title".into(), 1));
    out
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Office,
    Odt,
    Html,
}

#[derive(Default)]
struct Reader {
    out: Vec<Block>,
    runs: Vec<Run>,
    style: u8,
    item: bool,
    tables: Vec<Vec<Vec<String>>>,
}

impl Reader {
    fn push(&mut self, text: &str, bold: bool, italic: bool) {
        match self.runs.last_mut() {
            Some(r) if (r.bold, r.italic) == (bold, italic) => r.text.push_str(text),
            _ => self.runs.push(Run { text: text.into(), bold, italic }),
        }
    }

    /// A paragraph is over.
    fn flush(&mut self) {
        let mut runs = std::mem::take(&mut self.runs);
        if runs.iter().all(|r| r.text.trim().is_empty()) {
            return;
        }
        if let Some(r) = runs.last_mut() {
            r.text.truncate(r.text.trim_end().len());
        }
        if let Some(cell) = self.tables.last_mut().and_then(|t| t.last_mut()).and_then(|r| r.last_mut()) {
            if !cell.is_empty() {
                cell.push('\n');
            }
            runs.iter().for_each(|r| cell.push_str(&r.text));
            return;
        }
        let item = std::mem::take(&mut self.item);
        self.out.push(Block::Text(if self.style == PLAIN && item { BULLET } else { self.style }, runs));
    }
}

fn marked(s: &str, kind: Kind, levels: &[(String, u8)]) -> Vec<Block> {
    let mut r = Reader::default();
    // how deep inside: bold, italic, preformatted, paragraph settings, parts to skip, text
    let (mut bold, mut italic, mut pre, mut props, mut skip, mut inside) = (0i32, 0i32, 0i32, 0i32, 0i32, 0i32);
    let mut lists: Vec<Option<u32>> = vec![];
    let html = kind == Kind::Html;
    let skipped = |n: &str| match kind {
        Kind::Html => matches!(n, "script" | "style" | "title" | "template" | "svg"),
        Kind::Office => n == "fallback", // the same again, for older programs
        Kind::Odt => matches!(n, "annotation" | "tracked-changes" | "automatic-styles"),
    };
    walk(s, |m| match m {
        Mark::Open(n, _, empty) if skipped(n) => skip += !empty as i32,
        Mark::Close(n) if skipped(n) => skip = (skip - 1).max(0),
        _ if skip > 0 => {}
        Mark::Open(n, attrs, empty) => {
            let on = || !matches!(attr(attrs, "val").as_deref(), Some("0" | "false"));
            match n {
                "p" | "h" => {
                    r.flush();
                    inside += !empty as i32;
                    if !html {
                        r.style = if n == "h" { attr(attrs, "outline-level").and_then(|l| l.parse().ok()).unwrap_or(1u8).clamp(1, 6) } else { PLAIN };
                        if kind == Kind::Office {
                            r.item = false;
                        }
                    }
                }
                "ppr" if kind == Kind::Office => props += !empty as i32,
                "pstyle" => r.style = attr(attrs, "val").and_then(|v| levels.iter().find(|l| l.0 == v)).map_or(PLAIN, |l| l.1),
                "numpr" => r.item = true,
                "t" if kind == Kind::Office => inside += !empty as i32 * 100,
                "r" if kind == Kind::Office => (bold, italic) = (0, 0),
                "rpr" if kind == Kind::Office => (bold, italic) = ((attr(attrs, "b").as_deref() == Some("1")) as i32, (attr(attrs, "i").as_deref() == Some("1")) as i32),
                "b" | "strong" if html => bold += 1,
                "i" | "em" if html => italic += 1,
                "b" => bold = on() as i32,
                "i" => italic = on() as i32,
                "tab" if props == 0 => r.push("\t", false, false),
                "s" if kind == Kind::Odt => r.push(" ", false, false),
                "br" | "cr" | "line-break" if !matches!(attr(attrs, "type").as_deref(), Some("page" | "column")) => r.push("\n", false, false),
                "tbl" | "table" => {
                    r.flush();
                    if !empty {
                        r.tables.push(vec![]);
                    }
                }
                "tr" | "table-row" => {
                    r.flush();
                    r.tables.last_mut().into_iter().for_each(|t| t.push(vec![]));
                }
                "tc" | "td" | "th" | "table-cell" => {
                    r.flush();
                    if let Some(row) = r.tables.last_mut().and_then(|t| t.last_mut()) {
                        row.push(String::new());
                    }
                }
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if html => {
                    r.flush();
                    r.style = n.as_bytes()[1] - b'0';
                }
                "pre" if html => {
                    r.flush();
                    pre += 1;
                    r.style = CODE;
                }
                "ul" | "ol" if html => {
                    r.flush();
                    lists.push((n == "ol").then_some(0));
                }
                "li" | "list-item" => {
                    r.flush();
                    match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            let n = format!("{n}. ");
                            r.push(&n, false, false);
                        }
                        _ => r.item = true,
                    }
                }
                "div" | "section" | "article" | "blockquote" | "dt" | "dd" | "header" | "footer" | "hr" if html => r.flush(),
                _ => {}
            }
        }
        Mark::Close(n) => match n {
            "p" | "h" => {
                r.flush();
                inside = (inside - 1).max(0);
                if !html {
                    r.style = PLAIN;
                }
            }
            "ppr" => props = (props - 1).max(0),
            "t" if kind == Kind::Office => inside -= 100,
            "b" | "strong" if html => bold = (bold - 1).max(0),
            "i" | "em" if html => italic = (italic - 1).max(0),
            "tc" | "td" | "th" | "table-cell" | "tr" | "table-row" => r.flush(),
            "tbl" | "table" => {
                r.flush();
                let Some(mut t) = r.tables.pop() else { return };
                t.retain(|row| row.iter().any(|c| !c.is_empty()));
                if let Some(cell) = r.tables.last_mut().and_then(|t| t.last_mut()).and_then(|r| r.last_mut()) {
                    // a table in a cell: its text
                    cell.push_str(&t.iter().map(|r| r.join("\t")).collect::<Vec<_>>().join("\n"));
                } else if !t.is_empty() {
                    r.out.push(Block::Table(t));
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre" if html => {
                r.flush();
                pre -= (n == "pre" && pre > 0) as i32;
                r.style = PLAIN;
            }
            "ul" | "ol" if html => {
                r.flush();
                lists.pop();
            }
            "li" | "list-item" => {
                r.flush();
                r.item = false;
            }
            "div" | "section" | "article" | "blockquote" | "dt" | "dd" | "header" | "footer" if html => r.flush(),
            _ => {}
        },
        Mark::Text(t) => {
            if (kind == Kind::Office && inside < 100) || (kind == Kind::Odt && inside == 0) {
                return;
            }
            let t = unescape(t);
            if kind == Kind::Office || pre > 0 {
                return r.push(&t, bold > 0, italic > 0);
            }
            // any white space is one space, and none at the start of a line
            let mut fresh = r.runs.last().is_none_or(|r| r.text.ends_with([' ', '\n']));
            let mut one = String::new();
            for c in t.chars() {
                let space = matches!(c, ' ' | '\n' | '\r' | '\t');
                if !(space && fresh) {
                    one.push(if space { ' ' } else { c });
                }
                fresh = space;
            }
            if !one.is_empty() {
                r.push(&one, bold > 0, italic > 0);
            }
        }
    });
    r.flush();
    r.out
}

// ---------- writing ----------

/// For XML and HTML, without the characters XML doesn't allow.
pub fn safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

pub fn write(blocks: &[Block], title: &str, to: &str, out: &Path) -> R<()> {
    let bytes = match to {
        "docx" => return docx(blocks, out),
        "html" => page(title, &html(blocks), "").into_bytes(),
        "md" => md(blocks).into_bytes(),
        _ => text(blocks).into_bytes(),
    };
    std::fs::write(out, bytes).map_err(|e| e.to_string())
}

/// `head`: more for the head of the page.
pub fn page(title: &str, body: &str, head: &str) -> String {
    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n{head}<title>{}</title>\n<style>\nbody {{ font: 16px/1.55 \"Segoe UI\", system-ui, sans-serif; max-width: 46em; margin: 2em auto; padding: 0 1em; color: #1b1b1b; background: #fff; }}\nh1, h2, h3, h4 {{ line-height: 1.25; margin: 1.4em 0 .5em; }}\ntable {{ border-collapse: collapse; margin: 1em 0; font-size: .92em; }}\nth, td {{ border: 1px solid #ccc; padding: .3em .6em; text-align: left; vertical-align: top; }}\nth {{ background: #f2f2f2; }}\npre, code {{ font-family: Consolas, monospace; font-size: .92em; background: #f5f5f5; border-radius: 4px; }}\npre {{ padding: .8em 1em; white-space: pre-wrap; }}\nimg {{ max-width: 100%; }}\nblockquote {{ margin-left: 0; padding-left: 1em; border-left: 3px solid #ccc; }}\n@media print {{ body {{ max-width: none; margin: 0; }} tr, pre {{ break-inside: avoid; }} h1, h2, h3 {{ break-after: avoid; }} }}\n</style>\n</head>\n<body>\n{body}</body>\n</html>\n",
        safe(title)
    )
}

pub fn html(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut list = false;
    for b in blocks {
        let bullet = matches!(b, Block::Text(BULLET, _));
        if bullet != list {
            out += if bullet { "<ul>\n" } else { "</ul>\n" };
            list = bullet;
        }
        match b {
            Block::Text(style, runs) => {
                let tag = match style {
                    1..=6 => format!("h{style}"),
                    &CODE => "pre".into(),
                    &BULLET => "li".into(),
                    _ => "p".into(),
                };
                out += &format!("<{tag}>");
                for r in runs {
                    let t = safe(&r.text);
                    let t = if *style == CODE { t } else { t.replace('\n', "<br>") };
                    let t = if r.italic { format!("<em>{t}</em>") } else { t };
                    out += &if r.bold { format!("<strong>{t}</strong>") } else { t };
                }
                out += &format!("</{tag}>\n");
            }
            Block::Table(rows) => {
                out += "<table>\n";
                for (i, row) in rows.iter().enumerate() {
                    let tag = if i == 0 { "th" } else { "td" };
                    out += "<tr>";
                    row.iter().for_each(|c| out += &format!("<{tag}>{}</{tag}>", safe(c).replace('\n', "<br>")));
                    out += "</tr>\n";
                }
                out += "</table>\n";
            }
        }
    }
    if list {
        out += "</ul>\n";
    }
    out
}

fn md(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut before = PLAIN;
    for b in blocks {
        let style = if let Block::Text(s, _) = b { *s } else { PLAIN };
        if !out.is_empty() && !(before == BULLET && style == BULLET) {
            out.push('\n');
        }
        before = style;
        match b {
            Block::Text(CODE, runs) => out += &format!("```\n{}\n```\n", runs.iter().map(|r| r.text.as_str()).collect::<String>().trim_end()),
            Block::Text(style, runs) => {
                match style {
                    1..=6 => out += &format!("{} ", "#".repeat(*style as usize)),
                    &BULLET => out += "- ",
                    _ => {}
                }
                for r in runs {
                    let t = r.text.replace('\\', "\\\\").replace('*', "\\*").replace('<', "\\<").replace('\n', if (1..=6).contains(style) { " " } else { "  \n" });
                    // the stars have to touch the words
                    let (inner, mark) = (t.trim(), match (r.bold && !(1..=6).contains(style), r.italic) { (true, true) => "***", (true, _) => "**", (_, true) => "*", _ => "" });
                    if inner.is_empty() || mark.is_empty() {
                        out += &t;
                    } else {
                        let at = t.find(inner).unwrap_or(0);
                        out += &format!("{}{mark}{inner}{mark}{}", &t[..at], &t[at + inner.len()..]);
                    }
                }
                out.push('\n');
            }
            Block::Table(rows) => {
                let wide = rows.iter().map(Vec::len).max().unwrap_or(0);
                for (i, row) in rows.iter().enumerate() {
                    let cell = |n: usize| row.get(n).map(|c| c.replace('|', "\\|").replace('\n', "<br>")).unwrap_or_default();
                    out += &format!("| {} |\n", (0..wide).map(cell).collect::<Vec<_>>().join(" | "));
                    if i == 0 {
                        out += &format!("|{}\n", " --- |".repeat(wide));
                    }
                }
            }
        }
    }
    out
}

fn text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for b in blocks {
        match b {
            Block::Text(style, runs) => {
                out += if *style == BULLET { "• " } else { "" };
                runs.iter().for_each(|r| out += &r.text);
                out += if *style == BULLET { "\n" } else { "\n\n" };
            }
            Block::Table(rows) => {
                rows.iter().for_each(|r| out += &(r.iter().map(|c| c.replace('\n', " ")).collect::<Vec<_>>().join("\t") + "\n"));
                out.push('\n');
            }
        }
    }
    out.trim_end().replace('\n', if cfg!(windows) { "\r\n" } else { "\n" }) + "\n"
}

/// A zip file, which is what Office files are.
fn zip(parts: &[(&str, String)], out: &Path) -> R<()> {
    let (mut all, mut list) = (vec![], vec![]);
    for (name, text) in parts {
        let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::default());
        e.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        let data = e.finish().map_err(|e| e.to_string())?;
        let mut crc = flate2::Crc::new();
        crc.update(text.as_bytes());
        // times, checksum, sizes, length of the name
        let about = [&[0, 0, 0x21, 0][..], &crc.sum().to_le_bytes(), &(data.len() as u32).to_le_bytes(), &(text.len() as u32).to_le_bytes(), &[name.len() as u8, 0, 0, 0]].concat();
        list.extend([&b"PK\x01\x02\x14\0\x14\0\0\0\x08\0"[..], &about, &[0; 10], &(all.len() as u32).to_le_bytes(), name.as_bytes()].concat());
        all.extend([&b"PK\x03\x04\x14\0\0\0\x08\0"[..], &about, name.as_bytes(), &data].concat());
    }
    if all.len() > u32::MAX as usize {
        return Err("The file would be too big".into());
    }
    let n = [(parts.len() as u16).to_le_bytes(); 2].concat();
    let end = [&b"PK\x05\x06\0\0\0\0"[..], &n, &(list.len() as u32).to_le_bytes(), &(all.len() as u32).to_le_bytes(), &[0, 0]].concat();
    all.extend(list);
    all.extend(end);
    std::fs::write(out, all).map_err(|e| e.to_string())
}

const XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The two parts every Office file starts with. `kinds`: part and what it is.
fn frame(main: &str, kinds: &[(String, &str)]) -> [(&'static str, String); 2] {
    let types: String = kinds.iter().map(|(p, k)| format!(r#"<Override PartName="/{p}" ContentType="application/vnd.openxmlformats-officedocument.{k}+xml"/>"#)).collect();
    [
        ("[Content_Types].xml", format!(r#"{XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{types}</Types>"#)),
        ("_rels/.rels", rels(&[("officeDocument", main.to_string())])),
    ]
}

fn rels(to: &[(&str, String)]) -> String {
    let all: String = to.iter().enumerate().map(|(i, (kind, t))| format!(r#"<Relationship Id="rId{}" Type="{RELS}/{kind}" Target="{t}"/>"#, i + 1)).collect();
    format!(r#"{XML}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{all}</Relationships>"#)
}

fn docx(blocks: &[Block], out: &Path) -> R<()> {
    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let run = |r: &Run| {
        let props = [(r.bold, "<w:b/>"), (r.italic, "<w:i/>")].iter().filter(|p| p.0).map(|p| p.1).collect::<String>();
        let mut s = format!("<w:r>{}", if props.is_empty() { props } else { format!("<w:rPr>{props}</w:rPr>") });
        for (i, line) in r.text.split('\n').enumerate() {
            s += if i > 0 { "<w:br/>" } else { "" };
            for (i, part) in line.split('\t').enumerate() {
                s += if i > 0 { "<w:tab/>" } else { "" };
                s += &format!(r#"<w:t xml:space="preserve">{}</w:t>"#, safe(part));
            }
        }
        s + "</w:r>"
    };
    let mut body = String::new();
    for b in blocks {
        match b {
            Block::Text(style, runs) => {
                let props = match style {
                    1..=6 => format!(r#"<w:pPr><w:pStyle w:val="Heading{style}"/></w:pPr>"#),
                    &CODE => r#"<w:pPr><w:pStyle w:val="Code"/></w:pPr>"#.into(),
                    &BULLET => r#"<w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>"#.into(),
                    _ => String::new(),
                };
                body += &format!("<w:p>{props}{}</w:p>", runs.iter().map(run).collect::<String>());
            }
            Block::Table(rows) => {
                let wide = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                let edge = ["top", "left", "bottom", "right", "insideH", "insideV"].map(|e| format!(r#"<w:{e} w:val="single" w:sz="4" w:space="0" w:color="BFBFBF"/>"#)).concat();
                let grid = format!(r#"<w:gridCol w:w="{}"/>"#, 9000 / wide.min(60)).repeat(wide);
                body += &format!(r#"<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="pct"/><w:tblBorders>{edge}</w:tblBorders></w:tblPr><w:tblGrid>{grid}</w:tblGrid>"#);
                for (i, row) in rows.iter().enumerate() {
                    let cell = |n: usize| {
                        let text = row.get(n).cloned().unwrap_or_default();
                        format!("<w:tc><w:p>{}</w:p></w:tc>", run(&Run { text, bold: i == 0, italic: false }))
                    };
                    body += &format!("<w:tr>{}</w:tr>", (0..wide).map(cell).collect::<String>());
                }
                body += "</w:tbl><w:p/>";
            }
        }
    }
    let heads: String = [36, 30, 26, 24, 22, 22].iter().enumerate().map(|(i, size)| {
        format!(r#"<w:style w:type="paragraph" w:styleId="Heading{0}"><w:name w:val="heading {0}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before="280" w:after="100"/><w:outlineLvl w:val="{i}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{size}"/></w:rPr></w:style>"#, i + 1)
    }).collect();
    let [types, top] = frame("word/document.xml", &[("word/document.xml".into(), "wordprocessingml.document.main"), ("word/styles.xml".into(), "wordprocessingml.styles"), ("word/numbering.xml".into(), "wordprocessingml.numbering")]);
    zip(&[
        types,
        top,
        ("word/document.xml", format!(r#"{XML}<w:document {W}><w:body>{body}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1304" w:right="1304" w:bottom="1304" w:left="1304" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr></w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", rels(&[("styles", "styles.xml".into()), ("numbering", "numbering.xml".into())])),
        ("word/styles.xml", format!(r#"{XML}<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:cs="Calibri" w:eastAsia="Calibri"/><w:sz w:val="22"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="140" w:line="264" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>{heads}<w:style w:type="paragraph" w:styleId="Code"><w:name w:val="Code"/><w:basedOn w:val="Normal"/><w:rPr><w:rFonts w:ascii="Consolas" w:hAnsi="Consolas"/><w:sz w:val="19"/></w:rPr></w:style></w:styles>"#)),
        ("word/numbering.xml", format!(r#"{XML}<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="480" w:hanging="280"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#)),
    ], out)
}

// ---------- spreadsheets ----------

pub fn sheets(p: &Path, ext: &str) -> R<Vec<Sheet>> {
    use calamine::{Data, Reader};
    match ext {
        "csv" | "tsv" => Ok(vec![(String::new(), csv(&text_of(p)?, (ext == "tsv").then_some('\t')))]),
        "json" => from_json(&text_of(p)?),
        _ => {
            let mut book = calamine::open_workbook_auto(p).map_err(|_| "The file is damaged, or protected with a password")?;
            let cell = |d: &Data| match d {
                Data::Int(i) => Value::from(*i),
                Data::Float(x) => number(*x),
                Data::String(s) => Value::from(s.as_str()),
                Data::Bool(b) => Value::from(*b),
                Data::DateTime(d) => Value::from(moment(d)),
                Data::DateTimeIso(s) | Data::DurationIso(s) => Value::from(s.trim_end_matches("T00:00:00")),
                Data::Error(e) => Value::from(e.to_string()),
                Data::Empty => Value::Null,
            };
            let all: Vec<Sheet> = book.worksheets().into_iter().map(|(name, r)| (name, r.rows().map(|r| r.iter().map(cell).collect()).collect())).filter(|s: &Sheet| !s.1.is_empty()).collect();
            if all.is_empty() { Err("This spreadsheet is empty".into()) } else { Ok(all) }
        }
    }
}

fn moment(d: &calamine::ExcelDateTime) -> String {
    let x = d.as_f64();
    let secs = (x.fract().abs() * 86400.0).round() as u64;
    let clock = |h: u64| if secs % 60 == 0 { format!("{h:02}:{:02}", secs / 60 % 60) } else { format!("{h:02}:{:02}:{:02}", secs / 60 % 60, secs % 60) };
    if d.is_duration() || x < 1.0 {
        return clock(x.abs() as u64 * 24 + secs / 3600);
    }
    let (y, m, day, ..) = d.to_ymd_hms_milli();
    let date = format!("{y:04}-{m:02}-{day:02}");
    if secs == 0 || secs == 86400 { date } else { format!("{date} {}", clock(secs / 3600)) }
}

/// 0.1 + 0.2 is saved as 0.30000000000000004, and 5 as 5.0.
fn number(x: f64) -> Value {
    let x = format!("{x:.14e}").parse().unwrap_or(x);
    if x.fract() == 0.0 && x.abs() < 1e15 { Value::from(x as i64) } else { Number::from_f64(x).map_or(Value::Null, Value::Number) }
}

/// A number if nothing is lost by it: 007 and +49 170 stay text.
fn guess(s: &str) -> Value {
    if s.is_empty() {
        return Value::Null;
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    let fine = s.len() <= 15 && digits.bytes().all(|c| c.is_ascii_digit() || c == b'.') && digits.starts_with(|c: char| c.is_ascii_digit()) && !s.ends_with('.') && (!digits.starts_with('0') || digits == "0" || digits.starts_with("0."));
    s.parse::<i64>().ok().filter(|_| fine).map(Value::from).or_else(|| s.parse::<f64>().ok().filter(|_| fine).and_then(Number::from_f64).map(Value::Number)).unwrap_or_else(|| Value::from(s))
}

fn csv(s: &str, sep: Option<char>) -> Vec<Vec<Value>> {
    let first = s.lines().next().unwrap_or_default();
    let sep = sep.unwrap_or_else(|| *[',', ';', '\t', '|'].iter().rev().max_by_key(|c| first.matches(**c).count()).unwrap());
    let (mut rows, mut row, mut cell, mut quoted, mut was) = (vec![], vec![], String::new(), false, false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                it.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => (quoted, was) = (true, true),
            c if quoted => cell.push(c),
            c if c == sep || c == '\n' => {
                let v = std::mem::take(&mut cell);
                row.push(if std::mem::take(&mut was) { Value::from(v) } else { guess(&v) });
                if c == '\n' {
                    rows.push(std::mem::take(&mut row));
                }
            }
            '\r' if it.peek() == Some(&'\n') => {}
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || was || !row.is_empty() {
        row.push(if was { Value::from(cell) } else { guess(&cell) });
        rows.push(row);
    }
    rows
}

fn from_json(s: &str) -> R<Vec<Sheet>> {
    let v: Value = serde_json::from_str(s).map_err(|e| e.to_string())?;
    fn rows(v: &Value) -> Option<Vec<Vec<Value>>> {
        let all = v.as_array().filter(|a| !a.is_empty())?;
        let mut heads: Vec<&String> = vec![];
        let mut known = std::collections::HashSet::new();
        for k in all.iter().filter_map(Value::as_object).flat_map(Map::keys) {
            if known.insert(k) {
                heads.push(k);
            }
        }
        let mut out: Vec<Vec<Value>> = if heads.is_empty() { vec![] } else { vec![heads.iter().map(|h| Value::from(h.as_str())).collect()] };
        out.extend(all.iter().map(|r| match r {
            Value::Object(o) => heads.iter().map(|h| o.get(*h).cloned().unwrap_or_default()).collect(),
            Value::Array(a) => a.clone(),
            v => vec![v.clone()],
        }));
        Some(out)
    }
    if let Some(r) = rows(&v) {
        return Ok(vec![(String::new(), r)]);
    }
    // {"people": […], "places": […]}: a sheet each, else the names and values of one thing
    let o = v.as_object().filter(|o| !o.is_empty()).ok_or("There is no table in this file")?;
    let all: Vec<Sheet> = o.iter().filter_map(|(k, v)| Some((k.clone(), rows(v)?))).collect();
    if all.len() == o.len() { Ok(all) } else { Ok(vec![(String::new(), o.iter().map(|(k, v)| vec![Value::from(k.as_str()), v.clone()]).collect())]) }
}

fn shown(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

pub fn tables(sheets: &[Sheet]) -> Vec<Block> {
    let mut out = vec![];
    for (name, rows) in sheets {
        if sheets.len() > 1 {
            out.push(plain(2, name.as_str()));
        }
        out.push(Block::Table(rows.iter().map(|r| r.iter().map(shown).collect()).collect()));
    }
    out
}

pub fn to_csv(rows: &[Vec<Value>]) -> String {
    // the mark in front tells Excel that it's UTF-8
    let mut out = String::from("\u{feff}");
    for r in rows {
        let cells: Vec<String> = r.iter().map(shown).map(|c| if c.contains(['"', ',', '\n', '\r']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c }).collect();
        out += &(cells.join(",") + "\r\n");
    }
    out
}

pub fn to_json(sheets: &[Sheet]) -> String {
    let table = |rows: &Vec<Vec<Value>>| {
        let heads: Vec<String> = rows[0].iter().map(shown).collect();
        let named = rows.len() > 1 && heads.iter().enumerate().all(|(i, h)| !h.is_empty() && !heads[..i].contains(h)) && rows.iter().all(|r| r.len() <= heads.len());
        if !named {
            return Value::from(rows.iter().map(|r| Value::from(r.clone())).collect::<Vec<_>>());
        }
        Value::from(rows[1..].iter().map(|r| Value::Object(heads.iter().enumerate().map(|(i, h)| (h.clone(), r.get(i).cloned().unwrap_or_default())).collect())).collect::<Vec<_>>())
    };
    let v = match sheets {
        [(_, rows)] => table(rows),
        all => Value::Object(all.iter().map(|(n, r)| (n.clone(), table(r))).collect()),
    };
    serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
}

pub fn xlsx(sheets: &[Sheet], out: &Path) -> R<()> {
    fn column(mut n: usize) -> String {
        let mut s = String::new();
        loop {
            s.insert(0, (b'A' + (n % 26) as u8) as char);
            if n < 26 {
                return s;
            }
            n = n / 26 - 1;
        }
    }
    let (mut parts, mut names): (Vec<(String, String)>, Vec<String>) = (vec![], vec![]);
    for (i, (name, rows)) in sheets.iter().enumerate() {
        if rows.len() > 1_048_576 || rows.iter().any(|r| r.len() > 16_384) {
            return Err("There are more rows or columns than Excel can hold".into());
        }
        let mut s = format!(r#"{XML}<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#);
        for (y, row) in rows.iter().enumerate() {
            s += &format!(r#"<row r="{}">"#, y + 1);
            for (x, v) in row.iter().enumerate() {
                let at = format!("{}{}", column(x), y + 1);
                match v {
                    Value::Null => {}
                    Value::Number(n) => s += &format!(r#"<c r="{at}"><v>{n}</v></c>"#),
                    Value::Bool(b) => s += &format!(r#"<c r="{at}" t="b"><v>{}</v></c>"#, *b as u8),
                    // 32767 letters is the most a cell can hold
                    v => s += &format!(r#"<c r="{at}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#, safe(&shown(v).chars().take(32_767).collect::<String>())),
                }
            }
            s += "</row>";
        }
        parts.push((format!("xl/worksheets/sheet{}.xml", i + 1), s + "</sheetData></worksheet>"));
        let clean: String = name.chars().map(|c| if "[]:*?/\\".contains(c) { ' ' } else { c }).take(27).collect();
        let clean = clean.trim_matches([' ', '\'']);
        let taken = names.iter().any(|n| n.to_lowercase() == clean.to_lowercase());
        names.push(if clean.is_empty() { format!("Sheet{}", i + 1) } else if taken { format!("{clean} {}", i + 1) } else { clean.into() });
    }
    let list: String = names.iter().enumerate().map(|(i, n)| format!(r#"<sheet name="{}" sheetId="{1}" r:id="rId{1}"/>"#, safe(n), i + 1)).collect();
    let mut kinds = vec![("xl/workbook.xml".to_string(), "spreadsheetml.sheet.main")];
    kinds.extend(parts.iter().map(|p| (p.0.clone(), "spreadsheetml.worksheet")));
    let links: Vec<(&str, String)> = parts.iter().map(|p| ("worksheet", p.0["xl/".len()..].to_string())).collect();
    let mut all = frame("xl/workbook.xml", &kinds).to_vec();
    all.push(("xl/workbook.xml", format!(r#"{XML}<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{RELS}"><sheets>{list}</sheets></workbook>"#)));
    all.push(("xl/_rels/workbook.xml.rels", rels(&links)));
    all.extend(parts.iter().map(|(n, s)| (n.as_str(), s.clone())));
    zip(&all, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("seek-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn documents_survive() {
        let d = dir("paper");
        let src = "# Trip & costs\n\nA **bold** and *small* line, 1 < 2.\n\n- one\n- two\n\n1. first\n2. second\n\n| Item | Price |\n| --- | --- |\n| Café | 3.50 |\n\n```\nlet a = 1;\n  b\n```\n";
        std::fs::write(d.join("a.md"), src).unwrap();
        let blocks = read(&d.join("a.md"), "md").unwrap();
        assert_eq!(blocks[0], plain(1, "Trip & costs"));
        let Block::Text(0, runs) = &blocks[1] else { panic!("{blocks:?}") };
        assert_eq!(runs.iter().map(|r| (r.text.as_str(), r.bold, r.italic)).collect::<Vec<_>>(), [("A ", false, false), ("bold", true, false), (" and ", false, false), ("small", false, true), (" line, 1 < 2.", false, false)]);
        assert_eq!(blocks[2..6], [plain(BULLET, "one"), plain(BULLET, "two"), plain(0, "1. first"), plain(0, "2. second")]);
        assert_eq!(blocks[6], Block::Table(vec![vec!["Item".into(), "Price".into()], vec!["Café".into(), "3.50".into()]]));
        assert_eq!(blocks[7], plain(CODE, "let a = 1;\n  b"));
        // there and back through each format
        for to in ["docx", "html"] {
            let out = d.join(format!("b.{to}"));
            write(&blocks, "b", to, &out).unwrap();
            let back = read(&out, to).unwrap();
            assert_eq!(back[..6], blocks[..6], "{to}");
            assert!(back.contains(&blocks[6]), "{to}");
        }
        let md = md(&blocks);
        assert!(md.contains("# Trip & costs\n") && md.contains("A **bold** and *small* line") && md.contains("- one\n- two\n") && md.contains("| Café | 3.50 |") && md.contains("```\nlet a = 1;\n  b\n```"), "{md}");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn untidy_pages() {
        let page = "<HTML><head><title>no</title><STYLE>p{a:b}</STYLE><script>if (a<b) '</p>'</script></head><body><P>One  \n two<p>a < b &amp; c&nbsp;d &unknown; <br>new<!-- no <p> --><div>Three</div><table><tr><td>x<td>y</table></body>";
        let b = marked(page, Kind::Html, &[]);
        assert_eq!(b, [plain(0, "One two"), plain(0, "a < b & c\u{a0}d &unknown; \nnew"), plain(0, "Three"), Block::Table(vec![vec!["x".into(), "y".into()]])]);
        let word = "<w:p><w:r><mc:AlternateContent><mc:Choice><wps:style><a:x/></wps:style></mc:Choice><mc:Fallback><w:t>twice</w:t></mc:Fallback></mc:AlternateContent><w:t>kept</w:t></w:r></w:p>";
        assert_eq!(marked(word, Kind::Office, &[]), [plain(0, "kept")]);
        for s in ["<", "<p", "<p a=\"", "</", "<!--", "<![CDATA[", "&", "&#", "<script>", "é<é>&é;"] {
            marked(s, Kind::Html, &[]);
            marked(s, Kind::Office, &[]);
        }
    }

    #[test]
    fn tables_survive() {
        let d = dir("sheets");
        let text = "name;code;price;note\r\nAda;007;3.5;\"a;b \"\"c\"\"\nd\"\r\nBob;12;-1;\r\n";
        std::fs::write(d.join("a.csv"), text).unwrap();
        let s = sheets(&d.join("a.csv"), "csv").unwrap();
        assert_eq!(s[0].1[1], vec![Value::from("Ada"), Value::from("007"), Value::from(3.5), Value::from("a;b \"c\"\nd")]);
        assert_eq!(s[0].1[2][1], Value::from(12));
        let two = vec![("A/B".to_string(), s[0].1.clone()), ("a b".to_string(), vec![vec![Value::from(true), Value::from("<&>")]])];
        xlsx(&two, &d.join("b.xlsx")).unwrap();
        let back = sheets(&d.join("b.xlsx"), "xlsx").unwrap();
        assert_eq!((back[0].0.as_str(), back[1].0.as_str()), ("A B", "a b 2"));
        assert_eq!((&back[0].1[1], &back[1].1), (&two[0].1[1], &two[1].1));
        let json = to_json(&s);
        assert!(json.find("name") < json.find("code") && json.contains("\"price\": 3.5"), "{json}");
        std::fs::write(d.join("c.json"), &json).unwrap();
        assert_eq!(to_csv(&sheets(&d.join("c.json"), "json").unwrap()[0].1), to_csv(&s[0].1));
        assert_eq!(number(0.1 + 0.2), Value::from(0.3));
        for s in ["+1", "1e5", "0123", "1.", "1.2.3", "-", "12345678901234567"] {
            assert_eq!(guess(s), Value::from(s));
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Is anything lost in real files? Numbers only: SEEK_DIR=<folder> cargo test live_paper -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_paper() {
        let letters = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count();
        let (mut all, mut less) = (0, vec![]);
        for p in jwalk::WalkDir::new(std::env::var("SEEK_DIR").unwrap()).into_iter().flatten().map(|e| e.path()) {
            let ext = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
            if matches!(ext.as_str(), "docx" | "pptx" | "odt") && crate::docs::kind(&p).is_some() {
                // `docs` also reads headers, footnotes and speaker notes, so some have less here
                let (was, is) = (letters(&crate::docs::text(&p)), read(&p, &ext).map_or(0, |b| size(&b)));
                all += 1;
                if is * 10 < was * 9 && was < 390_000 {
                    less.push((ext, was, is));
                }
            }
        }
        println!("{all} files, with less: {less:?}");
    }
}
