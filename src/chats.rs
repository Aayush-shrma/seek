//! `/ai`: every chat with an AI coding tool on this PC (Claude Code, Codex, OpenCode, T3 Code), found by what was said in it,
//! and which one changed a file. Reads the tools' own logs when asked, keeps the text in memory for a few minutes, saves and
//! sends nothing.

use crate::lang::{f, t};
use crate::{item, Item};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

pub const CLAUDE: &str = "Claude Code";
pub const CODEX: &str = "Codex";
pub const OPENCODE: &str = "OpenCode";
pub const T3: &str = "T3 Code";
/// Of one message or command; the rest of a pasted log finds nothing anyone would type.
const LONGEST: usize = 20_000;

/// One log file, or one session of a database.
#[derive(Default, Clone)]
struct Log {
    tool: &'static str,
    id: String,
    /// A helper the chat `id` started: its edits count for that chat.
    helper: bool,
    /// T3 Code: a task another chat gave to an agent. Found by its words, not listed among the person's own.
    task: bool,
    cwd: PathBuf,
    title: String,
    said: Vec<Said>,
    did: Vec<Did>,
    at: u64,
}

#[derive(Clone)]
struct Said {
    at: u64,
    user: bool,
    text: String,
}

#[derive(Clone)]
struct Did {
    at: u64,
    /// `what` is a file it wrote (see `key`), otherwise a command it ran, in small letters.
    wrote: bool,
    what: String,
}

#[derive(Default)]
struct State {
    /// By file: how far it was read, its size and time then.
    files: HashMap<PathBuf, (u64, u64, Option<SystemTime>, Log)>,
    opencode: (Vec<Option<SystemTime>>, Vec<Log>),
    t3: (Vec<Option<SystemTime>>, T3Code),
    /// Codex keeps the names of its chats apart.
    names: HashMap<String, String>,
    looked: Option<Instant>,
    used: Option<Instant>,
}

/// T3 Code runs the other tools: they log what was done, it knows the chat that was for.
#[derive(Default)]
struct T3Code {
    chats: Vec<Log>,
    /// The other tool's chat → place in `chats`.
    of: HashMap<String, usize>,
    busy: HashSet<String>,
}

#[derive(Default)]
pub struct Chats(Mutex<State>);

struct Homes {
    claude: PathBuf,
    codex: PathBuf,
    opencode: PathBuf,
    t3: PathBuf,
}

fn homes() -> Homes {
    let home = dirs::home_dir().unwrap_or_default();
    let env = |k: &str, or: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map_or(home.join(or), PathBuf::from);
    Homes { claude: env("CLAUDE_CONFIG_DIR", ".claude"), codex: env("CODEX_HOME", ".codex"), opencode: std::env::var_os("OPENCODE_DB").map_or(env("XDG_DATA_HOME", ".local/share").join("opencode/opencode.db"), PathBuf::from), t3: home.join(".t3/userdata/statev2.sqlite") }
}

/// Is any of the tools used on this PC?
pub fn any() -> bool {
    let h = homes();
    h.claude.join("projects").is_dir() || h.codex.join("sessions").is_dir() || h.opencode.is_file() || h.t3.is_file()
}

/// How paths are compared: the tools write C:/a, C:\a and c:\A for the same file.
fn key(p: &Path) -> String {
    let p = p.to_string_lossy();
    if cfg!(windows) { p.replace('/', "\\").to_lowercase() } else { p.into_owned() }
}

fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max { s } else { &s[..(0..=max).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0)] }
}

/// One line for a row.
pub fn line(s: &str) -> String {
    let s = cut(s, 600).split_whitespace().collect::<Vec<_>>().join(" ");
    let short = cut(&s, 120);
    if short.len() < s.len() { format!("{short}…") } else { s }
}

/// "2027-01-01T00:50:50.123Z" → Unix seconds.
pub fn seconds(iso: &str) -> u64 {
    let mut n = iso.split(|c: char| !c.is_ascii_digit()).map(|n| n.parse::<i64>().unwrap_or(0));
    let mut next = || n.next().unwrap_or(0);
    let (y, m, d, h, min, s) = (next(), next(), next(), next(), next(), next());
    // days since 1970, with the year starting in March so the leap day comes last
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    (days * 86400 + h * 3600 + min * 60 + s).max(0) as u64
}

/// What the person typed, without what the tools put around it. None: nobody typed it.
fn typed(s: &str) -> Option<String> {
    let mut s = s.to_string();
    while let Some(a) = s.find("<system-reminder>") {
        let b = s[a..].find("</system-reminder>").map_or(s.len(), |b| a + b + "</system-reminder>".len());
        s.replace_range(a..b, "");
    }
    let mut s = s.trim();
    if s.starts_with("[T3 Code:") {
        s = s.split_once(']').map_or("", |p| p.1).trim(); // who sent it
    }
    let machine = (s.starts_with('<') && !s.starts_with("<pasted")) || ["# AGENTS.md", "[Request interrupted", "[SYSTEM NOTIFICATION", "Caveat:"].iter().any(|m| s.starts_with(m));
    (!s.is_empty() && !machine).then(|| cut(s, LONGEST).to_string())
}

/// The text of a message: a string, or a list of parts.
fn text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter(|p| matches!(p["type"].as_str(), Some("text" | "input_text" | "output_text"))).filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

impl Log {
    fn say(&mut self, at: u64, user: bool, text: &str) {
        let text = if user { typed(text) } else { Some(cut(text.trim(), LONGEST).to_string()).filter(|t| !t.is_empty()) };
        if let Some(text) = text {
            self.said.push(Said { at, user, text });
        }
    }

    fn wrote(&mut self, at: u64, path: &str) {
        let what = key(&self.cwd.join(path)); // an absolute path stays as it is
        self.did.push(Did { at, wrote: true, what });
    }

    fn ran(&mut self, at: u64, command: &Value) {
        let command = match command {
            Value::String(s) => cut(s, LONGEST).to_lowercase(),
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ").to_lowercase(),
            _ => return,
        };
        self.did.push(Did { at, wrote: false, what: command });
    }

    /// The patch format of Codex names its files on lines of their own.
    fn patched(&mut self, at: u64, patch: &str) {
        for l in patch.lines() {
            if let Some(p) = ["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "].iter().find_map(|m| l.trim_start().strip_prefix(m)) {
                self.wrote(at, p.trim());
            }
        }
    }

    fn claude(&mut self, l: &[u8]) {
        let has = |s: &str| memchr::memmem::find(l, s.as_bytes()).is_some();
        // most of a log is what the tools answered: only parse the lines that say something
        let title = has("\"type\":\"custom-title\"") || has("\"type\":\"ai-title\"");
        if !(title || has("\"type\":\"assistant\"") || (has("\"type\":\"user\"") && !has("\"type\":\"tool_result\""))) {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(l) else { return };
        if title {
            if let Some(s) = v["customTitle"].as_str().or(v["aiTitle"].as_str()) {
                self.title = s.into();
            }
            return;
        }
        if self.cwd.as_os_str().is_empty() {
            self.cwd = v["cwd"].as_str().unwrap_or_default().into(); // the first one: where the chat belongs
        }
        let at = seconds(v["timestamp"].as_str().unwrap_or_default());
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("user") if v["isMeta"] != true && v["isCompactSummary"] != true && v["promptSource"] != "system" => self.say(at, true, &text(content)),
            Some("assistant") => {
                self.say(at, false, &text(content));
                for u in content.as_array().into_iter().flatten().filter(|p| p["type"] == "tool_use") {
                    let i = &u["input"];
                    match u["name"].as_str() {
                        Some("Edit" | "Write" | "MultiEdit" | "NotebookEdit") => {
                            if let Some(p) = i["file_path"].as_str().or(i["notebook_path"].as_str()) { self.wrote(at, p) }
                        }
                        _ => self.ran(at, &i["command"]),
                    }
                }
            }
            _ => {}
        }
    }

