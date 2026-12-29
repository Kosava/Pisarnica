//! Syntax highlighting, cleanly isolated behind `Highlighter`.
//!
//! * `syntect` is used for *parsing only*; scopes are mapped to a handful of
//!   `TokenClass`es and the UI picks colours from the user's palette.
//! * The (large) syntax set is deserialised on a background thread, so startup
//!   never waits for it. Until it is ready every line is simply "plain".
//! * Work per frame is bounded: per-line results are cached, parser state is
//!   checkpointed every `STRIDE` lines, and a jump far away from any checkpoint
//!   starts from a cold state instead of parsing the whole file.

use ropey::Rope;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

pub static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();

/// Load the bundled syntaxes off the UI thread, then call `on_ready` (from that thread).
pub fn load_in_background(on_ready: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name("syntax-loader".into())
        .spawn(move || {
            let _ = SYNTAXES.set(SyntaxSet::load_defaults_newlines());
            on_ready();
        })
        .ok();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenClass {
    Plain = 0,
    Comment = 1,
    String = 2,
    Number = 3,
    Keyword = 4,
    Function = 5,
    Type = 6,
    Constant = 7,
    Operator = 8,
    Special = 9,
}

const STRIDE: usize = 64;
const MAX_CATCHUP: usize = 3000;
const MAX_LINE_CHARS: usize = 4000;
const MAX_CACHE: usize = 6000;
/// Above this many characters highlighting is switched off for the document.
pub const MAX_HIGHLIGHT_CHARS: usize = 40_000_000;

type Classes = Rc<[u8]>;

struct Checkpoint {
    parse: ParseState,
    stack: ScopeStack,
}

pub struct Highlighter {
    enabled: bool,
    file_name: Option<String>,
    extension: Option<String>,
    resolved: bool,
    syntax: Option<&'static SyntaxReference>,
    checkpoints: Vec<Checkpoint>,
    resume: Option<(usize, ParseState, ScopeStack)>,
    cache: HashMap<usize, Classes>,
    empty: Classes,
}

impl Highlighter {
    pub fn new(path: Option<&Path>, enabled: bool) -> Self {
        let mut h = Highlighter {
            enabled,
            file_name: None,
            extension: None,
            resolved: false,
            syntax: None,
            checkpoints: Vec::new(),
            resume: None,
            cache: HashMap::new(),
            empty: Rc::from(Vec::<u8>::new()),
        };
        h.set_path(path);
        h
    }

    pub fn set_path(&mut self, path: Option<&Path>) {
        self.file_name = path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        self.extension = path.and_then(|p| p.extension()).map(|n| n.to_string_lossy().into_owned());
        self.reset();
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        self.reset();
    }

    fn reset(&mut self) {
        self.resolved = false;
        self.syntax = None;
        self.checkpoints.clear();
        self.resume = None;
        self.cache.clear();
    }

    /// Text edited at `line`: everything from there on is stale.
    pub fn invalidate(&mut self, line: usize) {
        if !self.resolved {
            return;
        }
        self.checkpoints.truncate(line / STRIDE + 1);
        if matches!(&self.resume, Some((n, _, _)) if *n > line) {
            self.resume = None;
        }
        self.cache.retain(|&l, _| l < line);
    }

    /// Syntax name once known (None while loading / for plain text).
    pub fn syntax_name(&self) -> Option<&'static str> {
        self.syntax.map(|s| s.name.as_str())
    }

    fn resolve(&mut self, rope: &Rope) -> bool {
        if self.resolved {
            return self.syntax.is_some();
        }
        let Some(ss) = SYNTAXES.get() else { return false };
        self.resolved = true;
        if !self.enabled {
            return false;
        }
        let by_name = self.file_name.as_deref().and_then(|n| ss.find_syntax_by_extension(n));
        let by_ext = self.extension.as_deref().and_then(|e| ss.find_syntax_by_extension(e));
        let first: String = rope.line(0).chars().take(200).collect();
        self.syntax = by_name.or(by_ext).or_else(|| ss.find_syntax_by_first_line(&first));
        if let Some(s) = self.syntax {
            self.checkpoints.push(Checkpoint { parse: ParseState::new(s), stack: ScopeStack::new() });
        }
        self.syntax.is_some()
    }

    /// Per-character token classes for lines `a..b` (empty slice = all plain).
    pub fn lines(&mut self, rope: &Rope, a: usize, b: usize) -> Vec<Classes> {
        let n = b.saturating_sub(a);
        if !self.enabled || rope.len_chars() > MAX_HIGHLIGHT_CHARS || !self.resolve(rope) {
            return vec![self.empty.clone(); n];
        }
        let mut out = Vec::with_capacity(n);
        for l in a..b {
            if let Some(c) = self.cache.get(&l) {
                out.push(c.clone());
                continue;
            }
            self.advance_to(rope, l);
            out.push(self.cache.get(&l).cloned().unwrap_or_else(|| self.empty.clone()));
        }
        out
    }

    fn advance_to(&mut self, rope: &Rope, target: usize) {
        let Some(ss) = SYNTAXES.get() else { return };
        let Some(syntax) = self.syntax else { return };
        if self.cache.len() > MAX_CACHE {
            self.cache.clear();
        }
        let (mut cur, mut ps, mut st, store_checkpoints) = match self.resume.take() {
            Some((n, ps, st)) if n <= target && target - n <= MAX_CATCHUP => (n, ps, st, true),
            other => {
                drop(other);
                let k = (target / STRIDE).min(self.checkpoints.len().saturating_sub(1));
                let start = k * STRIDE;
                if target - start > MAX_CATCHUP {
                    // Cold start: approximate, but bounded.
                    let s = (target / STRIDE) * STRIDE;
                    (s, ParseState::new(syntax), ScopeStack::new(), false)
                } else {
                    let c = &self.checkpoints[k];
                    (start, c.parse.clone(), c.stack.clone(), true)
                }
            }
        };
        let last = rope.len_lines();
        while cur <= target && cur < last {
            if store_checkpoints && cur % STRIDE == 0 && cur / STRIDE == self.checkpoints.len() {
                self.checkpoints.push(Checkpoint { parse: ps.clone(), stack: st.clone() });
            }
            let mut text = rope.line(cur).to_string();
            if text.ends_with('\n') {
                text.pop();
            }
            let classes = parse_line(ss, &mut ps, &mut st, &text, &self.empty);
            self.cache.insert(cur, classes);
            cur += 1;
        }
        self.resume = Some((cur, ps, st));
    }
}

