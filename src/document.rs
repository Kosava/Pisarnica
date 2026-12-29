//! A single text document: `ropey` buffer + selection + undo history + file state.
//!
//! All positions are *char* indices into the rope. Everything here is UI-agnostic
//! and unit-tested; `editor.rs` turns it into pixels-ready view data.

use crate::config::EditorConfig;
use crate::fileio::{self, DiskStamp, LineEnding};
use crate::highlight::{self, Highlighter, MAX_HIGHLIGHT_CHARS};
use ropey::Rope;
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX_UNDO: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Typing,
    Backspace,
    DeleteFwd,
    Other,
}

#[derive(Clone, Debug)]
struct Edit {
    pos: usize,
    removed: String,
    inserted: String,
}

#[derive(Clone, Debug)]
struct UndoEntry {
    edits: Vec<Edit>,
    before: (usize, usize), // (cursor, anchor)
    after: (usize, usize),
    kind: EditKind,
}

struct Txn {
    edits: Vec<Edit>,
    before: (usize, usize),
    kind: EditKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum External {
    Modified(DiskStamp),
    Deleted,
}

pub struct Document {
    pub id: u64,
    pub rope: Rope,
    pub path: Option<PathBuf>,
    pub recovery_enabled: bool,
    pub recovered: Option<String>,
    pub untitled_n: u32,
    pub cursor: usize,
    pub anchor: usize,
    pub want_col: Option<usize>,
    pub line_ending: LineEnding,
    pub bom: bool,
    pub encoding: &'static encoding_rs::Encoding,
    pub disk_encoding: &'static encoding_rs::Encoding,
    pub tab_width: usize,
    pub insert_spaces: bool,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    txn: Option<Txn>,
    clean_depth: Option<usize>,
    barrier: bool,
    extra_dirty: bool,
    pub disk: Option<DiskStamp>,
    pub external: Option<External>,
    /// Bumped on every text change (for caches that depend on content only).
    pub rev: u64,
    pub scroll_y: f64,
    /// Word-wrap mode: visual row offset inside the top logical line.
    pub wrap_row: f64,
    pub scroll_x: f64,
    pub hl: Highlighter,
}

// ---- helpers ---------------------------------------------------------------

/// Terminal cells a char occupies (0 = combining, 2 = wide). Tabs handled by caller.
pub fn cell_width(c: char) -> usize {
    let u = c as u32;
    if u < 0x300 {
        return 1;
    }
    if (0x0300..=0x036F).contains(&u) || (0x200B..=0x200F).contains(&u) || (0xFE00..=0xFE0F).contains(&u) || u == 0xFEFF {
        return 0;
    }
    let wide = (0x1100..=0x115F).contains(&u)
        || (0x2E80..=0xA4CF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE6F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x1F300..=0x1F64F).contains(&u)
        || (0x1F900..=0x1F9FF).contains(&u)
        || (0x20000..=0x3FFFD).contains(&u);
    if wide {
        2
    } else {
        1
    }
}

fn char_class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        1
    } else if c.is_whitespace() {
        0
    } else {
        2
    }
}

pub fn normalize_newlines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Map `p` through a list of non-overlapping changes `(start, removed_len, inserted_len)`
/// given in ascending order of the *original* coordinates.
fn shift_pos(p: usize, changes: &[(usize, usize, usize)]) -> usize {
    let mut p = p as isize;
    let mut delta = 0isize;
    for &(start, rem, ins) in changes {
        let (start, rem, ins) = (start as isize, rem as isize, ins as isize);
        let orig = p - delta; // position in original coordinates
        if rem == 0 {
            if orig >= start {
                p += ins;
                delta += ins;
            }
        } else if orig >= start + rem {
            p += ins - rem;
            delta += ins - rem;
        } else if orig > start {
            p = start + delta;
        }
    }
    p.max(0) as usize
}

impl Document {
    pub fn new_empty(id: u64, untitled_n: u32, cfg: &EditorConfig) -> Self {
        Document {
            id,
            rope: Rope::new(),
            path: None,
            recovery_enabled: true,
            recovered: None,
            untitled_n,
            cursor: 0,
            anchor: 0,
            want_col: None,
            line_ending: LineEnding::Lf,
            bom: false,
            encoding: encoding_rs::UTF_8,
            disk_encoding: encoding_rs::UTF_8,
            tab_width: cfg.tab_width,
            insert_spaces: cfg.insert_spaces,
            undo: Vec::new(),
            redo: Vec::new(),
            txn: None,
            clean_depth: Some(0),
            barrier: false,
            extra_dirty: false,
            disk: None,
            external: None,
            rev: 0,
            scroll_y: 0.0,
            wrap_row: 0.0,
            scroll_x: 0.0,
            hl: Highlighter::new(None, cfg.syntax_highlighting),
        }
    }

    /// Open a file. A path that does not exist yet yields an empty, named document.
    pub fn open(id: u64, path: &Path, cfg: &EditorConfig) -> Result<Document, String> {
        Self::open_encoded(id, path, cfg, None)
    }