    fn codex(&mut self, l: &[u8]) {
        let has = |s: &str| memchr::memmem::find(l, s.as_bytes()).is_some();
        if !(has("\"type\":\"session_meta\"") || (has("\"type\":\"response_item\"") && (has("\"type\":\"message\"") || has("\"type\":\"function_call\"") || has("\"type\":\"custom_tool_call\"")))) {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(l) else { return };
        let (p, at) = (&v["payload"], seconds(v["timestamp"].as_str().unwrap_or_default()));
        match (v["type"].as_str(), p["type"].as_str()) {
            (Some("session_meta"), _) if self.id.is_empty() => {
                self.id = p["id"].as_str().unwrap_or_default().into();
                self.cwd = p["cwd"].as_str().unwrap_or_default().into();
                self.helper = p["source"].is_object();
            }
            (_, Some("message")) if p["role"] == "user" || p["role"] == "assistant" => self.say(at, p["role"] == "user", &text(&p["content"])),
            (_, Some("custom_tool_call")) => match p["input"].as_str() {
                Some(i) if p["name"] == "apply_patch" => self.patched(at, i),
                _ => self.ran(at, &p["input"]),
            },
            (_, Some("function_call")) => {
                let a: Value = p["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
                let c = if a["command"].is_null() { &a["cmd"] } else { &a["command"] };
                self.ran(at, c);
                self.patched(at, &c.as_str().map(str::to_string).or_else(|| c.as_array().map(|c| c.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"))).unwrap_or_default());
            }
            _ => {}
        }
    }
}

/// Reads on in a log from byte `from`; returns how far it got. The last line may still be being written.
fn read(r: &mut dyn BufRead, log: &mut Log, from: u64) -> u64 {
    let (mut at, mut l) = (from, vec![]);
    loop {
        l.clear();
        match r.read_until(b'\n', &mut l) {
            Ok(n) if n > 0 && l.ends_with(b"\n") => at += n as u64,
            _ => return at,
        }
        if log.tool == CLAUDE { log.claude(&l) } else { log.codex(&l) }
    }
}

fn read_file(p: &Path, from: u64, log: &mut Log) -> Option<u64> {
    let mut file = std::fs::File::open(p).ok()?;
    if p.extension().is_some_and(|e| e == "zst") {
        let z = ruzstd::decoding::StreamingDecoder::new(BufReader::new(file)).ok()?;
        // shortcut: 1 GB unpacked at most, more is a broken or hostile file
        read(&mut BufReader::with_capacity(1 << 16, z.take(1 << 30)), log, 0);
        return Some(0);
    }
    file.seek(SeekFrom::Start(from)).ok()?;
    Some(read(&mut BufReader::with_capacity(1 << 18, file), log, from))
}

impl State {
    /// Takes in what's new since the last look.
    fn look(&mut self, h: &Homes) {
        self.used = Some(Instant::now());
        if self.looked.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return; // the next letter
        }
        let logs = |dir: PathBuf, tool: &'static str| {
            jwalk::WalkDir::new(dir).parallelism(jwalk::Parallelism::Serial).skip_hidden(false).into_iter().flatten().filter(move |e| {
                let n = e.file_name.to_string_lossy();
                e.file_type.is_file() && (n.ends_with(".jsonl") || (tool == CODEX && n.ends_with(".jsonl.zst")))
            }).filter_map(move |e| { let m = e.metadata().ok()?; Some((e.path(), tool, m.len(), m.modified().ok())) })
        };
        let found: Vec<_> = logs(h.claude.join("projects"), CLAUDE).chain(logs(h.codex.join("sessions"), CODEX)).chain(logs(h.codex.join("archived_sessions"), CODEX)).collect();
        let there: HashSet<&PathBuf> = found.iter().map(|f| &f.0).collect();
        self.files.retain(|p, _| there.contains(p));
        let changed: Vec<_> = found.iter().filter(|(p, _, size, at)| self.files.get(p).is_none_or(|k| (k.1, k.2) != (*size, *at))).collect();
        let mut todo: Vec<_> = changed.into_iter().map(|(p, tool, size, at)| {
            // the logs only grow; one that shrank is another one. Packed ones are read whole.
            let (from, log) = self.files.remove(p).filter(|k| k.1 <= *size && k.0 > 0).map_or((0, Log { tool, ..Default::default() }), |k| (k.0, k.3));
            (p, from, *size, *at, log)
        }).collect();
        todo.sort_by_key(|f| f.2 - f.1.min(f.2)); // the biggest first, so no thread is left with it at the end
        let (todo, done) = (Mutex::new(todo), Mutex::new(vec![]));
        std::thread::scope(|s| (0..std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 6)).for_each(|_| {
            s.spawn(|| loop {
                let Some((p, from, size, at, mut log)) = todo.lock().unwrap().pop() else { return };
                let Some(to) = read_file(p, from, &mut log) else { continue };
                if log.tool == CLAUDE {
                    // <project>/<chat>.jsonl, and its helpers in <project>/<chat>/subagents/…
                    let chat = p.ancestors().find(|a| a.file_name().is_some_and(|n| n == "subagents")).and_then(Path::parent);
                    log.helper = chat.is_some();
                    log.id = chat.and_then(Path::file_name).or(p.file_stem()).unwrap_or_default().to_string_lossy().into();
                }
                log.at = log.said.iter().map(|s| s.at).max().unwrap_or(0);
                done.lock().unwrap().push((p.clone(), (to, size, at, log)));
            });
        }));
        self.files.extend(done.into_inner().unwrap());
        self.names = std::fs::read_to_string(h.codex.join("session_index.jsonl")).unwrap_or_default().lines().filter_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            Some((v["id"].as_str()?.into(), v["thread_name"].as_str()?.into()))
        }).collect();
        let stamp = |db: &Path| ["", "-wal"].map(|end| std::fs::metadata(format!("{}{end}", db.to_string_lossy())).and_then(|m| m.modified()).ok()).to_vec();
        let now = stamp(&h.t3);
        if now != self.t3.0 {
            if let Ok(t) = t3code(&h.t3) {
                self.t3 = (now, t);
            }
        }
        let stamp = stamp(&h.opencode);
        if stamp != self.opencode.0 {
            // a schema we don't know, or busy: what was read before stays
            if let Ok(logs) = opencode(&h.opencode) {
                self.opencode = (stamp, logs);
            }
        }
        self.looked = Some(Instant::now());
    }

    fn logs(&self) -> impl Iterator<Item = &Log> {
        self.files.values().map(|f| &f.3).chain(&self.opencode.1).chain(&self.t3.1.chats)
    }

    /// The chats themselves: no helpers, and none that ran for one in T3 Code.
    fn chats(&self) -> impl Iterator<Item = &Log> {
        self.logs().filter(|l| !l.helper && !self.t3.1.of.contains_key(&l.id))
    }

    fn title(&self, l: &Log) -> String {
        let first = || l.said.iter().find(|s| s.user).map(|s| s.text.as_str());
        line(self.names.get(&l.id).map(String::as_str).filter(|n| !n.is_empty()).or(Some(l.title.as_str()).filter(|t| !t.is_empty())).or_else(first).unwrap_or_default())
    }
}

/// One thing on the page of a chat: what a person wrote, what the agent said, a step it took, or what went wrong.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: &'static str, // you, ai, step, bad
    pub at: u64,
    pub text: String,
}

impl Entry {
    pub fn new(kind: &'static str, at: u64, text: impl Into<String>) -> Entry {
        Entry { kind, at, text: text.into() }
    }

    pub fn json(&self) -> Value {
        match self.kind {
            "ai" => json!({ "k": "ai", "text": self.text, "html": crate::agents::html(&self.text) }),
            k => json!({ "k": k, "text": cut(&self.text, 6000) }),
        }
    }
}

/// A chat, without its text.
pub struct One {
    pub tool: &'static str,
    pub id: String,
    pub dir: PathBuf,
    pub title: String,
    /// Open somewhere: is it at work?
    pub live: Option<bool>,
    log: Option<PathBuf>,
}