fn parse_line(ss: &SyntaxSet, ps: &mut ParseState, st: &mut ScopeStack, text: &str, empty: &Classes) -> Classes {
    if text.len() > MAX_LINE_CHARS * 4 || text.chars().count() > MAX_LINE_CHARS {
        return empty.clone();
    }
    let mut s = String::with_capacity(text.len() + 1);
    s.push_str(text);
    s.push('\n');
    let Ok(ops) = ps.parse_line(&s, ss) else { return empty.clone() };

    let mut by_byte = vec![0u8; text.len()];
    let mut last = 0usize;
    let mut cur = classify_stack(st);
    for (idx, op) in &ops {
        let idx = (*idx).min(text.len());
        if idx > last {
            by_byte[last..idx].fill(cur);
            last = idx;
        }
        let _ = st.apply(op);
        cur = classify_stack(st);
    }
    if last < text.len() {
        by_byte[last..].fill(cur);
    }
    if by_byte.iter().all(|&c| c == 0) {
        return empty.clone();
    }
    if text.is_ascii() {
        Rc::from(by_byte)
    } else {
        let v: Vec<u8> = text.char_indices().map(|(i, _)| by_byte[i]).collect();
        Rc::from(v)
    }
}

// ---- scope -> class mapping -------------------------------------------------

const SELECTORS: &[(&str, TokenClass)] = &[
    ("comment", TokenClass::Comment),
    ("string", TokenClass::String),
    ("constant.character.escape", TokenClass::Special),
    ("constant.numeric", TokenClass::Number),
    ("constant", TokenClass::Constant),
    ("support.constant", TokenClass::Constant),
    ("variable.language", TokenClass::Constant),
    ("keyword.operator", TokenClass::Operator),
    ("keyword", TokenClass::Keyword),
    ("storage", TokenClass::Keyword),
    ("entity.name.tag", TokenClass::Keyword),
    ("entity.name.function", TokenClass::Function),
    ("support.function", TokenClass::Function),
    ("variable.function", TokenClass::Function),
    ("entity.name.type", TokenClass::Type),
    ("entity.name.class", TokenClass::Type),
    ("entity.name.struct", TokenClass::Type),
    ("entity.name.enum", TokenClass::Type),
    ("entity.name.trait", TokenClass::Type),
    ("entity.name.namespace", TokenClass::Type),
    ("entity.other.inherited-class", TokenClass::Type),
    ("entity.other.attribute-name", TokenClass::Type),
    ("support.type", TokenClass::Type),
    ("support.class", TokenClass::Type),
    ("meta.preprocessor", TokenClass::Special),
    ("meta.annotation", TokenClass::Special),
    ("punctuation.definition.annotation", TokenClass::Special),
    ("markup.heading", TokenClass::Function),
    ("markup.raw", TokenClass::String),
    ("markup.underline.link", TokenClass::Special),
    ("markup.bold", TokenClass::Type),
    ("invalid", TokenClass::Special),
];