    pub fn open_encoded(id: u64, path: &Path, cfg: &EditorConfig, encoding: Option<&'static encoding_rs::Encoding>) -> Result<Document, String> {
        let mut d = Document::new_empty(id, 0, cfg);
        if encoding.is_some() || path.exists() {
            let l = fileio::read_text(path, encoding)?;
            d.rope = Rope::from_str(&l.text);
            d.line_ending = l.line_ending;
            d.bom = l.bom;
            d.encoding = l.encoding;
            d.disk_encoding = l.encoding;
            d.disk = DiskStamp::of(path);
        }
        d.path = Some(path.to_path_buf());
        let hl_on = cfg.syntax_highlighting && d.rope.len_chars() <= MAX_HIGHLIGHT_CHARS;
        d.hl = Highlighter::new(Some(path), hl_on);
        Ok(d)
    }

    // ---- basic queries ----------------------------------------------------

    pub fn mark_recovered(&mut self, title: String) {
        self.recovered = Some(title);
        self.extra_dirty = true;
        self.rev += 1;
        if self.len_chars() > MAX_HIGHLIGHT_CHARS {
            self.hl.set_enabled(false);
        }
    }

    pub fn title(&self) -> String {
        if let Some(title) = &self.recovered {
            return format!("Recovered — {title}");
        }
        match &self.path {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()),
            None => format!("Untitled {}", self.untitled_n.max(1)),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.extra_dirty || self.clean_depth != Some(self.undo.len())
    }

    /// An untouched, never-saved scratch document (can be replaced by an opened file).
    pub fn is_pristine(&self) -> bool {
        self.path.is_none() && self.rope.len_chars() == 0 && !self.is_dirty() && self.undo.is_empty()
    }