/// What a step was, in a few words.
fn step(name: &str, input: &Value) -> Option<String> {
    let get = |k: &[&str]| k.iter().find_map(|k| input[*k].as_str()).map(line).filter(|s| !s.is_empty());
    let file = || ["file_path", "filePath", "path", "notebook_path", "fileName"].iter().find_map(|k| input[*k].as_str()).map(|p| line(p.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(p))).filter(|s| !s.is_empty());
    let low = name.to_ascii_lowercase();
    Some(match low.as_str() {
        "read" | "view" | "view_image" => f("Read {0}", &[&file()?]),
        "edit" | "write" | "multiedit" | "notebookedit" | "patch" | "file_change" => f("Changed {0}", &[&file().unwrap_or_else(|| t("files").into())]),
        "apply_patch" => {
            let files: Vec<String> = input.as_str().or(input["patchText"].as_str()).unwrap_or_default().lines().filter_map(|l| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|m| l.strip_prefix(m))).map(|p| p.trim().rsplit(['/', '\\']).next().unwrap_or(p).to_string()).collect();
            f("Changed {0}", &[&if files.is_empty() { t("files").to_string() } else { files.join(", ") }])
        }
        "grep" | "glob" | "search" | "file_search" | "list" | "ls" => f("Searched for {0}", &[&get(&["pattern", "query", "path"])?]),
        "websearch" | "web_search" | "webfetch" | "web_fetch" => f("Looked up {0}", &[&get(&["query", "url", "pattern"])?]),
        "task" | "agent" | "subagent" | "delegate_task" => f("Gave a part to another agent: {0}", &[&get(&["description", "title", "task"]).unwrap_or_default()]),
        "todowrite" | "toolsearch" | "update_plan" | "thinking" => return None,
        _ => match get(&["description"]).or_else(|| get(&["command", "cmd", "input"])).or_else(|| input["command"].as_array().map(|a| line(&a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")))).or_else(|| input.as_str().map(line)) {
            Some(c) => c,
            None => f("Used {0}", &[&low.rsplit("__").next().unwrap_or(&low).replace('_', " ")]),
        },
    })
}

/// The entries in one line of a log.
fn entries_in(tool: &str, v: &Value, out: &mut Vec<Entry>) {
    let at = seconds(v["timestamp"].as_str().unwrap_or_default());
    let you = |s: &str| typed(s).map(|s| Entry::new("you", at, s));
    let ai = |s: &str| (!s.trim().is_empty()).then(|| Entry::new("ai", at, s.trim()));
    if tool == CLAUDE {
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("user") if v["isMeta"] != true && v["isCompactSummary"] != true && v["promptSource"] != "system" && v["isSidechain"] != true => out.extend(you(&text(content))),
            Some("assistant") if v["isSidechain"] != true => {
                let said = text(content);
                if v["isApiErrorMessage"] == true {
                    out.push(Entry::new("bad", at, said));
                } else {
                    out.extend(ai(&said));
                }
                out.extend(content.as_array().into_iter().flatten().filter(|p| p["type"] == "tool_use").filter_map(|u| step(u["name"].as_str()?, &u["input"])).map(|s| Entry::new("step", at, s)));
            }
            _ => {}
        }
        return;
    }
    let p = &v["payload"];
    if v["type"] != "response_item" {
        return;
    }
    match p["type"].as_str() {
        Some("message") if p["role"] == "user" => out.extend(you(&text(&p["content"]))),
        Some("message") if p["role"] == "assistant" => out.extend(ai(&text(&p["content"]))),
        Some("custom_tool_call") => out.extend(step(p["name"].as_str().unwrap_or_default(), &p["input"]).map(|s| Entry::new("step", at, s))),
        Some("function_call") => {
            let a: Value = p["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
            out.extend(step(p["name"].as_str().unwrap_or_default(), &a).map(|s| Entry::new("step", at, s)));
        }
        _ => {}
    }
}

/// The last entries of a T3 Code thread.
fn t3_entries(db: &Path, id: &str, max: usize) -> rusqlite::Result<Vec<Entry>> {
    let c = database(db)?;
    let mut st = c.prepare("SELECT type, payload_json ->> '$.startedAt', payload_json ->> '$.text', payload_json ->> '$.toolName', payload_json -> '$.input', coalesce(payload_json ->> '$.fileName', payload_json ->> '$.patterns[0]', payload_json ->> '$.pattern', payload_json ->> '$.title'), payload_json ->> '$.failure.message', payload_json ->> '$.description', status
        FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 AND type IN ('user_message', 'assistant_message', 'command_execution', 'file_change', 'file_search', 'web_search', 'dynamic_tool', 'subagent', 'error') ORDER BY ordinal DESC LIMIT ?2")?;
    let mut rows = st.query(rusqlite::params![id, max as i64])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let s = |i: usize| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
        let (kind, at) = (s(0)?, seconds(&s(1)?));
        let e = match kind.as_str() {
            "user_message" => typed(&s(2)?).map(|t| Entry::new("you", at, t)),
            "assistant_message" => Some(s(2)?).filter(|t| !t.trim().is_empty()).map(|t| Entry::new("ai", at, t)),
            "error" => Some(Entry::new("bad", at, s(6)?)),
            k => {
                let input: Value = serde_json::from_str(&s(4)?).unwrap_or_default();
                let (name, input) = match k {
                    "dynamic_tool" => (s(3)?, input),
                    "command_execution" => { let d = s(7)?; ("command".into(), if d.is_empty() { json!({ "command": input }) } else { json!({ "description": d }) }) }
                    k => (k.to_string(), json!({ "fileName": s(5)?, "pattern": s(5)?, "title": s(5)? })),
                };
                step(name.rsplit("__").next().unwrap_or(&name), &input).map(|t| Entry::new("step", at, t))
            }
        };
        out.extend(e);
    }
    out.reverse();
    Ok(out)
}

/// The last entries of an OpenCode session.
fn opencode_entries(db: &Path, id: &str, max: usize) -> rusqlite::Result<Vec<Entry>> {
    let c = database(db)?;
    let new: bool = c.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'session_v2'", [], |r| r.get(0))?;
    let sql = if new {
        "SELECT 'user', time_created, 'text', data ->> 'text', NULL, NULL, NULL FROM session_message WHERE type = 'user' AND session_id = ?1
         UNION ALL SELECT * FROM (SELECT 'assistant', time_created, type, data ->> 'text', data ->> '$.name', data -> '$.state.input', NULL FROM session_part WHERE session_id = ?1 AND type IN ('text', 'tool') ORDER BY time_created DESC LIMIT ?2) ORDER BY 2"
    } else {
        "SELECT * FROM (SELECT m.data ->> 'role', p.time_created, p.data ->> 'type', p.data ->> 'text', p.data ->> 'tool', p.data -> '$.state.input', p.data ->> 'synthetic' FROM part p JOIN message m ON m.id = p.message_id
         WHERE p.session_id = ?1 AND p.data ->> 'type' IN ('text', 'tool') ORDER BY p.time_created DESC LIMIT ?2) ORDER BY 2"
    };
    let mut st = c.prepare(sql)?;
    let mut rows = st.query(rusqlite::params![id, max as i64])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let (role, at, kind): (String, i64, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
        let (at, said) = (at as u64 / 1000, r.get::<_, Option<String>>(3)?.unwrap_or_default());
        out.extend(if kind == "tool" {
            let input: Value = serde_json::from_str(&r.get::<_, Option<String>>(5)?.unwrap_or_default()).unwrap_or_default();
            step(&r.get::<_, Option<String>>(4)?.unwrap_or_default(), &input).map(|s| Entry::new("step", at, s))
        } else if role == "user" {
            if r.get::<_, Option<String>>(6)?.is_some() { None } else { typed(&said).map(|s| Entry::new("you", at, s)) }
        } else {
            Some(Entry::new("ai", at, said.trim())).filter(|e| !e.text.is_empty())
        });
    }
    Ok(out)
}