thread_local! {
    static TABLE: Vec<(Scope, usize, TokenClass)> = SELECTORS
        .iter()
        .filter_map(|(s, c)| Scope::new(s).ok().map(|sc| (sc, sc.len() as usize, *c)))
        .collect();
    static CACHE: RefCell<HashMap<Scope, TokenClass>> = RefCell::new(HashMap::new());
}

fn class_of_scope(scope: Scope) -> TokenClass {
    if let Some(c) = CACHE.with(|c| c.borrow().get(&scope).copied()) {
        return c;
    }
    let class = TABLE.with(|t| {
        t.iter()
            .filter(|(sel, _, _)| sel.is_prefix_of(scope))
            .max_by_key(|(_, len, _)| *len)
            .map(|(_, _, c)| *c)
            .unwrap_or(TokenClass::Plain)
    });
    CACHE.with(|c| c.borrow_mut().insert(scope, class));
    class
}

/// Innermost scope that maps to something other than `Plain` wins.
fn classify_stack(st: &ScopeStack) -> u8 {
    for scope in st.as_slice().iter().rev() {
        let c = class_of_scope(*scope);
        if c != TokenClass::Plain {
            return c as u8;
        }
    }
    0
}

/// Display name for the status bar before/without syntect (extension table).
pub fn guess_language(path: Option<&Path>) -> &'static str {
    let Some(p) = path else { return "Plain Text" };
    let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    match name.as_str() {
        "makefile" | "gnumakefile" => return "Makefile",
        "dockerfile" => return "Dockerfile",
        "cargo.lock" => return "TOML",
        _ => {}
    }
    match p.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("rs") => "Rust",
        Some("py") | Some("pyw") => "Python",
        Some("c") | Some("h") => "C",
        Some("cc") | Some("cpp") | Some("cxx") | Some("hpp") | Some("hh") => "C++",
        Some("js") | Some("mjs") | Some("cjs") => "JavaScript",
        Some("ts") | Some("tsx") => "TypeScript",
        Some("json") => "JSON",
        Some("toml") => "TOML",
        Some("yaml") | Some("yml") => "YAML",
        Some("md") | Some("markdown") => "Markdown",
        Some("html") | Some("htm") => "HTML",
        Some("css") => "CSS",
        Some("sh") | Some("bash") | Some("zsh") => "Shell",
        Some("slint") => "Slint",
        Some("go") => "Go",
        Some("java") => "Java",
        Some("lua") => "Lua",
        Some("xml") => "XML",
        Some("sql") => "SQL",
        Some("ini") | Some("conf") | Some("cfg") => "INI",
        Some("txt") | None => "Plain Text",
        Some(_) => "Plain Text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() {
        let _ = SYNTAXES.set(SyntaxSet::load_defaults_newlines());
    }

    #[test]
    fn rust_keywords_strings_and_comments() {
        ready();
        let rope = Rope::from_str("fn main() { let s = \"hi\"; } // note\n");
        let mut h = Highlighter::new(Some(Path::new("a.rs")), true);
        let l = h.lines(&rope, 0, 1);
        let c = &l[0];
        assert!(!c.is_empty(), "highlighting produced nothing");
        assert_eq!(c[0], TokenClass::Keyword as u8); // fn
        let q = "fn main() { let s = ".len();
        assert_eq!(c[q], TokenClass::String as u8); // opening quote
        assert_eq!(*c.last().unwrap(), TokenClass::Comment as u8);
    }

    #[test]
    fn multiline_state_and_invalidation() {
        ready();
        let mut rope = Rope::from_str("/* open\nstill comment\n*/ fn x() {}\n");
        let mut h = Highlighter::new(Some(Path::new("a.c")), true);
        let l = h.lines(&rope, 1, 2);
        assert_eq!(l[0][0], TokenClass::Comment as u8);
        // Close the comment on line 0: line 1 is no longer a comment.
        rope.insert(7, " */");
        h.invalidate(0);
        let l = h.lines(&rope, 1, 2);
        assert_ne!(l[0].first().copied().unwrap_or(0), TokenClass::Comment as u8);
    }

    #[test]
    fn unknown_extension_is_plain_and_cheap() {
        ready();
        let rope = Rope::from_str("whatever text\n");
        let mut h = Highlighter::new(Some(Path::new("a.zzzz")), true);
        assert!(h.lines(&rope, 0, 2).iter().all(|c| c.is_empty()));
    }

    #[test]
    fn far_jump_does_not_parse_whole_file() {
        ready();
        let text: String = (0..20_000).map(|i| format!("let x{i} = {i}; // c\n")).collect();
        let rope = Rope::from_str(&text);
        let mut h = Highlighter::new(Some(Path::new("a.rs")), true);
        let t = std::time::Instant::now();
        let l = h.lines(&rope, 19_000, 19_050);
        assert_eq!(l.len(), 50);
        assert!(t.elapsed().as_millis() < 1500, "cold start should be bounded");
        assert!(h.cache.len() < 4000);
    }
}