    pub fn language(&self) -> String {
        match self.hl.syntax_name() {
            Some(n) => n.to_string(),
            None => highlight::guess_language(self.path.as_deref()).to_string(),
        }
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }
    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_char(line.min(self.len_lines() - 1))
    }
    /// Chars in `line` excluding the line terminator.
    pub fn line_len(&self, line: usize) -> usize {
        let l = self.rope.line(line);
        let n = l.len_chars();
        if n > 0 && l.char(n - 1) == '\n' {
            n - 1
        } else {
            n
        }
    }
    pub fn line_end(&self, line: usize) -> usize {
        self.line_start(line) + self.line_len(line)
    }
    pub fn line_of(&self, pos: usize) -> usize {
        self.rope.char_to_line(pos.min(self.len_chars()))
    }
    pub fn line_col(&self, pos: usize) -> (usize, usize) {
        let l = self.line_of(pos);
        (l, pos.min(self.len_chars()) - self.line_start(l))
    }
    pub fn line_string(&self, line: usize) -> String {
        let mut s = self.rope.line(line).to_string();
        if s.ends_with('\n') {
            s.pop();
        }
        s
    }

    fn cells(&self, c: char, vcol: usize) -> usize {
        if c == '\t' {
            self.tab_width - vcol % self.tab_width
        } else {
            cell_width(c)
        }
    }

    /// Visual column (tabs expanded) of char column `col` on `line`.
    pub fn vcol_of(&self, line: usize, col: usize) -> usize {
        let mut v = 0;
        for c in self.rope.line(line).chars().take(col) {
            v += self.cells(c, v);
        }
        v
    }

    /// Nearest char column for a (fractional) visual column.
    pub fn col_of_vcol(&self, line: usize, vcol: f64) -> usize {
        let len = self.line_len(line);
        let mut v = 0usize;
        for (i, c) in self.rope.line(line).chars().take(len).enumerate() {
            let w = self.cells(c, v);
            if vcol < v as f64 + w as f64 / 2.0 {
                return i;
            }
            v += w;
        }
        len
    }

    // ---- selection --------------------------------------------------------

    pub fn sel(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }
    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }
    pub fn selected_text(&self) -> String {
        let (s, e) = self.sel();
        self.rope.slice(s..e).to_string()
    }
    pub fn set_selection(&mut self, anchor: usize, cursor: usize) {
        let n = self.len_chars();
        self.anchor = anchor.min(n);
        self.cursor = cursor.min(n);
        self.want_col = None;
    }

    // ---- movement ---------------------------------------------------------

    pub fn set_cursor(&mut self, pos: usize, extend: bool) {
        self.cursor = pos.min(self.len_chars());
        if !extend {
            self.anchor = self.cursor;
        }
        self.want_col = None;
    }

    pub fn move_left(&mut self, extend: bool) {
        if self.has_selection() && !extend {
            let (s, _) = self.sel();
            return self.set_cursor(s, false);
        }
        self.set_cursor(self.cursor.saturating_sub(1), extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        if self.has_selection() && !extend {
            let (_, e) = self.sel();
            return self.set_cursor(e, false);
        }
        self.set_cursor(self.cursor + 1, extend);
    }

    pub fn word_left_pos(&self, pos: usize) -> usize {
        let mut p = pos;
        if p > 0 && self.rope.char(p - 1) == '\n' {
            return p - 1;
        }
        while p > 0 && self.rope.char(p - 1) != '\n' && char_class(self.rope.char(p - 1)) == 0 {
            p -= 1;
        }
        if p > 0 && self.rope.char(p - 1) != '\n' {
            let k = char_class(self.rope.char(p - 1));
            while p > 0 && char_class(self.rope.char(p - 1)) == k {
                p -= 1;
            }
        }
        p
    }

    pub fn word_right_pos(&self, pos: usize) -> usize {
        let n = self.len_chars();
        let mut p = pos;
        if p < n && self.rope.char(p) == '\n' {
            return p + 1;
        }
        if p < n {
            let k = char_class(self.rope.char(p));
            if k != 0 {
                while p < n && char_class(self.rope.char(p)) == k {
                    p += 1;
                }
            }
        }
        while p < n && self.rope.char(p) != '\n' && char_class(self.rope.char(p)) == 0 {
            p += 1;
        }
        p
    }

    pub fn word_left(&mut self, extend: bool) {
        self.set_cursor(self.word_left_pos(self.cursor), extend);
    }
    pub fn word_right(&mut self, extend: bool) {
        self.set_cursor(self.word_right_pos(self.cursor), extend);
    }

    pub fn move_vertical(&mut self, delta: isize, extend: bool) {
        let (line, col) = self.line_col(self.cursor);
        let want = self.want_col.unwrap_or_else(|| self.vcol_of(line, col));
        let target = line as isize + delta;
        if target < 0 {
            self.set_cursor(0, extend);
            self.want_col = Some(want);
        } else if target as usize >= self.len_lines() {
            self.set_cursor(self.len_chars(), extend);
            self.want_col = Some(want);
        } else {
            let t = target as usize;
            let c = self.col_of_vcol(t, want as f64);
            self.set_cursor(self.line_start(t) + c, extend);
            self.want_col = Some(want);
        }
    }

    pub fn home(&mut self, extend: bool) {
        let (line, col) = self.line_col(self.cursor);
        let ls = self.line_start(line);
        let first_non_ws = self.rope.line(line).chars().take(self.line_len(line)).take_while(|c| *c == ' ' || *c == '\t').count();
        let target = if col != first_non_ws { ls + first_non_ws } else { ls };
        self.set_cursor(target, extend);
    }

    pub fn end(&mut self, extend: bool) {
        let line = self.line_of(self.cursor);
        self.set_cursor(self.line_end(line), extend);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.len_chars();
        self.want_col = None;
    }

    pub fn select_word_at(&mut self, pos: usize) {
        let n = self.len_chars();
        let pos = pos.min(n);
        let line = self.line_of(pos);
        let (ls, le) = (self.line_start(line), self.line_end(line));
        if ls == le {
            return self.set_selection(pos, pos);
        }
        let probe = if pos < le { pos } else { pos - 1 };
        let k = char_class(self.rope.char(probe));
        let (mut s, mut e) = (probe, probe + 1);
        while s > ls && char_class(self.rope.char(s - 1)) == k {
            s -= 1;
        }
        while e < le && char_class(self.rope.char(e)) == k {
            e += 1;
        }
        self.set_selection(s, e);
    }

    pub fn select_line(&mut self, line: usize) {
        let line = line.min(self.len_lines() - 1);
        let s = self.line_start(line);
        let e = if line + 1 < self.len_lines() { self.line_start(line + 1) } else { self.len_chars() };
        self.set_selection(s, e);
    }

    // ---- transactions & history -------------------------------------------

    fn txn_begin(&mut self, kind: EditKind) {
        self.txn = Some(Txn { edits: Vec::new(), before: (self.cursor, self.anchor), kind });
    }

    fn txn_edit(&mut self, start: usize, end: usize, text: &str) {
        let removed = if end > start { self.rope.slice(start..end).to_string() } else { String::new() };
        if end > start {
            self.rope.remove(start..end);
        }
        if !text.is_empty() {
            self.rope.insert(start, text);
        }
        self.content_changed(start);
        if let Some(t) = &mut self.txn {
            t.edits.push(Edit { pos: start, removed, inserted: text.to_string() });
        }
    }

    fn content_changed(&mut self, pos: usize) {
        self.rev += 1;
        let line = self.line_of(pos);
        self.hl.invalidate(line);
    }

    fn txn_commit(&mut self) {
        let Some(txn) = self.txn.take() else { return };
        if txn.edits.is_empty() {
            return;
        }
        let after = (self.cursor, self.anchor);
        if matches!(self.clean_depth, Some(d) if d > self.undo.len()) {
            self.clean_depth = None; // the clean state is on the redo branch we are discarding
        }
        self.redo.clear();

        if !self.barrier && txn.edits.len() == 1 {
            if let Some(last) = self.undo.last_mut() {
                if last.after == txn.before && last.kind == txn.kind && last.edits.len() == 1 && Self::coalesce(&mut last.edits[0], &txn.edits[0], txn.kind) {
                    last.after = after;
                    return;
                }
            }
        }
        self.barrier = false;
        self.undo.push(UndoEntry { edits: txn.edits, before: txn.before, after, kind: txn.kind });
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
            self.clean_depth = self.clean_depth.and_then(|d| d.checked_sub(1));
        }
    }

    /// Try to merge `new` into `last` (both single edits of the same kind).
    fn coalesce(last: &mut Edit, new: &Edit, kind: EditKind) -> bool {
        match kind {
            EditKind::Typing => {
                if !last.removed.is_empty() || !new.removed.is_empty() {
                    return false;
                }
                let last_end = last.pos + last.inserted.chars().count();
                if new.pos != last_end || new.inserted.contains('\n') {
                    return false;
                }
                let (Some(a), Some(b)) = (last.inserted.chars().last(), new.inserted.chars().next()) else { return false };
                if char_class(a) != char_class(b) || a == '\n' {
                    return false;
                }
                last.inserted.push_str(&new.inserted);
                true
            }
            EditKind::Backspace => {
                if !last.inserted.is_empty() || !new.inserted.is_empty() {
                    return false;
                }
                if new.pos + new.removed.chars().count() != last.pos {
                    return false;
                }
                last.pos = new.pos;
                last.removed.insert_str(0, &new.removed);
                true
            }
            EditKind::DeleteFwd => {
                if !last.inserted.is_empty() || !new.inserted.is_empty() || new.pos != last.pos {
                    return false;
                }
                last.removed.push_str(&new.removed);
                true
            }
            EditKind::Other => false,
        }
    }

    /// Call after saving so later typing cannot merge into pre-save history.
    fn mark_saved(&mut self) {
        self.clean_depth = Some(self.undo.len());
        self.barrier = true;
        self.extra_dirty = false;
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo.pop() else { return false };
        for e in entry.edits.iter().rev() {
            let n = e.inserted.chars().count();
            if n > 0 {
                self.rope.remove(e.pos..e.pos + n);
            }
            if !e.removed.is_empty() {
                self.rope.insert(e.pos, &e.removed);
            }
            self.content_changed(e.pos);
        }
        self.set_selection(entry.before.1, entry.before.0);
        self.redo.push(entry);
        self.barrier = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.redo.pop() else { return false };
        for e in entry.edits.iter() {
            let n = e.removed.chars().count();
            if n > 0 {
                self.rope.remove(e.pos..e.pos + n);
            }
            if !e.inserted.is_empty() {
                self.rope.insert(e.pos, &e.inserted);
            }
            self.content_changed(e.pos);
        }
        self.set_selection(entry.after.1, entry.after.0);
        self.undo.push(entry);
        self.barrier = true;
        true
    }

    // ---- editing ----------------------------------------------------------

    fn replace_sel_with(&mut self, text: &str, kind: EditKind, cursor_off: Option<usize>) {
        let (s, e) = self.sel();
        let kind = if s != e { EditKind::Other } else { kind };
        self.txn_begin(kind);
        self.txn_edit(s, e, text);
        let np = s + cursor_off.unwrap_or_else(|| text.chars().count());
        self.cursor = np;
        self.anchor = np;
        self.want_col = None;
        self.txn_commit();
    }

    /// Insert typed text (replacing any selection).
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let t = normalize_newlines(text);
        let kind = if t.chars().count() == 1 { EditKind::Typing } else { EditKind::Other };
        self.replace_sel_with(&t, kind, None);
    }

    pub fn paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let t = normalize_newlines(text);
        self.replace_sel_with(&t, EditKind::Other, None);
    }

    fn indent_unit(&self, vcol: usize) -> String {
        if self.insert_spaces {
            " ".repeat(self.tab_width - vcol % self.tab_width)
        } else {
            "\t".to_string()
        }
    }

    pub fn insert_newline(&mut self, auto_indent: bool) {
        let (s, e) = self.sel();
        let (line, col) = self.line_col(s);
        let mut text = String::from("\n");
        let mut cursor_off = None;
        if auto_indent {
            let indent: String = self.rope.line(line).chars().take(col).take_while(|c| *c == ' ' || *c == '\t').collect();
            text.push_str(&indent);
            let prev = if s > 0 { Some(self.rope.char(s - 1)) } else { None };
            let next = if e < self.len_chars() { Some(self.rope.char(e)) } else { None };
            if matches!(prev, Some('{') | Some('[') | Some('(')) {
                let unit = if self.insert_spaces { " ".repeat(self.tab_width) } else { "\t".to_string() };
                text.push_str(&unit);
                let closes = matches!((prev, next), (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')')));
                if closes {
                    let off = text.chars().count();
                    text.push('\n');
                    text.push_str(&indent);
                    cursor_off = Some(off);
                }
            }
        }
        self.replace_sel_with(&text, EditKind::Other, cursor_off);
    }

    fn delete_range(&mut self, s: usize, e: usize, kind: EditKind) {
        if s >= e {
            return;
        }
        self.txn_begin(kind);
        self.txn_edit(s, e, "");
        self.cursor = s;
        self.anchor = s;
        self.want_col = None;
        self.txn_commit();
    }

    pub fn delete_selection(&mut self) {
        let (s, e) = self.sel();
        self.delete_range(s, e, EditKind::Other);
    }

    pub fn backspace(&mut self) {
        if self.has_selection() {
            return self.delete_selection();
        }
        if self.cursor == 0 {
            return;
        }
        let (line, col) = self.line_col(self.cursor);
        let mut n = 1;
        if self.insert_spaces && col > 0 && self.rope.line(line).chars().take(col).all(|c| c == ' ') {
            n = (col - 1) % self.tab_width + 1; // back to the previous tab stop
        }
        self.delete_range(self.cursor - n, self.cursor, EditKind::Backspace);
    }

    pub fn delete(&mut self) {
        if self.has_selection() {
            return self.delete_selection();
        }
        if self.cursor < self.len_chars() {
            self.delete_range(self.cursor, self.cursor + 1, EditKind::DeleteFwd);
        }
    }

    pub fn delete_word_back(&mut self) {
        if self.has_selection() {
            return self.delete_selection();
        }
        let s = self.word_left_pos(self.cursor);
        self.delete_range(s, self.cursor, EditKind::Other);
    }

    pub fn delete_word_forward(&mut self) {
        if self.has_selection() {
            return self.delete_selection();
        }
        let e = self.word_right_pos(self.cursor);
        self.delete_range(self.cursor, e, EditKind::Other);
    }

    /// Lines touched by the selection (a selection ending at column 0 excludes that line).
    fn selected_line_span(&self) -> (usize, usize) {
        let (s, e) = self.sel();
        let (sl, _) = self.line_col(s);
        let (el, ec) = self.line_col(e);
        let el = if ec == 0 && el > sl { el - 1 } else { el };
        (sl, el)
    }

    pub fn tab_key(&mut self, shift: bool) {
        let (sl, el) = self.selected_line_span();
        if sl != el || shift {
            self.indent_lines(sl, el, shift);
        } else {
            let (line, col) = self.line_col(self.sel().0);
            let v = self.vcol_of(line, col);
            let unit = self.indent_unit(v);
            self.replace_sel_with(&unit, EditKind::Other, None);
        }
    }

    fn indent_lines(&mut self, first: usize, last: usize, dedent: bool) {
        let (old_cursor, old_anchor) = (self.cursor, self.anchor);
        self.txn_begin(EditKind::Other);
        let mut changes: Vec<(usize, usize, usize)> = Vec::new(); // ascending
        let mut plan: Vec<(usize, usize, String)> = Vec::new(); // (start, end, text)
        for line in first..=last {
            let ls = self.line_start(line);
            if dedent {
                let lead: Vec<char> = self.rope.line(line).chars().take(self.line_len(line)).take(self.tab_width).collect();
                let n = if lead.first() == Some(&'\t') { 1 } else { lead.iter().take_while(|c| **c == ' ').count() };
                if n > 0 {
                    plan.push((ls, ls + n, String::new()));
                    changes.push((ls, n, 0));
                }
            } else if self.line_len(line) > 0 {
                let unit = if self.insert_spaces { " ".repeat(self.tab_width) } else { "\t".to_string() };
                changes.push((ls, 0, unit.chars().count()));
                plan.push((ls, ls, unit));
            }
        }
        for (s, e, t) in plan.iter().rev() {
            self.txn_edit(*s, *e, t);
        }
        self.cursor = shift_pos(old_cursor, &changes);
        self.anchor = shift_pos(old_anchor, &changes);
        self.want_col = None;
        self.txn_commit();
    }

    pub fn duplicate_line_or_selection(&mut self) {
        if self.has_selection() {
            let (s, e) = self.sel();
            let text = self.selected_text();
            let n = e - s;
            self.txn_begin(EditKind::Other);
            self.txn_edit(e, e, &text);
            self.anchor = e;
            self.cursor = e + n;
            self.txn_commit();
        } else {
            let (line, col) = self.line_col(self.cursor);
            let text = self.line_string(line);
            let end = self.line_end(line);
            self.txn_begin(EditKind::Other);
            self.txn_edit(end, end, &format!("\n{text}"));
            let np = self.line_start(line + 1) + col;
            self.cursor = np;
            self.anchor = np;
            self.txn_commit();
        }
        self.want_col = None;
    }

    pub fn delete_lines(&mut self) {
        let (sl, el) = self.selected_line_span();
        let n_lines = self.len_lines();
        let (mut s, mut e) = (self.line_start(sl), if el + 1 < n_lines { self.line_start(el + 1) } else { self.len_chars() });
        if el + 1 >= n_lines && sl > 0 {
            s -= 1; // take the preceding newline instead
        }
        if e < s {
            e = s;
        }
        self.delete_range(s, e, EditKind::Other);
        let line = self.line_of(self.cursor);
        let p = self.line_start(line);
        self.set_cursor(p, false);
    }

    pub fn move_lines(&mut self, up: bool) -> bool {
        let (sl, el) = self.selected_line_span();
        let n_lines = self.len_lines();
        if (up && sl == 0) || (!up && el + 1 >= n_lines) {
            return false;
        }
        let (old_cursor, old_anchor) = (self.cursor, self.anchor);
        let (a, b) = if up { (sl - 1, el) } else { (sl, el + 1) };
        let lines: Vec<String> = (a..=b).map(|l| self.line_string(l)).collect();
        let (moved, other): (Vec<String>, String) = if up {
            (lines[1..].to_vec(), lines[0].clone())
        } else {
            (lines[..lines.len() - 1].to_vec(), lines[lines.len() - 1].clone())
        };
        let mut out: Vec<String> = Vec::new();
        if up {
            out.extend(moved.iter().cloned());
            out.push(other.clone());
        } else {
            out.push(other.clone());
            out.extend(moved.iter().cloned());
        }
        let new_text = out.join("\n");
        let start = self.line_start(a);
        let end = self.line_end(b);
        self.txn_begin(EditKind::Other);
        self.txn_edit(start, end, &new_text);
        let other_len = other.chars().count() + 1;
        let shift = |p: usize| -> usize { if up { p - other_len } else { p + other_len } };
        self.cursor = shift(old_cursor);
        self.anchor = shift(old_anchor);
        self.want_col = None;
        self.txn_commit();
        true
    }

    /// Replace all matches `(start, end)` (ascending, non-overlapping) with `text`, as one undo step.
    pub fn replace_ranges(&mut self, ranges: &[(usize, usize)], text: &str) {
        if ranges.is_empty() {
            return;
        }
        self.txn_begin(EditKind::Other);
        for (s, e) in ranges.iter().rev() {
            self.txn_edit(*s, *e, text);
        }
        // Cursor goes to the end of the last replacement, in post-edit coordinates.
        let ins = text.chars().count() as isize;
        let (last, earlier) = ranges.split_last().expect("non-empty");
        let before: isize = earlier.iter().map(|(s, e)| ins - (*e - *s) as isize).sum();
        let np = ((last.0 as isize + before + ins).max(0) as usize).min(self.len_chars());
        self.cursor = np;
        self.anchor = np;
        self.want_col = None;
        self.txn_commit();
    }

    // ---- line endings -------------------------------------------------------

    pub fn toggle_line_ending(&mut self) {
        self.line_ending = self.line_ending.toggled();
        self.extra_dirty = true;
    }

    // ---- disk ---------------------------------------------------------------

    pub fn convert_to(&mut self, encoding: &'static encoding_rs::Encoding) {
        if self.encoding != encoding {
            self.encoding = encoding;
            self.bom = false;
            self.extra_dirty = true;
        }
    }

    pub fn save(&mut self, path: Option<PathBuf>) -> Result<(), String> {
        let target = path.or_else(|| self.path.clone()).ok_or_else(|| "no file name".to_string())?;
        // Check even when background polling is off, including Save As via a symlink.
        let same_file = self.path.as_ref().is_some_and(|path| {
            path == &target || matches!(
                (path.canonicalize(), target.canonicalize()),
                (Ok(a), Ok(b)) if a == b
            )
        });
        if same_file {
            self.check_external();
            if self.external.is_some() {
                return Err("File changed on disk. Choose Keep my version or Save As.".into());
            }
        }
        let rope = &self.rope;
        let crlf = self.line_ending == LineEnding::CrLf;
        let encoding = self.encoding;
        let bom = self.bom && encoding == encoding_rs::UTF_8;
        // Validate before atomic_write, which may truncate an existing file
        // when the containing directory is read-only.
        if encoding != encoding_rs::UTF_8 && rope.chunks().any(|s| encoding.encode(s).2) {
            return Err(format!("Some characters cannot be saved as {}. Convert to UTF-8.", encoding.name()));
        }
        fileio::atomic_write(&target, |w: &mut dyn Write| {
            if bom {
                w.write_all(&[0xEF, 0xBB, 0xBF])?;
            }
            for chunk in rope.chunks() {
                if crlf && chunk.contains('\n') {
                    w.write_all(&encoding.encode(&chunk.replace('\n', "\r\n")).0)?;
                } else {
                    w.write_all(&encoding.encode(chunk).0)?;
                }
            }
            Ok(())
        })
        .map_err(|e| format!("cannot save {}: {e}", target.display()))?;

        if self.path.as_deref() != Some(target.as_path()) {
            self.path = Some(target.clone());
            self.hl.set_path(Some(&target));
        }
        self.recovered = None;
        self.disk_encoding = self.encoding;
        self.disk = DiskStamp::of(&target);
        self.external = None;
        self.mark_saved();
        Ok(())
    }

    /// Poll the disk. Returns true if the banner state changed.
    pub fn check_external(&mut self) -> bool {
        let Some(path) = &self.path else { return false };
        let now = DiskStamp::of(path);
        let previous = self.external;
        self.external = if now == self.disk {
            None
        } else {
            Some(now.map_or(External::Deleted, External::Modified))
        };
        previous != self.external
    }

    /// Acknowledge only the version that triggered the warning.
    pub fn ignore_external(&mut self) {
        self.disk = match self.external.take() {
            Some(External::Modified(stamp)) => Some(stamp),
            Some(External::Deleted) => None,
            None => return,
        };
        self.extra_dirty = true;
    }

    pub fn reload(&mut self, encoding: Option<&'static encoding_rs::Encoding>) -> Result<(), String> {
        let path = self.path.clone().ok_or("no file")?;
        if self.is_dirty() {
            return Err("Save your changes before reloading".into());
        }
        let l = fileio::read_text(&path, Some(encoding.unwrap_or(self.encoding)))?;
        let (line, col) = self.line_col(self.cursor);
        self.rope = Rope::from_str(&l.text);
        self.line_ending = l.line_ending;
        self.bom = l.bom;
        self.encoding = l.encoding;
        self.undo.clear();
        self.redo.clear();
        self.txn = None;
        self.clean_depth = Some(0);
        self.extra_dirty = false;
        self.barrier = false;
        self.disk_encoding = self.encoding;
        self.disk = DiskStamp::of(&path);
        self.external = None;
        self.rev += 1;
        self.hl.invalidate(0);
        let line = line.min(self.len_lines() - 1);
        let p = self.line_start(line) + col.min(self.line_len(line));
        self.set_selection(p, p);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        let mut d = Document::new_empty(1, 1, &EditorConfig::default());
        d.rope = Rope::from_str(text);
        d
    }
    fn text(d: &Document) -> String {
        d.rope.to_string()
    }

    #[test]
    fn typing_coalesces_by_word_and_undo_redo_roundtrip() {
        let mut d = doc("");
        for c in "hello world".chars() {
            d.insert_text(&c.to_string());
        }
        assert_eq!(text(&d), "hello world");
        assert!(d.undo());
        assert_eq!(text(&d), "hello "); // "world" undone
        assert!(d.undo());
        assert_eq!(text(&d), "hello");
        assert!(d.undo());
        assert_eq!(text(&d), "");
        assert!(d.redo() && d.redo() && d.redo());
        assert_eq!(text(&d), "hello world");
        assert_eq!(d.cursor, 11);
    }

    #[test]
    fn backspace_coalesces_and_restores_selection() {
        let mut d = doc("abcdef");
        d.set_cursor(6, false);
        d.backspace();
        d.backspace();
        d.backspace();
        assert_eq!(text(&d), "abc");
        d.undo();
        assert_eq!(text(&d), "abcdef");
        assert_eq!(d.cursor, 6);
    }

    #[test]
    fn dirty_tracking_follows_undo_depth() {
        let mut d = doc("");
        assert!(!d.is_dirty());
        d.insert_text("x");
        assert!(d.is_dirty());
        d.undo();
        assert!(!d.is_dirty());
        d.redo();
        assert!(d.is_dirty());
        d.mark_saved();
        assert!(!d.is_dirty());
        d.insert_text("y"); // must not merge into the pre-save entry
        assert!(d.is_dirty());
        d.undo();
        assert!(!d.is_dirty());
        assert_eq!(text(&d), "x");
    }

    #[test]
    fn dirty_is_not_falsely_clean_after_branching() {
        let mut d = doc("");
        d.insert_text("a");
        d.insert_text("\n");
        d.insert_text("b");
        d.mark_saved();
        d.undo();
        d.undo();
        d.insert_text("z");
        assert!(d.is_dirty());
        d.insert_text("\n");
        d.insert_text("q");
        assert!(d.is_dirty(), "different content with same undo depth must stay dirty");
    }

    #[test]
    fn auto_indent_and_brace_split() {
        let mut d = doc("    fn f() {}");
        d.set_cursor(d.len_chars() - 1, false); // between { and }
        d.insert_newline(true);
        assert_eq!(text(&d), "    fn f() {\n        \n    }");
        assert_eq!(d.line_col(d.cursor), (1, 8));
        let mut d = doc("  abc");
        d.set_cursor(5, false);
        d.insert_newline(true);
        assert_eq!(text(&d), "  abc\n  ");
        // cursor inside the indentation copies only the part before it
        let mut d = doc("    x");
        d.set_cursor(2, false);
        d.insert_newline(true);
        assert_eq!(text(&d), "  \n  " .to_string() + "  x");
    }

    #[test]
    fn tab_and_smart_backspace() {
        let mut d = doc("ab");
        d.set_cursor(2, false);
        d.tab_key(false);
        assert_eq!(text(&d), "ab  ");
        d.tab_key(false);
        assert_eq!(text(&d), "ab      ");
        let mut d = doc("        x");
        d.set_cursor(8, false);
        d.backspace();
        assert_eq!(text(&d), "    x");
        let mut d = doc("a");
        d.insert_spaces = false;
        d.set_cursor(1, false);
        d.tab_key(false);
        assert_eq!(text(&d), "a\t");
    }

    #[test]
    fn indent_and_dedent_selection() {
        let mut d = doc("a\n\nb\nc");
        d.set_selection(0, 4);
        d.tab_key(false);
        assert_eq!(text(&d), "    a\n\n    b\nc"); // empty line untouched
        assert_eq!(d.sel(), (4, 12));
        d.tab_key(true);
        assert_eq!(text(&d), "a\n\nb\nc");
        d.undo();
        assert_eq!(text(&d), "    a\n\n    b\nc");
    }

    #[test]
    fn vertical_motion_keeps_visual_column_over_tabs() {
        let mut d = doc("\tabcd\n12345678901\nxy");
        d.set_cursor(2, false); // after "\ta": vcol 5
        d.move_vertical(1, false);
        assert_eq!(d.line_col(d.cursor), (1, 5));
        d.move_vertical(1, false); // short line clamps...
        assert_eq!(d.line_col(d.cursor), (2, 2));
        d.move_vertical(-1, false); // ...but the wanted column is remembered
        assert_eq!(d.line_col(d.cursor), (1, 5));
    }

    #[test]
    fn word_motion_and_deletion() {
        let mut d = doc("foo_bar  baz.qux");
        d.set_cursor(0, false);
        d.word_right(false);
        assert_eq!(d.cursor, 9);
        d.word_right(false);
        assert_eq!(d.cursor, 12);
        d.word_left(false);
        assert_eq!(d.cursor, 9);
        d.set_cursor(16, false);
        d.delete_word_back();
        assert_eq!(text(&d), "foo_bar  baz.");
        d.select_word_at(3);
        assert_eq!(d.selected_text(), "foo_bar");
    }

    #[test]
    fn lines_duplicate_delete_move() {
        let mut d = doc("a\nb\nc");
        d.set_cursor(2, false);
        d.duplicate_line_or_selection();
        assert_eq!(text(&d), "a\nb\nb\nc");
        d.delete_lines();
        assert_eq!(text(&d), "a\nb\nc");
        d.set_cursor(2, false);
        assert!(d.move_lines(true));
        assert_eq!(text(&d), "b\na\nc");
        assert_eq!(d.line_col(d.cursor), (0, 0));
        assert!(!d.move_lines(true));
        assert!(d.move_lines(false) && d.move_lines(false));
        assert_eq!(text(&d), "a\nc\nb");
        assert!(!d.move_lines(false));
        let mut d = doc("a\nb\nc");
        d.set_cursor(4, false);
        d.delete_lines(); // last line: removes the preceding newline
        assert_eq!(text(&d), "a\nb");
        d.undo();
        assert_eq!(text(&d), "a\nb\nc");
    }

    #[test]
    fn replace_ranges_is_single_undo_step() {
        let mut d = doc("aXbXc");
        d.replace_ranges(&[(1, 2), (3, 4)], "--");
        assert_eq!(text(&d), "a--b--c");
        d.undo();
        assert_eq!(text(&d), "aXbXc");
    }

    #[test]
    fn crlf_and_bom_roundtrip_through_save() {
        let dir = std::env::temp_dir().join(format!("pisarnica-doc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("w.txt");
        std::fs::write(&p, b"\xEF\xBB\xBFone\r\ntwo\r\n").unwrap();
        let mut d = Document::open(1, &p, &EditorConfig::default()).unwrap();
        assert_eq!(d.line_ending, LineEnding::CrLf);
        assert_eq!(text(&d), "one\ntwo\n");
        d.set_cursor(d.len_chars(), false);
        d.insert_text("three");
        assert!(d.is_dirty());
        d.save(None).unwrap();
        assert!(!d.is_dirty());
        assert_eq!(std::fs::read(&p).unwrap(), b"\xEF\xBB\xBFone\r\ntwo\r\nthree");
        d.toggle_line_ending();
        assert!(d.is_dirty());
        d.save(None).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"\xEF\xBB\xBFone\ntwo\nthree");
    }

    #[test]
    fn central_european_roundtrip() {
        use encoding_rs::{ISO_8859_2, WINDOWS_1250};
        for (enc, prefix) in [(WINDOWS_1250, b"\x8a\x9a\x8e\x9e"), (ISO_8859_2, b"\xa9\xb9\xae\xbe")] {
            let p = std::env::temp_dir().join(format!("pisarnica-{}-{}", enc.name(), std::process::id()));
            let bytes = [prefix.as_slice(), b"\xc8\xe8\xc6\xe6\xd0\xf0\r\n"].concat();
            std::fs::write(&p, &bytes).unwrap();
            let mut d = Document::open(1, &p, &EditorConfig::default()).unwrap();
            assert_eq!(d.encoding, enc);
            assert_eq!(text(&d), "ŠšŽžČčĆćĐđ\n");
            d.save(None).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), bytes);
            d.convert_to(encoding_rs::UTF_8);
            assert!(d.is_dirty());
            d.save(None).unwrap();
            assert_eq!(std::fs::read_to_string(&p).unwrap(), "ŠšŽžČčĆćĐđ\r\n");
            d.convert_to(enc);
            d.save(None).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), bytes);
            std::fs::remove_file(p).unwrap();
        }
    }

    #[test]
    fn manual_encoding_and_failed_save_preserve_data() {
        let p = std::env::temp_dir().join(format!("pisarnica-manual-{}", std::process::id()));
        std::fs::write(&p, b"\xa9").unwrap();
        let mut d = Document::open(1, &p, &EditorConfig::default()).unwrap();
        d.reload(Some(encoding_rs::WINDOWS_1250)).unwrap();
        assert_eq!(text(&d), "©");
        d.reload(None).unwrap();
        assert_eq!(text(&d), "©");
        assert!(d.reload(Some(encoding_rs::UTF_8)).is_err());
        d.insert_text("Ж");
        assert!(d.reload(Some(encoding_rs::ISO_8859_2)).is_err());
        assert!(d.save(None).is_err());
        assert!(d.is_dirty());
        assert_eq!(text(&d), "Ж©");
        assert_eq!(std::fs::read(&p).unwrap(), b"\xa9");
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn save_checks_disk_without_polling() {
        let p = std::env::temp_dir().join(format!("pisarnica-conflict-{}", std::process::id()));
        std::fs::write(&p, "one").unwrap();
        let mut d = Document::open(1, &p, &EditorConfig::default()).unwrap();
        d.insert_text("local ");
        let replacement = p.with_extension("new");
        std::fs::write(&replacement, "two").unwrap();
        std::fs::rename(&replacement, &p).unwrap();
        assert!(d.save(None).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        std::fs::write(&p, "three").unwrap();
        d.ignore_external();
        assert!(d.save(None).is_err());
        assert!(d.is_dirty());
        d.ignore_external();
        d.save(None).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "local one");
        std::fs::remove_file(&p).unwrap();
        assert!(d.save(None).is_err());
        assert!(!p.exists());
        let copy = p.with_extension("copy");
        d.save(Some(copy.clone())).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "local one");
        std::fs::remove_file(copy).unwrap();
    }

    #[test]
    fn external_change_detection() {
        let dir = std::env::temp_dir().join(format!("pisarnica-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("e.txt");
        std::fs::write(&p, "v1").unwrap();
        let mut d = Document::open(1, &p, &EditorConfig::default()).unwrap();
        assert!(!d.check_external());
        std::fs::write(&p, "version two").unwrap(); // size changes -> detected regardless of mtime granularity
        assert!(d.check_external());
        assert!(matches!(d.external, Some(External::Modified(_))));
        d.reload(None).unwrap();
        assert_eq!(text(&d), "version two");
        assert!(!d.is_dirty());
        std::fs::remove_file(&p).unwrap();
        assert!(d.check_external());
        assert_eq!(d.external, Some(External::Deleted));
    }

    #[test]
    fn shift_pos_cases() {
        // insertion of 4 at 0 and at 10
        let ch = [(0, 0, 4), (10, 0, 4)];
        assert_eq!(shift_pos(0, &ch), 4);
        assert_eq!(shift_pos(5, &ch), 9);
        assert_eq!(shift_pos(10, &ch), 18);
        // deletion of 2 at 5
        assert_eq!(shift_pos(5, &[(5, 2, 0)]), 5);
        assert_eq!(shift_pos(6, &[(5, 2, 0)]), 5);
        assert_eq!(shift_pos(9, &[(5, 2, 0)]), 7);
    }
}