impl One {
    /// What was said and done last, from the end of the log: a long one is hundreds of MB.
    pub fn entries(&self, bytes: u64) -> Vec<Entry> {
        const MAX: usize = 200;
        let h = homes();
        let mut out = match self.tool {
            T3 => t3_entries(&h.t3, &self.id, MAX).unwrap_or_default(),
            OPENCODE => opencode_entries(&h.opencode, &self.id, MAX).unwrap_or_default(),
            _ => {
                let Some(p) = &self.log else { return vec![] };
                let mut out = vec![];
                let packed = p.extension().is_some_and(|e| e == "zst");
                let b = if packed {
                    let mut b = vec![];
                    // shortcut: 200 MB unpacked at most, more is a broken or hostile file
                    let _ = std::fs::File::open(p).ok().and_then(|f| ruzstd::decoding::StreamingDecoder::new(BufReader::new(f)).ok()).map(|z| z.take(200 << 20).read_to_end(&mut b));
                    b
                } else {
                    crate::agents::tail(p, bytes)
                };
                // most lines are what tools answered
                for l in b.split(|c| *c == b'\n').filter(|l| memchr::memmem::find(l, b"\"tool_result\"").is_none() && memchr::memmem::find(l, b"_call_output\"").is_none()) {
                    if let Ok(v) = serde_json::from_slice::<Value>(l) {
                        entries_in(self.tool, &v, &mut out);
                    }
                }
                out
            }
        };
        out.drain(..out.len().saturating_sub(MAX));
        out
    }
}

/// What a run is doing, from what it printed or its database: nothing else is read, the empty bar asks for this.
pub fn latest(tool: &str, id: &str, out: &Path) -> Option<String> {
    let h = homes();
    let last = match tool {
        T3 => t3_entries(&h.t3, id, 5).ok()?.pop(),
        OPENCODE => opencode_entries(&h.opencode, id, 5).ok()?.pop(),
        _ => {
            let (b, mut all) = (crate::agents::tail(out, 200_000), vec![]);
            for v in b.split(|c| *c == b'\n').filter_map(|l| serde_json::from_slice::<Value>(l).ok()) {
                let i = &v["item"];
                match i["type"].as_str() {
                    Some("command_execution") => all.extend(step("shell", i).map(|s| Entry::new("step", 0, s))),
                    Some("agent_message") => all.extend(i["text"].as_str().map(|s| Entry::new("ai", 0, s))),
                    _ if tool == CLAUDE => entries_in(CLAUDE, &v, &mut all),
                    _ => {}
                }
            }
            all.pop()
        }
    }?;
    Some(if last.kind == "you" { t("Thinking…").into() } else { line(&last.text.replace(['*', '`', '#'], "")) })
}

/// The models T3 Code was used with, the latest first: (provider, model, options).
pub fn t3_models() -> Vec<(String, String, Vec<String>)> {
    let read = || -> rusqlite::Result<Vec<(String, String, Vec<String>)>> {
        let c = database(&homes().t3)?;
        let mut st = c.prepare("SELECT payload_json -> '$.modelSelection' FROM orchestration_v2_projection_threads WHERE deleted_at IS NULL ORDER BY updated_at DESC LIMIT 200")?;
        let mut out: Vec<(String, String, Vec<String>)> = vec![];
        for s in st.query_map([], |r| r.get::<_, Option<String>>(0))?.flatten().flatten() {
            let v: Value = serde_json::from_str(&s).unwrap_or_default();
            let (Some(p), Some(m)) = (v["instanceId"].as_str(), v["model"].as_str()) else { continue };
            if !out.iter().any(|o| o.0 == p && o.1 == m) {
                let options = v["options"].as_array().into_iter().flatten().filter_map(|o| Some(format!("{}={}", o["id"].as_str()?, o["value"].as_str().map(str::to_string).unwrap_or_else(|| o["value"].to_string())))).collect();
                out.push((p.into(), m.into(), options));
            }
        }
        Ok(out)
    };
    read().unwrap_or_default()
}

pub fn codex_models() -> Vec<String> {
    let v: Value = std::fs::read_to_string(homes().codex.join("models_cache.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    v["models"].as_array().into_iter().flatten().filter(|m| m["visibility"] == "list").filter_map(|m| Some(m["slug"].as_str()?.to_string())).take(6).collect()
}

/// How the thread's last run ended, for a message sent at `since`; None: it hasn't. An error: there's nothing about that message (yet).
pub fn t3_state(id: &str, since: u64) -> Result<Option<(&'static str, String)>, String> {
    let read = || -> rusqlite::Result<(String, String)> {
        let c = database(&homes().t3)?;
        let (status, at, end): (String, String, Option<String>) = c.query_row("SELECT status, requested_at, completed_at FROM orchestration_v2_projection_runs WHERE thread_id = ?1 ORDER BY ordinal DESC LIMIT 1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        if seconds(&at) < since {
            // that's the one before. Still going: the message waits, or went into it. Ended after the message: wait a moment for the next one
            let end = end.map_or(0, |e| seconds(&e));
            if end > 0 && end < since {
                return Ok(("missing".into(), String::new()));
            }
            if end == 0 || end + 5 > crate::now() {
                return Ok(("queued".into(), String::new()));
            }
        }
        let why = if status == "failed" { c.query_row("SELECT payload_json ->> '$.failure.message' FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 AND type = 'error' ORDER BY ordinal DESC LIMIT 1", [id], |r| r.get::<_, Option<String>>(0)).ok().flatten().unwrap_or_default() } else { String::new() };
        Ok((status, why))
    };
    let (status, why) = read().map_err(|e| e.to_string())?;
    Ok(match status.as_str() {
        "completed" => Some(("done", String::new())),
        "failed" => Some(("fail", line(&why))),
        "interrupted" | "cancelled" => Some(("stop", String::new())),
        "missing" => return Err(t("T3 Code didn't take the message").into()),
        _ => None,
    })
}

fn database(db: &Path) -> rusqlite::Result<rusqlite::Connection> {
    use rusqlite::OpenFlags;
    let c = rusqlite::Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(Duration::from_millis(500))?;
    Ok(c)
}

fn t3code(db: &Path) -> rusqlite::Result<T3Code> {
    let mut t = T3Code::default();
    if !db.is_file() {
        return Ok(t);
    }
    let c = database(db)?;
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut st = c.prepare("SELECT t.thread_id, t.title, coalesce(t.payload_json ->> '$.worktreePath', p.workspace_root, ''), t.updated_at, coalesce(t.payload_json ->> '$.lineage.relationshipToParent', '') = 'subagent'
        FROM orchestration_v2_projection_threads t LEFT JOIN projection_projects p ON p.project_id = t.project_id WHERE t.deleted_at IS NULL")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        at.insert(id.clone(), t.chats.len());
        t.chats.push(Log { tool: T3, id, title: r.get(1)?, cwd: r.get::<_, String>(2)?.into(), at: seconds(&r.get::<_, String>(3)?), task: r.get(4)?, ..Default::default() });
    }
    let mut st = c.prepare("SELECT thread_id, role, created_at, payload_json ->> '$.text' FROM orchestration_v2_projection_messages ORDER BY created_at")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        if let (Some(&i), Some(s)) = (at.get(&r.get::<_, String>(0)?), r.get::<_, Option<String>>(3)?) {
            t.chats[i].say(seconds(&r.get::<_, String>(2)?), r.get::<_, String>(1)? == "user", &s);
        }
    }
    let mut st = c.prepare("SELECT thread_id, payload_json ->> '$.nativeThreadRef.nativeId' FROM orchestration_v2_projection_provider_threads WHERE thread_id IS NOT NULL")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        if let (Some(&i), Some(native)) = (at.get(&r.get::<_, String>(0)?), r.get::<_, Option<String>>(1)?) {
            t.of.insert(native, i);
        }
    }
    let mut st = c.prepare("SELECT thread_id FROM orchestration_v2_projection_runs WHERE status = 'running'")?;
    t.busy = st.query_map([], |r| r.get(0))?.flatten().collect();
    Ok(t)
}

/// The program that opens t3code:// links. It has none for a single chat yet.
fn t3_app() -> Option<String> {
    #[cfg(windows)]
    {
        let c: String = winreg::RegKey::predef(winreg::enums::HKEY_CLASSES_ROOT).open_subkey(r"t3code\shell\open\command").ok()?.get_value("").ok()?;
        // with or without quotes around it
        match c.strip_prefix('"') {
            Some(c) => c.split('"').next().map(str::to_string),
            None => c.to_lowercase().find(".exe").and_then(|end| c.get(..end + 4)).map(str::to_string),
        }
    }
    #[cfg(not(windows))]
    None
}

/// OpenCode keeps everything in one database, whose tables were renamed at some point.
fn opencode(db: &Path) -> rusqlite::Result<Vec<Log>> {
    if !db.is_file() {
        return Ok(vec![]);
    }
    let c = database(db)?;
    let new: bool = c.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'session_v2'", [], |r| r.get(0))?;
    let (session, users, parts) = if new {
        ("session_v2", "SELECT session_id, time_created, data ->> 'text' FROM session_message WHERE type = 'user'",
         "SELECT session_id, time_created, type, data ->> 'text', data ->> '$.name', data ->> '$.state.input.path', data ->> '$.state.input.command' FROM session_part WHERE type IN ('text', 'tool') ORDER BY time_created")
    } else {
        ("session", "SELECT p.session_id, p.time_created, p.data ->> 'text' FROM part p JOIN message m ON m.id = p.message_id WHERE m.data ->> 'role' = 'user' AND p.data ->> 'type' = 'text' AND p.data ->> 'synthetic' IS NULL",
         "SELECT p.session_id, p.time_created, p.data ->> 'type', p.data ->> 'text', p.data ->> 'tool', p.data ->> '$.state.input.filePath', p.data ->> '$.state.input.command' FROM part p JOIN message m ON m.id = p.message_id WHERE m.data ->> 'role' = 'assistant' AND p.data ->> 'type' IN ('text', 'tool') ORDER BY p.time_created")
    };
    let mut logs: HashMap<String, Log> = HashMap::new();
    let mut parent: HashMap<String, String> = HashMap::new();
    let mut st = c.prepare(&format!("SELECT id, parent_id, directory, title, time_updated FROM {session}"))?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        if let Some(p) = r.get::<_, Option<String>>(1)? {
            parent.insert(id.clone(), p);
        }
        logs.insert(id.clone(), Log { tool: OPENCODE, id, cwd: r.get::<_, String>(2)?.into(), title: r.get::<_, Option<String>>(3)?.unwrap_or_default(), at: r.get::<_, i64>(4)? as u64 / 1000, ..Default::default() });
    }
    let mut st = c.prepare(users)?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        if let (Some(l), Some(s)) = (logs.get_mut(&r.get::<_, String>(0)?), r.get::<_, Option<String>>(2)?) {
            l.say(r.get::<_, i64>(1)? as u64 / 1000, true, &s);
        }
    }
    let mut st = c.prepare(parts)?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let Some(l) = logs.get_mut(&r.get::<_, String>(0)?) else { continue };
        let at = r.get::<_, i64>(1)? as u64 / 1000;
        if r.get::<_, String>(2)? == "text" {
            l.say(at, false, &r.get::<_, Option<String>>(3)?.unwrap_or_default());
            continue;
        }
        let (name, path, command): (Option<String>, Option<String>, Option<String>) = (r.get(4)?, r.get(5)?, r.get(6)?);
        match (name.as_deref(), path) {
            (Some("edit" | "write" | "multiedit"), Some(p)) => l.wrote(at, &p),
            _ => if let Some(c) = command { l.ran(at, &c.into()) },
        }
    }
    Ok(logs.into_values().map(|mut l| {
        l.said.sort_by_key(|s| s.at);
        // a helper of a helper belongs to the chat at the top
        let mut top = l.id.clone();
        for _ in 0..10 {
            let Some(p) = parent.get(&top) else { break };
            top = p.clone();
        }
        l.helper = top != l.id;
        l.id = top;
        l
    }).collect())
}

/// Claude Code notes its open windows: chat → is it working right now?
fn open_now(claude: &Path) -> HashMap<String, bool> {
    std::fs::read_dir(claude.join("sessions")).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).filter_map(|e| {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
        alive(v["pid"].as_u64()? as u32).then_some(())?;
        Some((v["sessionId"].as_str()?.to_string(), v["status"] == "busy"))
    }).collect()
}

/// When process `pid` started, if it's still running. With the number it says which process it is.
pub fn born(pid: u32) -> Option<u64> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, FILETIME};
        use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        alive(pid).then_some(())?; // one that ended can still be asked for its times
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut t = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut t;
        let ok = GetProcessTimes(h, a, b, c, d).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64)
    }
    #[cfg(not(windows))]
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

fn alive(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return false };
        let running = WaitForSingleObject(h, 0) == windows::Win32::Foundation::WAIT_TIMEOUT;
        let _ = CloseHandle(h);
        running
    }
    #[cfg(not(windows))]
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Is `name` in there as a word of its own ("app.js" isn't in "myapp.json")? And did the command write it, with `> name`?
fn names(command: &str, name: &str) -> Option<bool> {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-');
    // only a path between the two, and a real `>`: not =>, ->, or one in quotes
    let into = |before: &str| {
        let sign = before.trim_end_matches(|c: char| c.is_alphanumeric() || "/\\._-:~${}".contains(c)).trim_end_matches(['"', '\'']).trim_end_matches(' ');
        sign.strip_suffix('>').is_some_and(|b| b.is_empty() || b.ends_with([' ', '\n', '>', '&', '1']))
    };
    command.match_indices(name).filter(|(i, _)| !part(command[..*i].chars().next_back()) && !part(command[i + name.len()..].chars().next())).map(|(i, _)| into(&command[..i])).max()
}

/// Where the words are in `s`, close to its start so a narrow row shows them, without Markdown's signs.
fn around(s: &str, words: &[String]) -> String {
    let s = s.replace("**", "").replace('`', "").split_whitespace().collect::<Vec<_>>().join(" ");
    let low = s.to_ascii_lowercase();
    let at = words.iter().filter_map(|w| low.find(w.as_str())).min().unwrap_or(0);
    let from = cut(&s, at.saturating_sub(20)).rfind(' ').map_or(0, |i| i + 1);
    format!("{}{}", if from > 0 { "…" } else { "" }, crate::content::snippet(&s[from..], words))
}

fn row(title: String, l: &Log, more: &str, live: Option<bool>) -> Item {
    let project = l.cwd.file_name().unwrap_or(l.cwd.as_os_str()).to_string_lossy();
    let mut sub = vec![l.tool.to_string(), project.into_owned()];
    if live == Some(false) {
        sub.insert(0, t("Open now").into());
    }
    sub.push(more.into());
    sub.retain(|s| !s.is_empty());
    Item { group: (if live == Some(true) { "Working now" } else { "Chats" }).into(), icon: icon(l.tool), data: json!({ "live": live }), ..item("chat", title, sub.join(" · "), format!("{}:{}", l.tool, l.id), 0) }
}

/// A website with the tool's logo, or its program. Nothing for no tool.
pub fn icon(tool: &str) -> String {
    match tool {
        CLAUDE => "https://claude.ai".into(),
        CODEX => "https://chatgpt.com/codex".into(),
        OPENCODE => "https://opencode.ai".into(),
        "" => String::new(),
        _ => t3_app().unwrap_or_default(),
    }
}

impl Chats {
    /// `before`: what the file was called earlier, for when `q` is a file.
    pub fn items(&self, q: &str, max: usize, excluded: &[PathBuf], before: impl Fn(&Path) -> Vec<PathBuf>) -> Vec<Item> {
        let h = homes();
        let mut s = self.0.lock().unwrap();
        s.look(&h);
        let live = s.live(&h);
        let mut out = if Path::new(q).is_absolute() {
            let p = Path::new(q);
            let mut all = before(p);
            all.push(p.into());
            s.changed(&all, p.is_dir(), max, excluded, &live)
        } else {
            s.find(q, max, excluded, &live)
        };
        drop(s);
        for i in out.iter_mut().filter(|i| i.data["live"] == true) {
            if let Some(d) = i.path.split_once(':').and_then(|(tool, id)| self.doing(tool, id)) {
                i.sub = [i.sub.split(" · ").nth(1).unwrap_or_default(), &d].join(" · ");
            }
        }
        out
    }

    /// For when nothing was found.
    pub fn nothing(q: &str) -> Item {
        let (title, sub) = match () {
            _ if !any() => ("No AI chats on this PC", "Seek finds the ones from Claude Code, Codex, OpenCode and T3 Code"),
            _ if Path::new(q).is_absolute() => ("No AI chat changed this", "As far as Claude Code, Codex, OpenCode and T3 Code noted"),
            _ => ("No matches", ""),
        };
        item("info", t(title), t(sub), "", 0)
    }

    pub fn find_one(&self, path: &str) -> Result<One, String> {
        let h = homes();
        let mut s = self.0.lock().unwrap();
        s.look(&h);
        let l = s.chats().find(|l| path.split_once(':') == Some((l.tool, &l.id))).ok_or_else(|| t("That chat is gone").to_string())?;
        let log = s.files.iter().find(|(_, f)| f.3.id == l.id && f.3.tool == l.tool && !f.3.helper).map(|(p, _)| p.clone());
        Ok(One { tool: l.tool, id: l.id.clone(), dir: l.cwd.clone(), title: s.title(l), live: s.live(&h).get(&l.id).copied(), log })
    }

    /// What a chat is doing right now.
    pub fn doing(&self, tool: &str, id: &str) -> Option<String> {
        let last = self.find_one(&format!("{tool}:{id}")).ok()?.entries(150_000).pop()?;
        Some(match last.kind {
            "you" => t("Thinking…").into(),
            _ => line(&last.text.replace(['*', '`', '#'], "")),
        })
    }

    /// Nobody asked for two minutes: forget the text. True if there was some.
    pub fn tidy(&self) -> bool {
        let Ok(mut s) = self.0.try_lock() else { return false };
        let old = s.used.is_some_and(|t| t.elapsed() > Duration::from_secs(120));
        if old {
            *s = State::default();
        }
        old
    }

    /// The projects the chats were about, latest first.
    pub fn projects(&self, excluded: &[PathBuf]) -> Vec<PathBuf> {
        let mut s = self.0.lock().unwrap();
        s.look(&homes());
        let mut logs: Vec<&Log> = s.chats().filter(|l| !l.task && l.said.iter().any(|m| m.user)).collect();
        logs.sort_by_key(|l| std::cmp::Reverse(l.at));
        let mut seen = HashSet::new();
        let mut projects: Vec<PathBuf> = logs.iter().map(|l| &l.cwd).filter(|d| seen.insert(key(d)) && d.is_absolute() && !d.to_string_lossy().starts_with(r"\\") && d.is_dir() && !crate::files::inside(d, excluded)).take(12).cloned().collect();
        projects.sort_by_key(|d| !d.ancestors().any(|a| a.join(".git").exists())); // the tools make folders for loose chats too
        projects
    }

    /// For another agent to go on with: (folder, title, what was said last and which files it wrote).
    pub fn story(&self, path: &str) -> Result<(PathBuf, String, String), String> {
        let mut s = self.0.lock().unwrap();
        s.look(&homes());
        let l = s.chats().find(|l| path.split_once(':') == Some((l.tool, &l.id))).ok_or("That chat is gone")?;
        let own = |o: &&Log| (o.tool, &o.id) == (l.tool, &l.id) || s.t3.1.of.get(&o.id).is_some_and(|&i| s.t3.1.chats[i].id == l.id);
        let mut wrote: Vec<(u64, &str)> = s.logs().filter(own).flat_map(|o| &o.did).filter(|d| d.wrote).map(|d| (d.at, d.what.as_str())).collect();
        wrote.sort_by_key(|w| std::cmp::Reverse(w.0));
        let mut seen = HashSet::new();
        wrote.retain(|w| seen.insert(w.1));
        // the first request, then the end of the chat, each cut: the new agent can't read for hours
        let from = l.said.len().saturating_sub(30);
        let first = l.said.iter().position(|m| m.user).filter(|&i| i < from);
        let said = first.into_iter().chain(from..l.said.len()).map(|i| &l.said[i]).map(|m| {
            let short = cut(&m.text, if m.user { 3000 } else { 1500 });
            format!("{}: {short}{}\n\n", if m.user { "Person" } else { "Agent" }, if short.len() < m.text.len() { " […]" } else { "" })
        });
        let mut out: String = said.collect();
        if !wrote.is_empty() {
            out += "Files it wrote, latest first:\n";
            wrote.iter().take(40).for_each(|w| out += &format!("- {}\n", w.1));
        }
        Ok((l.cwd.clone(), s.title(l), format!("It was a chat in {}.\n\n{out}", l.tool)))
    }

    /// (its folder, the command that goes on with it, the chat's id) of a row's `path`. Only what's in the logs is run.
    fn known(&self, path: &str) -> Result<(PathBuf, &'static str, String), String> {
        let mut s = self.0.lock().unwrap();
        s.look(&homes());
        let l = s.chats().find(|l| path.split_once(':') == Some((l.tool, &l.id))).ok_or("That chat is gone")?;
        // it becomes part of a command
        if l.tool != T3 && (l.id.is_empty() || !l.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || l.id.starts_with('-')) {
            return Err("That chat has a name Seek can't pass on".into());
        }
        Ok((l.cwd.clone(), l.tool, l.id.clone()))
    }

    pub fn folder(&self, path: &str) -> Result<PathBuf, String> {
        self.known(path).map(|k| k.0)
    }

    pub fn command(&self, path: &str) -> Result<String, String> {
        let (_, tool, id) = self.known(path)?;
        if tool == T3 { Err("T3 Code has no command for this".into()) } else { Ok(command(tool, &id).1) }
    }

    pub fn resume(&self, path: &str) -> Result<(), String> {
        let (dir, tool, id) = self.known(path)?;
        if tool == T3 {
            return crate::actions::open(&t3_app().ok_or_else(|| f("{0} isn't installed, or not on the PATH", &[tool]))?);
        }
        let (name, command) = command(tool, &id);
        let Some(program) = program(name) else {
            // the desktop app opens its chats by link
            #[cfg(windows)]
            if tool == CODEX && winreg::RegKey::predef(winreg::enums::HKEY_CLASSES_ROOT).open_subkey("codex").is_ok() {
                return crate::actions::open(&format!("codex://threads/{id}"));
            }
            return Err(f("{0} isn't installed, or not on the PATH", &[tool]));
        };
        if !dir.is_dir() {
            return Err(f("The folder of this chat is gone: {0}", &[&dir.to_string_lossy()]));
        }
        crate::actions::terminal(&dir, Some(&command.replacen(name, &program, 1)))
    }
}

fn command(tool: &str, id: &str) -> (&'static str, String) {
    match tool {
        CLAUDE => ("claude", format!("claude --resume {id}")),
        CODEX => ("codex", format!("codex resume {id}")),
        _ => ("opencode", format!("opencode --session {id}")),
    }
}

/// `name` as the terminal should call it: npm's .ps1 files don't run on a PC that forbids scripts, the .cmd next to them does.
fn program(name: &str) -> Option<String> {
    Some(on_path(name)?.file_name()?.to_string_lossy().into_owned())
}

pub fn on_path(name: &str) -> Option<PathBuf> {
    let names = if cfg!(windows) { vec![format!("{name}.exe"), format!("{name}.cmd")] } else { vec![name.to_string()] };
    let path = std::env::var_os("PATH")?;
    names.iter().flat_map(|n| std::env::split_paths(&path).map(move |d| d.join(n))).find(|p| p.is_file())
}

/// The tool's command line program. T3 Code keeps its own, and its copy of Codex, in its folder.
pub fn program_path(tool: &str) -> Option<PathBuf> {
    let t3 = dirs::home_dir()?.join(".t3");
    let exe = |n: &str| if cfg!(windows) { format!("{n}.exe") } else { n.to_string() };
    match tool {
        T3 => Some(t3.join(if cfg!(windows) { "bin/t3.cmd" } else { "bin/t3" })).filter(|p| p.is_file()).or_else(|| on_path("t3")),
        CODEX => on_path("codex").or_else(|| {
            let mut all: Vec<PathBuf> = std::fs::read_dir(t3.join("tools/codex")).ok()?.flatten().map(|d| d.path().join("bin").join(exe("codex"))).filter(|p| p.is_file()).collect();
            all.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
            all.pop()
        }),
        _ => on_path(command(tool, "").0),
    }
}

impl State {
    fn live(&self, h: &Homes) -> HashMap<String, bool> {
        let mut live = open_now(&h.claude);
        live.extend(self.t3.1.busy.iter().map(|id| (id.clone(), true)));
        live
    }

    fn find(&self, q: &str, max: usize, excluded: &[PathBuf], live: &HashMap<String, bool>) -> Vec<Item> {
        let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_string).collect();
        let now = crate::now();
        let mut hits: Vec<(u8, u64, &Log, Option<&Said>)> = self.chats().filter(|l| !(l.task && words.is_empty()) && l.said.iter().any(|s| s.user) && !crate::files::inside(&l.cwd, excluded)).filter_map(|l| {
            let name = format!("{} {} {}", self.title(l), l.cwd.to_string_lossy(), l.tool).to_lowercase();
            if words.iter().all(|w| name.contains(w)) {
                return Some((2, l.at, l, None));
            }
            // everything in one message beats the words being all over the chat
            let mut missing: Vec<&String> = words.iter().filter(|w| !name.contains(*w)).collect();
            let mut some = None;
            for s in l.said.iter().rev() {
                let low = s.text.to_lowercase();
                if words.iter().all(|w| low.contains(w)) {
                    return Some((1, l.at, l, Some(s)));
                }
                let before = missing.len();
                missing.retain(|w| !low.contains(*w));
                if missing.len() < before {
                    some = some.or(Some(s));
                }
            }
            missing.is_empty().then_some((0, l.at, l, some))
        }).collect();
        hits.sort_by_key(|h| std::cmp::Reverse((h.0, h.1)));
        hits.into_iter().take(max).map(|(_, at, l, s)| {
            let more = s.map_or_else(|| crate::clip::ago(Duration::from_secs(now.saturating_sub(at))), |s| around(&s.text, &words));
            row(self.title(l), l, &more, live.get(&l.id).copied())
        }).collect()
    }

    /// The chats that wrote one of these files (one file and its earlier names), by what they were asked to do.
    fn changed(&self, files: &[PathBuf], dir: bool, max: usize, excluded: &[PathBuf], live: &HashMap<String, bool>) -> Vec<Item> {
        if files.last().is_some_and(|f| crate::files::inside(f, excluded)) {
            return vec![];
        }
        let keys: Vec<PathBuf> = files.iter().map(|f| key(f).into()).collect();
        let short: Vec<String> = keys.iter().filter_map(|k| Some(k.file_name()?.to_string_lossy().into_owned())).collect();
        let main: HashMap<(&str, &str), &Log> = self.chats().map(|l| ((l.tool, l.id.as_str()), l)).collect();
        // (chat, the message it was for) → (wrote it, when)
        let mut hits: HashMap<(&str, &str, usize), (bool, u64)> = HashMap::new();
        for l in self.logs() {
            let Some(chat) = self.t3.1.of.get(&l.id).map(|&i| &self.t3.1.chats[i]).or(main.get(&(l.tool, l.id.as_str())).copied()).filter(|c| !crate::files::inside(&c.cwd, excluded)) else { continue };
            let here = !dir && keys.iter().any(|k| k.starts_with(key(&l.cwd)));
            for d in &l.did {
                let wrote = if d.wrote { crate::files::inside(Path::new(&d.what), &keys).then_some(true) } else if here { short.iter().filter_map(|n| names(&d.what, n)).max() } else { None };
                if let Some(wrote) = wrote {
                    // the last thing asked before it
                    let asked = chat.said.iter().rposition(|s| s.user && s.at <= d.at).unwrap_or(0);
                    let e = hits.entry((chat.tool, &chat.id, asked)).or_default();
                    *e = (e.0 | wrote, if wrote || !e.0 { e.1.max(d.at) } else { e.1 });
                }
            }
        }
        let mut hits: Vec<_> = hits.into_iter().map(|((tool, id, asked), (wrote, at))| (wrote, at, main[&(tool, id)], asked)).collect();
        hits.sort_by_key(|h| std::cmp::Reverse((h.0, h.1)));
        // looking at a file is a command too: one row a chat for those, and none for a chat that wrote it
        let mut seen = HashSet::new();
        hits.retain(|h| seen.insert((h.2.tool, &h.2.id)) || h.0);
        let now = crate::now();
        hits.into_iter().take(max).map(|(wrote, at, l, asked)| {
            let ago = crate::clip::ago(Duration::from_secs(now.saturating_sub(at)));
            let title = l.said.get(asked).filter(|s| s.user).map_or_else(|| self.title(l), |s| line(&s.text));
            row(title, l, &f(if wrote { "Changed it {0}" } else { "Used it in a command {0}" }, &[&ago]), live.get(&l.id).copied())
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, lines: &[Value]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    }

    #[test]
    fn reads_all_three() {
        let dir = std::env::temp_dir().join(format!("seek-chats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let h = Homes { claude: dir.join("claude"), codex: dir.join("codex"), opencode: dir.join("opencode.db"), t3: dir.join("t3.db") };
        let work = dir.join("shop");
        let cwd = work.to_string_lossy();
        let (cart, pay) = (work.join("Cart.js"), work.join("pay.js"));
        let at = |m: u32| format!("2027-01-01T10:{m:02}:00.500Z");

        let log = h.claude.join("projects/shop/aaa-1.jsonl");
        write(&log, &[
            json!({ "type": "user", "cwd": cwd, "timestamp": at(0), "message": { "role": "user", "content": "<system-reminder>be nice</system-reminder>\nfix the discount bug" } }),
            json!({ "type": "user", "cwd": cwd, "timestamp": at(0), "isMeta": true, "message": { "role": "user", "content": "zebra from the tool" } }),
            json!({ "type": "assistant", "cwd": cwd, "timestamp": at(1), "message": { "role": "assistant", "content": [{ "type": "text", "text": "The rounding was wrong" }, { "type": "tool_use", "name": "Edit", "input": { "file_path": cart.to_string_lossy() } }] } }),
            json!({ "type": "user", "cwd": cwd, "timestamp": at(2), "message": { "role": "user", "content": [{ "type": "tool_result", "content": "zebra" }] } }),
            json!({ "type": "custom-title", "customTitle": "Discounts" }),
        ]);
        write(&h.claude.join("projects/shop/aaa-1/subagents/agent-x.jsonl"), &[
            json!({ "type": "assistant", "cwd": cwd, "timestamp": at(1), "message": { "content": [{ "type": "tool_use", "name": "Write", "input": { "file_path": pay.to_string_lossy() } }] } }),
        ]);
        write(&h.codex.join("sessions/2027/01/01/rollout-b.jsonl"), &[
            json!({ "type": "session_meta", "timestamp": at(5), "payload": { "id": "bbb-2", "cwd": cwd, "source": "cli" } }),
            json!({ "type": "response_item", "timestamp": at(5), "payload": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "<environment_context>zebra" }] } }),
            json!({ "type": "response_item", "timestamp": at(6), "payload": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "make the cart faster" }] } }),
            json!({ "type": "response_item", "timestamp": at(7), "payload": { "type": "custom_tool_call", "name": "apply_patch", "input": "*** Begin Patch\n*** Update File: Cart.js\n@@" } }),
            json!({ "type": "response_item", "timestamp": at(8), "payload": { "type": "function_call", "name": "shell", "arguments": json!({ "command": ["cat", "pay.js"] }).to_string() } }),
        ]);
        let c = rusqlite::Connection::open(&h.opencode).unwrap();
        c.execute_batch("CREATE TABLE session(id, parent_id, directory, title, time_updated); CREATE TABLE message(id, data); CREATE TABLE part(message_id, session_id, time_created, data);").unwrap();
        c.execute("INSERT INTO session VALUES ('ses_c', NULL, ?1, 'Colours', 1798800000000)", [&cwd]).unwrap();
        c.execute_batch(r#"INSERT INTO message VALUES ('m1', '{"role":"user"}'), ('m2', '{"role":"assistant"}');
            INSERT INTO part VALUES ('m1', 'ses_c', 1798800000000, '{"type":"text","text":"paint the cart green"}'), ('m2', 'ses_c', 1798800001000, '{"type":"tool","tool":"edit","state":{"input":{"filePath":"Cart.js"}}}');"#).unwrap();
        drop(c);

        let mut s = State::default();
        s.look(&h);
        let none = HashMap::new();
        let find = |s: &State, q: &str| s.find(q, 9, &[], &none).into_iter().map(|i| i.path).collect::<Vec<_>>();
        assert_eq!(find(&s, "").len(), 3, "the helper is no chat of its own");
        assert_eq!(find(&s, "discount bug"), ["Claude Code:aaa-1"]);
        assert_eq!(find(&s, "ROUNDING"), ["Claude Code:aaa-1"], "also by the answer");
        assert_eq!(find(&s, "cart faster"), ["Codex:bbb-2"]);
        assert!(find(&s, "zebra").is_empty(), "only what was said");
        assert_eq!(s.find("discounts", 9, &[], &none)[0].title, "Discounts");
        assert!(s.find("", 9, &[work.clone()], &none).is_empty(), "left out");

        let changed = |p: &[PathBuf], dir| s.changed(p, dir, 9, &[], &none).into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(changed(&[cart.clone()], false), ["paint the cart green", "make the cart faster", "fix the discount bug"]);
        assert_eq!(changed(&[pay.clone()], false), ["fix the discount bug", "make the cart faster"], "the helper's edit counts, a command comes after it");
        assert_eq!(changed(&[pay, work.join("new name.js")], false).len(), 2, "by its earlier name");
        assert_eq!(changed(&[work.clone()], true).len(), 3);
        assert!(changed(&[work.join("art.js")], false).is_empty());

        // it goes on: only the new line is read, and half a line waits
        let old = s.files[&log].0;
        let more = format!("{}\n{{\"type\":\"us", json!({ "type": "user", "timestamp": at(9), "message": { "content": "and the tax" } }));
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&log).unwrap(), more.as_bytes()).unwrap();
        s.looked = None;
        s.look(&h);
        assert_eq!(find(&s, "the tax"), ["Claude Code:aaa-1"]);
        assert_eq!((s.files[&log].0 - old) as usize, more.len() - "{\"type\":\"us".len());

        // T3 Code used the Claude Code chat for one of its own, and gave a task to another
        let c = rusqlite::Connection::open(&h.t3).unwrap();
        c.execute_batch(&format!(r#"CREATE TABLE projection_projects(project_id, workspace_root); INSERT INTO projection_projects VALUES ('p', '{cwd}');
            CREATE TABLE orchestration_v2_projection_threads(thread_id, project_id, title, updated_at, deleted_at, payload_json);
            INSERT INTO orchestration_v2_projection_threads VALUES ('t1', 'p', 'Shop', '{0}', NULL, '{{}}'), ('t2', 'p', 'Review', '{0}', NULL, '{{"lineage":{{"relationshipToParent":"subagent"}}}}');
            CREATE TABLE orchestration_v2_projection_messages(thread_id, role, created_at, payload_json);
            INSERT INTO orchestration_v2_projection_messages VALUES ('t1', 'user', '{0}', '{{"text":"please fix the discount"}}'), ('t2', 'user', '{0}', '{{"text":"[T3 Code: an agent sent this.] look at the shop"}}');
            CREATE TABLE orchestration_v2_projection_provider_threads(thread_id, payload_json); INSERT INTO orchestration_v2_projection_provider_threads VALUES ('t1', '{{"nativeThreadRef":{{"nativeId":"aaa-1"}}}}');
            CREATE TABLE orchestration_v2_projection_runs(thread_id, status); INSERT INTO orchestration_v2_projection_runs VALUES ('t1', 'running');"#, at(0))).unwrap();
        drop(c);
        s.looked = None;
        s.look(&h);
        let mut all = find(&s, "");
        all.sort();
        assert_eq!(all, ["Codex:bbb-2", "OpenCode:ses_c", "T3 Code:t1"], "listed once, by T3 Code, and its task isn't one of yours");
        assert_eq!(find(&s, "look at the shop"), ["T3 Code:t2"]);
        assert_eq!(s.changed(&[work.join("pay.js")], false, 9, &[], &none)[0].title, "please fix the discount");
        assert!(s.t3.1.busy.contains("t1"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn steps() {
        let long = format!("C:\\{}\\note.txt", "deep\\".repeat(60));
        for (name, input, is) in [("Read", json!({ "file_path": long }), "Read note.txt"), ("edit", json!({ "filePath": "/a/b.rs" }), "Changed b.rs"), ("shell", json!({ "command": ["cargo", "test"] }), "cargo test"),
            ("Bash", json!({ "command": "ls", "description": "List files" }), "List files"), ("apply_patch", json!("*** Begin Patch\n*** Update File: src/a.js\n@@"), "Changed a.js"), ("mcp__x__link_issue", json!({}), "Used link issue")] {
            assert_eq!(step(name, &input).as_deref(), Some(is));
        }
        assert_eq!(step("TodoWrite", &json!({})), None);
    }

    #[test]
    fn small_things() {
        assert_eq!(seconds("1970-01-02T00:00:01Z"), 86401);
        assert_eq!(seconds("2027-01-01T00:00:00.000Z"), 1798761600);
        assert_eq!(seconds("2024-02-29T12:00:00Z"), 1709208000);
        assert_eq!((names("cat src/app.js | head", "app.js"), names("cat myapp.js app.json", "app.js")), (Some(false), None));
        assert_eq!((names("cat > src/app.js <<e", "app.js"), names("echo 1 >>app.js; cat app.js", "app.js"), names("a > b; cat app.js", "app.js")), (Some(true), Some(true), Some(false)));
        for c in ["f(a=>/app.js/)", "x -> app.js", "log('>', 'app.js')", "a > b/ && cat app.js", "if (a > b) app.js"] {
            assert_eq!(names(c, "app.js"), Some(false), "{c}");
        }
        assert_eq!(names("cat > \"$s/ui/app.js\" <<'e'", "app.js"), Some(true));
        assert_eq!(around("one two three four five six **Seven** eight", &["seven".into()]), "…three four five six «Seven» eight");
        assert_eq!(cut("aé", 2), "a");
        for id in ["a; calc", "", "--help", "$(x)"] {
            let c = Chats::default();
            {
                let mut s = c.0.lock().unwrap();
                s.looked = Some(Instant::now());
                s.opencode.1 = vec![Log { tool: OPENCODE, id: id.into(), ..Default::default() }];
            }
            assert!(c.command(&format!("{OPENCODE}:{id}")).is_err(), "{id}");
        }
    }

    /// The chats on this PC, numbers only: cargo test --release live_chats -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_chats() {
        let c = Chats::default();
        for q in ["", "", "a", "storage weather", "zzzqqq"] {
            let t = Instant::now();
            let n = c.items(q, 40, &[], |_| vec![]).len();
            println!("{q:?}: {n} rows, {:?}", t.elapsed());
        }
        println!("{} projects, {} to ask", c.projects(&[]).len(), crate::agents::crew().len());
        for row in c.items("", 8, &[], |_| vec![]) {
            let (dir, title, story) = c.story(&row.path).unwrap();
            let t = Instant::now();
            let e = c.find_one(&row.path).unwrap().entries(1 << 20);
            let n = |k| e.iter().filter(|e| e.kind == k).count();
            println!("  page: {} you, {} ai, {} steps, {} bad in {:?}", n("you"), n("ai"), n("step"), n("bad"), t.elapsed());
            println!("{}: story of {} KB, {} files, titled: {}, folder there: {}", row.path.split(':').next().unwrap(), story.len() / 1024, story.lines().filter(|l| l.starts_with("- ")).count(), !title.is_empty(), dir.is_dir());
        }
        let s = c.0.lock().unwrap();
        for tool in [CLAUDE, CODEX, OPENCODE, T3] {
            let l: Vec<_> = s.logs().filter(|l| l.tool == tool).collect();
            println!("{tool}: {} logs, {} helpers, {} messages, {} edits, {} KB", l.len(), l.iter().filter(|l| l.helper).count(), l.iter().map(|l| l.said.len()).sum::<usize>(), l.iter().flat_map(|l| &l.did).filter(|d| d.wrote).count(),
                l.iter().map(|l| l.said.iter().map(|s| s.text.len()).sum::<usize>() + l.did.iter().map(|d| d.what.len()).sum::<usize>()).sum::<usize>() / 1024);
        }
    }
}
