//! The editor model: tabs, viewport/scrolling, mouse, search and the
//! toolkit-independent *view data* that the UI layer renders.
//!
//! Nothing in this file knows about Slint. `build_view()` slices only the visible
//! window of the active document, so its cost is O(visible rows) regardless of file
//! size, and long lines are clipped to the visible columns.

use crate::config::Config;
use crate::document::{cell_width, Document, External};
use crate::input::{Command, Key, KeyEvent};
use crate::search::{self, SearchState};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const MAX_MATCHES: usize = 100_000;
const MAX_SEARCH_CHARS: usize = 30_000_000;
const MAX_MATCH_LINE: usize = 20_000;

// ---- view data ---------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct SpanView {
    /// Visual column relative to the first visible column.
    pub col: i32,
    pub text: String,
    /// `highlight::TokenClass` as u8.
    pub kind: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineView {
    pub number: usize,
    pub spans: Vec<SpanView>,
}

/// A highlighted run of cells, relative to the viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct RectView {
    pub row: i32,
    pub col: i32,
    pub cols: i32,
}

#[derive(Clone, Debug, Default)]
pub struct StatusView {
    pub position: String,
    pub selection: String,
    pub indent: String,
    pub encoding: String,
    pub eol: String,
    pub language: String,
}

#[derive(Clone, Debug, Default)]
pub struct ViewData {
    pub tabs: Vec<(String, bool)>, // (title, dirty)
    pub active: usize,
    pub window_title: String,
    pub lines: Vec<LineView>,
    pub selections: Vec<RectView>,
    pub matches: Vec<RectView>,
    pub current_row: i32,
    pub current_number: usize,
    pub cursor_row: i32,
    pub cursor_col: i32,
    pub gutter_digits: i32,
    pub sub_x: f32,
    pub sub_y: f32,
    pub thumb_pos: f32,
    pub thumb_size: f32,
    pub status: StatusView,
    pub message: String,
    pub banner: String,
    pub find_status: String,
    pub find_no_match: bool,
    pub font_size: f32,
    pub activity: u64,
    pub dark: bool,
    pub hthumb_pos: f32,
    pub hthumb_size: f32,
    pub wrap: bool,
}

// ---- editor --------------------------------------------------------------------

struct WrapCache {
    doc: u64,
    rev: u64,
    width: usize,
    tab: usize,
    map: HashMap<usize, Rc<Vec<(usize, usize)>>>,
}

struct WrapPart {
    lines: Vec<LineView>,
    matches: Vec<RectView>,
    selections: Vec<RectView>,
    cursor_row: i32,
    cursor_col: i32,
    current_row: i32,
    sub_y: f32,
    thumb_pos: f32,
    thumb_size: f32,
}

/// Split one line (no terminator) into visual rows of at most `width` cells, preferring to
/// break after whitespace. Returns char ranges; an empty line is one empty range.
fn wrap_segments(chars: &[char], tab: usize, width: usize) -> Vec<(usize, usize)> {
    let n = chars.len();
    let mut vc = Vec::with_capacity(n + 1);
    let mut v = 0usize;
    vc.push(0);
    for &c in chars {
        v += if c == '\t' { tab - v % tab } else { cell_width(c) };
        vc.push(v);
    }
    let mut segs = Vec::new();
    let (mut start, mut last_break, mut i) = (0usize, 0usize, 0usize);
    while i < n {
        let c = chars[i];
        let ws = c == ' ' || c == '\t';
        if !ws && i > start && vc[i + 1] - vc[start] > width {
            let brk = if last_break > start { last_break } else { i };
            segs.push((start, brk));
            start = brk;
            last_break = 0;
            i = brk;
            continue;
        }
        i += 1;
        if ws {
            last_break = i;
        }
    }
    segs.push((start, n));
    segs
}

fn seg_of(segs: &[(usize, usize)], col: usize) -> usize {
    segs.iter().position(|&(_, e)| col < e).unwrap_or(segs.len() - 1)
}

fn line_segs(cache: &RefCell<WrapCache>, d: &Document, width: usize, line: usize) -> Rc<Vec<(usize, usize)>> {
    let mut c = cache.borrow_mut();
    if c.doc != d.id || c.rev != d.rev || c.width != width || c.tab != d.tab_width {
        *c = WrapCache { doc: d.id, rev: d.rev, width, tab: d.tab_width, map: HashMap::new() };
    }
    if let Some(s) = c.map.get(&line) {
        return s.clone();
    }
    let chars: Vec<char> = d.rope.line(line).chars().take(d.line_len(line)).collect();
    let segs = Rc::new(wrap_segments(&chars, d.tab_width, width));
    if c.map.len() > 4096 {
        c.map.clear();
    }
    c.map.insert(line, segs.clone());
    segs
}

struct ClickState {
    at: Instant,
    x: f64,
    y: f64,
    count: u8,
}

struct MatchCache {
    doc: u64,
    rev: u64,
    query: String,
    case: bool,
    all: Vec<(usize, usize)>,
}

pub struct Editor {
    pub cfg: Config,
    pub docs: Vec<Document>,
    pub active: usize,
    pub search: SearchState,
    pub message: String,
    cols_f: f64,
    rows_f: f64,
    char_w: f64,
    line_h: f64,
    next_id: u64,
    next_untitled: u32,
    click: Option<ClickState>,
    matches: Option<MatchCache>,
    longest_line_hint: usize,
    activity: u64,
    wrap_cache: RefCell<WrapCache>,
    wrap_max_top: f64,
    gutter_anchor: Option<usize>,
}

impl Editor {
    pub fn new(cfg: Config) -> Editor {
        let mut e = Editor {
            cfg,
            docs: Vec::new(),
            active: 0,
            search: SearchState::default(),
            message: String::new(),
            cols_f: 80.0,
            rows_f: 24.0,
            char_w: 8.0,
            line_h: 20.0,
            next_id: 1,
            next_untitled: 1,
            click: None,
            matches: None,
            longest_line_hint: 0,
            activity: 0,
            wrap_cache: RefCell::new(WrapCache { doc: 0, rev: 0, width: 0, tab: 0, map: HashMap::new() }),
            wrap_max_top: 0.0,
            gutter_anchor: None,
        };
        e.new_doc();
        e
    }

    pub fn d(&self) -> &Document {
        &self.docs[self.active]
    }
    pub fn dm(&mut self) -> &mut Document {
        &mut self.docs[self.active]
    }

    pub fn flash(&mut self, msg: impl Into<String>) {
        self.message = msg.into();
    }

    // ---- documents & tabs ---------------------------------------------------

    pub fn new_doc(&mut self) {
        let id = self.next_id;
        self.next_id += 1;
        let n = self.next_untitled;
        self.next_untitled += 1;
        self.docs.push(Document::new_empty(id, n, &self.cfg.editor));
        self.active = self.docs.len() - 1;
    }

    pub fn idx_of(&self, id: u64) -> Option<usize> {
        self.docs.iter().position(|d| d.id == id)
    }

    pub fn doc_by_id(&self, id: u64) -> Option<&Document> {
        self.idx_of(id).map(|i| &self.docs[i])
    }

    pub fn active_id(&self) -> u64 {
        self.d().id
    }

    pub fn open_path(&mut self, path: &Path, line: Option<usize>) -> Result<(), String> {
        self.open_encoded(path, line, None)
    }

    pub fn open_encoded(&mut self, path: &Path, line: Option<usize>, requested: Option<&'static encoding_rs::Encoding>) -> Result<(), String> {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let existing = self
            .docs
            .iter()
            .position(|d| d.path.as_ref().map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())) == Some(canon.clone()));
        if let Some(i) = existing {
            self.active = i;
        } else {
            let id = self.next_id;
            self.next_id += 1;
            let doc = match requested {
                Some(enc) => Document::open_encoded(id, &path, &self.cfg.editor, Some(enc))?,
                None => Document::open(id, &path, &self.cfg.editor)?,
            };
            let created = !path.exists();
            let encoding = doc.encoding;
            if self.docs.len() == 1 && self.docs[0].is_pristine() {
                self.docs[0] = doc;
                self.active = 0;
            } else {
                self.docs.push(doc);
                self.active = self.docs.len() - 1;
            }
            if created {
                self.flash(format!("New file: {}", path.display()));
            } else if requested.is_none() && encoding != encoding_rs::UTF_8 {
                self.flash(format!("Assumed {}. Use Encoding to reopen.", encoding.name()));
            }
        }
        if let Some(l) = line {
            self.goto_line(l);
        }
        Ok(())
    }

    pub fn goto_line(&mut self, line1: usize) {
        let d = self.dm();
        let line = line1.saturating_sub(1).min(d.len_lines() - 1);
        let p = d.line_start(line);
        d.set_cursor(p, false);
        let rows = self.rows_f;
        let d = self.dm();
        d.scroll_y = (line as f64 - rows / 2.0).max(0.0);
        self.ensure_cursor_visible();
    }

    pub fn remove_doc(&mut self, id: u64) {
        let Some(i) = self.idx_of(id) else { return };
        self.docs.remove(i);
        if self.docs.is_empty() {
            self.new_doc();
        } else if i < self.active || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1).min(self.docs.len() - 1);
        }
        self.matches = None;
    }

    pub fn switch_to(&mut self, i: usize) {
        if i < self.docs.len() {
            self.active = i;
            self.message.clear();
        }
    }
    /// Move a tab (drag & drop); the moved document stays/becomes the active one if it was.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        let n = self.docs.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let d = self.docs.remove(from);
        self.docs.insert(to, d);
        if self.active == from {
            self.active = to;
        } else if from < self.active && to >= self.active {
            self.active -= 1;
        } else if from > self.active && to <= self.active {
            self.active += 1;
        }
    }
    pub fn next_tab(&mut self) {
        self.switch_to((self.active + 1) % self.docs.len());
    }
    pub fn prev_tab(&mut self) {
        self.switch_to((self.active + self.docs.len() - 1) % self.docs.len());
    }

    pub fn save_doc(&mut self, id: u64, path: Option<PathBuf>) -> Result<(), String> {
        let i = self.idx_of(id).ok_or("document is gone")?;
        let path = path.map(|p| std::path::absolute(&p).unwrap_or(p));
        self.docs[i].save(path)?;
        let t = self.docs[i].title();
        self.flash(format!("Saved {t}"));
        Ok(())
    }

    /// Poll the active document for external changes. True if the UI must refresh.
    pub fn poll_external(&mut self) -> bool {
        if !self.cfg.editor.check_external_changes {
            return false;
        }
        self.dm().check_external()
    }

    pub fn reload_active(&mut self, encoding: Option<&'static encoding_rs::Encoding>) {
        match self.dm().reload(encoding) {
            Ok(()) => self.flash("Reloaded from disk"),
            Err(e) => self.flash(e),
        }
    }

    pub fn apply_config(&mut self, cfg: Config) {
        for d in &mut self.docs {
            d.tab_width = cfg.editor.tab_width;
            d.insert_spaces = cfg.editor.insert_spaces;
            d.wrap_row = 0.0;
            d.hl.set_enabled(cfg.editor.syntax_highlighting);
        }
        self.cfg = cfg;
    }

    // ---- viewport & scrolling -----------------------------------------------

    pub fn set_viewport(&mut self, width_px: f64, height_px: f64, char_w: f64, line_h: f64) {
        if char_w > 0.0 && line_h > 0.0 {
            self.char_w = char_w;
            self.line_h = line_h;
            self.cols_f = (width_px / char_w).max(1.0);
            self.rows_f = (height_px / line_h).max(1.0);
        }
        self.clamp_scroll();
    }

    fn max_scroll_y(&self) -> f64 {
        (self.d().len_lines() as f64 - self.rows_f + 1.0).max(0.0)
    }

    fn wrap_on(&self) -> bool {
        self.cfg.editor.word_wrap
    }
    fn wrap_width(&self) -> usize {
        (self.cols_f.floor() as usize).max(2)
    }
    fn segs(&self, line: usize) -> Rc<Vec<(usize, usize)>> {
        line_segs(&self.wrap_cache, self.d(), self.wrap_width(), line)
    }

    /// Move `n` visual rows from (line, seg), clamped to the document.
    fn step_rows(&self, line: usize, seg: usize, n: isize) -> (usize, usize) {
        let total = self.d().len_lines();
        let (mut l, mut k, mut n) = (line, seg, n);
        while n > 0 {
            if k + 1 < self.segs(l).len() {
                k += 1;
            } else if l + 1 < total {
                l += 1;
                k = 0;
            } else {
                break;
            }
            n -= 1;
        }
        while n < 0 {
            if k > 0 {
                k -= 1;
            } else if l > 0 {
                l -= 1;
                k = self.segs(l).len() - 1;
            } else {
                break;
            }
            n += 1;
        }
        (l, k)
    }

    fn clamp_wrap(&mut self) {
        let rows = (self.rows_f.floor() as usize).max(1);
        let total = self.d().len_lines();
        let last_l = total - 1;
        let last_k = self.segs(last_l).len() - 1;
        let (ml, mk) = self.step_rows(last_l, last_k, -((rows - 1) as isize));
        self.wrap_max_top = ml as f64 + mk as f64 / self.segs(ml).len() as f64;
        let (sy, wr) = (self.d().scroll_y, self.d().wrap_row);
        let l = (sy.max(0.0).floor() as usize).min(total - 1);
        let k = (wr.max(0.0).floor() as usize).min(self.segs(l).len() - 1);
        let mut frac = if wr > 0.0 { wr - wr.floor() } else { 0.0 };
        let (mut l, mut k) = (l, k);
        if (l, k) >= (ml, mk) {
            l = ml;
            k = mk;
            frac = 0.0;
        }
        let d = self.dm();
        d.scroll_y = l as f64;
        d.wrap_row = k as f64 + frac;
        d.scroll_x = 0.0;
    }

    fn clamp_scroll(&mut self) {
        if self.wrap_on() {
            return self.clamp_wrap();
        }
        let maxy = self.max_scroll_y();
        let maxx = (self.longest_line_hint as f64 - self.cols_f * 0.5).max(0.0);
        let d = self.dm();
        d.wrap_row = 0.0;
        d.scroll_y = d.scroll_y.clamp(0.0, maxy);
        d.scroll_x = d.scroll_x.clamp(0.0, maxx.max(d.scroll_x.min(0.0)));
    }

    pub fn scroll_by(&mut self, d_cols: f64, d_lines: f64) {
        if self.wrap_on() {
            let (l, wr) = (self.d().scroll_y.floor() as usize, self.d().wrap_row);
            let k = wr.floor() as usize;
            let total = wr + d_lines;
            let fl = total.floor();
            let (nl, nk) = self.step_rows(l, k, (fl - k as f64) as isize);
            let frac = if (nl, nk) == (0, 0) && total < 0.0 { 0.0 } else { total - fl };
            let d = self.dm();
            d.scroll_y = nl as f64;
            d.wrap_row = nk as f64 + frac;
            return self.clamp_wrap();
        }
        let d = self.dm();
        d.scroll_y += d_lines;
        d.scroll_x += d_cols;
        self.clamp_scroll();
    }

    /// Wheel / touchpad deltas in logical pixels (positive = content moves down/right).
    pub fn scroll_pixels(&mut self, dx: f64, dy: f64) {
        let (cw, lh) = (self.char_w, self.line_h);
        self.scroll_by(-dx / cw, -dy / lh);
    }

    /// Vertical scrollbar drag: `f` in 0..=1 of the track.
    pub fn scroll_to_fraction(&mut self, f: f64) {
        if self.wrap_on() {
            self.clamp_wrap();
            let top = f.clamp(0.0, 1.0) * self.wrap_max_top;
            let d = self.dm();
            d.scroll_y = top.floor();
            d.wrap_row = 0.0;
            return self.clamp_wrap();
        }
        let maxy = self.max_scroll_y();
        self.dm().scroll_y = f.clamp(0.0, 1.0) * maxy;
    }

    /// Horizontal scrollbar drag.
    pub fn hscroll_to_fraction(&mut self, f: f64) {
        let maxx = (self.longest_line_hint as f64 - self.cols_f * 0.5).max(0.0);
        self.dm().scroll_x = f.clamp(0.0, 1.0) * maxx;
        self.clamp_scroll();
    }

    pub fn page_rows(&self) -> usize {
        (self.rows_f as usize).saturating_sub(1).max(1)
    }

    fn ensure_visible_wrap(&mut self) {
        let rows = (self.rows_f.floor() as usize).max(1);
        let (line, col, sy, wr) = {
            let d = self.d();
            let (l, c) = d.line_col(d.cursor);
            (l, c, d.scroll_y, d.wrap_row)
        };
        let k = seg_of(&self.segs(line), col);
        let top = (sy.floor() as usize, wr.floor() as usize);
        let cur = (line, k);
        let newtop = if cur < top {
            Some(cur)
        } else {
            let mut pos = top;
            let mut found = false;
            for _ in 0..rows {
                if pos == cur {
                    found = true;
                    break;
                }
                let nx = self.step_rows(pos.0, pos.1, 1);
                if nx == pos {
                    break;
                }
                pos = nx;
            }
            if found { None } else { Some(self.step_rows(line, k, -((rows - 1) as isize))) }
        };
        if let Some((l, k)) = newtop {
            let d = self.dm();
            d.scroll_y = l as f64;
            d.wrap_row = k as f64;
        }
        self.clamp_wrap();
    }

    pub fn ensure_cursor_visible(&mut self) {
        if self.wrap_on() {
            return self.ensure_visible_wrap();
        }
        let (rows, cols) = (self.rows_f, self.cols_f);
        let d = self.dm();
        let (line, col) = d.line_col(d.cursor);
        let vcol = d.vcol_of(line, col) as f64;
        let l = line as f64;
        if l < d.scroll_y {
            d.scroll_y = l;
        } else if l + 1.0 > d.scroll_y + rows {
            d.scroll_y = l + 1.0 - rows;
        }
        let margin = 4.0f64.min(cols / 4.0);
        if vcol < d.scroll_x {
            d.scroll_x = (vcol - margin).max(0.0);
        } else if vcol + 1.0 > d.scroll_x + cols {
            d.scroll_x = vcol + 1.0 - cols + margin;
        }
        self.longest_line_hint = self.longest_line_hint.max(vcol as usize + 1);
        self.clamp_scroll();
    }

    // ---- mouse --------------------------------------------------------------

    /// Logical line under a y coordinate of the text area / gutter.
    fn line_at_y(&self, y: f64) -> usize {
        let d = self.d();
        if self.wrap_on() {
            let row = (y / self.line_h + d.wrap_row.fract()).floor().max(0.0) as isize;
            return self.step_rows(d.scroll_y.floor() as usize, d.wrap_row.floor() as usize, row).0;
        }
        let row = (y / self.line_h + d.scroll_y).floor();
        (row.max(0.0) as usize).min(d.len_lines() - 1)
    }

    fn pos_at(&self, x: f64, y: f64) -> usize {
        let d = self.d();
        if self.wrap_on() {
            let row = (y / self.line_h + d.wrap_row.fract()).floor().max(0.0) as isize;
            let (l, k) = self.step_rows(d.scroll_y.floor() as usize, d.wrap_row.floor() as usize, row);
            let segs = self.segs(l);
            let (s, e) = segs[k];
            let v0 = d.vcol_of(l, s) as f64;
            let c = d.col_of_vcol(l, v0 + (x / self.char_w).max(0.0));
            let hi = if k + 1 == segs.len() { e } else { e.saturating_sub(1).max(s) };
            return d.line_start(l) + c.clamp(s, hi);
        }
        let row = (y / self.line_h + d.scroll_y).floor();
        let line = (row.max(0.0) as usize).min(d.len_lines() - 1);
        let vcol = x / self.char_w + d.scroll_x;
        d.line_start(line) + d.col_of_vcol(line, vcol.max(0.0))
    }

    pub fn mouse_down(&mut self, x: f64, y: f64, shift: bool) {
        self.message.clear();
        let now = Instant::now();
        let count = match &self.click {
            Some(c) if now.duration_since(c.at) < Duration::from_millis(400) && (c.x - x).abs() < 5.0 && (c.y - y).abs() < 5.0 => (c.count % 3) + 1,
            _ => 1,
        };
        self.click = Some(ClickState { at: now, x, y, count });
        let pos = self.pos_at(x, y);
        let d = self.dm();
        match count {
            1 => d.set_cursor(pos, shift),
            2 => d.select_word_at(pos),
            _ => {
                let l = d.line_of(pos);
                d.select_line(l);
            }
        }
        self.activity += 1;
    }

    /// Click on a line number: select the whole line; drag extends by whole lines.
    pub fn gutter_down(&mut self, y: f64, shift: bool) {
        self.message.clear();
        let l = self.line_at_y(y);
        if shift && self.d().has_selection() {
            self.gutter_anchor = Some(self.d().line_of(self.d().anchor));
            self.gutter_drag(y);
        } else {
            self.gutter_anchor = Some(l);
            self.dm().select_line(l);
        }
        self.activity += 1;
    }

    pub fn gutter_drag(&mut self, y: f64) {
        let Some(a) = self.gutter_anchor else { return };
        let view_h = self.rows_f * self.line_h;
        if y < 0.0 {
            self.scroll_by(0.0, y / self.line_h * 0.3);
        } else if y > view_h {
            self.scroll_by(0.0, (y - view_h) / self.line_h * 0.3);
        }
        let l = self.line_at_y(y);
        let d = self.dm();
        let next = |d: &Document, x: usize| if x + 1 < d.len_lines() { d.line_start(x + 1) } else { d.len_chars() };
        if l >= a {
            let (s, e) = (d.line_start(a), next(d, l));
            d.set_selection(s, e);
        } else {
            let (s, e) = (next(d, a), d.line_start(l));
            d.set_selection(s, e);
        }
        self.activity += 1;
    }

    /// Up / Down / PageUp / PageDown over *visual* rows (word-wrap mode).
    fn move_vertical_wrap(&mut self, delta: isize, extend: bool) {
        let (line, col, want_opt) = {
            let d = self.d();
            let (l, c) = d.line_col(d.cursor);
            (l, c, d.want_col)
        };
        let segs = self.segs(line);
        let k = seg_of(&segs, col);
        let want = want_opt.unwrap_or_else(|| self.d().vcol_of(line, col) - self.d().vcol_of(line, segs[k].0));
        let (nl, nk) = self.step_rows(line, k, delta);
        if (nl, nk) == (line, k) {
            let d = self.dm();
            let pos = if delta < 0 { 0 } else { d.len_chars() };
            d.set_cursor(pos, extend);
            d.want_col = Some(want);
            return;
        }
        let nsegs = self.segs(nl);
        let (s, e) = nsegs[nk];
        let d = self.dm();
        let target = d.vcol_of(nl, s) + want;
        let c = d.col_of_vcol(nl, target as f64);
        let hi = if nk + 1 == nsegs.len() { e } else { e.saturating_sub(1).max(s) };
        let pos = d.line_start(nl) + c.clamp(s, hi);
        d.set_cursor(pos, extend);
        d.want_col = Some(want);
    }

    fn home_end_wrap(&mut self, end: bool, extend: bool) {
        let (line, col) = {
            let d = self.d();
            d.line_col(d.cursor)
        };
        let segs = self.segs(line);
        let k = seg_of(&segs, col);
        let (s, e) = segs[k];
        let last = k + 1 == segs.len();
        let d = self.dm();
        if end {
            let c = if last { e } else { e.saturating_sub(1).max(s) };
            d.set_cursor(d.line_start(line) + c, extend);
        } else if k == 0 {
            d.home(extend);
        } else {
            d.set_cursor(d.line_start(line) + s, extend);
        }
    }

    /// Right click: keep an existing selection if the click is inside it, otherwise move the cursor.
    pub fn context_click(&mut self, x: f64, y: f64) {
        let pos = self.pos_at(x, y);
        let (s, e) = self.d().sel();
        if !(self.d().has_selection() && pos >= s && pos <= e) {
            self.dm().set_cursor(pos, false);
        }
        self.activity += 1;
    }

    pub fn mouse_drag(&mut self, x: f64, y: f64) {
        let view_h = self.rows_f * self.line_h;
        let view_w = self.cols_f * self.char_w;
        let mut dy = 0.0;
        let mut dx = 0.0;
        if y < 0.0 {
            dy = y / self.line_h * 0.3;
        } else if y > view_h {
            dy = (y - view_h) / self.line_h * 0.3;
        }
        if x < 0.0 {
            dx = x / self.char_w * 0.3;
        } else if x > view_w {
            dx = (x - view_w) / self.char_w * 0.3;
        }
        if dx != 0.0 || dy != 0.0 {
            self.scroll_by(dx, dy);
        }
        let pos = self.pos_at(x, y);
        let d = self.dm();
        d.cursor = pos.min(d.len_chars());
        self.activity += 1;
    }

    // ---- keyboard editing -----------------------------------------------------

    /// Handle a key that edits or moves the cursor. Returns false if not ours.
    pub fn edit_key(&mut self, ev: &KeyEvent) -> bool {
        let (shift, ctrl, alt) = (ev.shift, ev.ctrl, ev.alt);
        let auto_indent = self.cfg.editor.auto_indent;
        let page = self.page_rows() as isize;
        self.message.clear();
        if self.wrap_on() {
            let mut done = true;
            match &ev.key {
                Key::Up => self.move_vertical_wrap(-1, shift),
                Key::Down => self.move_vertical_wrap(1, shift),
                Key::PageUp => self.move_vertical_wrap(-page, shift),
                Key::PageDown => self.move_vertical_wrap(page, shift),
                Key::Home if !ctrl => self.home_end_wrap(false, shift),
                Key::End if !ctrl => self.home_end_wrap(true, shift),
                _ => done = false,
            }
            if done {
                self.activity += 1;
                self.ensure_cursor_visible();
                return true;
            }
        }
        let d = &mut self.docs[self.active];
        let handled = match &ev.key {
            Key::Left => {
                if ctrl { d.word_left(shift) } else { d.move_left(shift) }
                true
            }
            Key::Right => {
                if ctrl { d.word_right(shift) } else { d.move_right(shift) }
                true
            }
            Key::Up => {
                d.move_vertical(-1, shift);
                true
            }
            Key::Down => {
                d.move_vertical(1, shift);
                true
            }
            Key::PageUp => {
                d.move_vertical(-page, shift);
                true
            }
            Key::PageDown => {
                d.move_vertical(page, shift);
                true
            }
            Key::Home => {
                if ctrl { d.set_cursor(0, shift) } else { d.home(shift) }
                true
            }
            Key::End => {
                if ctrl { d.set_cursor(d.len_chars(), shift) } else { d.end(shift) }
                true
            }
            Key::Backspace => {
                if ctrl { d.delete_word_back() } else { d.backspace() }
                true
            }
            Key::Delete => {
                if ctrl { d.delete_word_forward() } else { d.delete() }
                true
            }
            Key::Enter => {
                d.insert_newline(auto_indent);
                true
            }
            Key::Tab => {
                d.tab_key(false);
                true
            }
            Key::Backtab => {
                d.tab_key(true);
                true
            }
            Key::Insert => true,
            Key::Char(s) if !ctrl && !alt && !ev.meta => {
                let printable: String = s.chars().filter(|c| !c.is_control()).collect();
                if printable.is_empty() {
                    false
                } else {
                    d.insert_text(&printable);
                    true
                }
            }
            _ => false,
        };
        if handled {
            self.activity += 1;
            self.ensure_cursor_visible();
        }
        handled
    }

    pub fn run_edit_command(&mut self, cmd: &Command) -> bool {
        let page_rows = self.page_rows();
        let _ = page_rows;
        let d = &mut self.docs[self.active];
        let ok = match cmd {
            Command::Undo => d.undo(),
            Command::Redo => d.redo(),
            Command::SelectAll => {
                d.select_all();
                true
            }
            Command::DuplicateLine => {
                d.duplicate_line_or_selection();
                true
            }
            Command::DeleteLine => {
                d.delete_lines();
                true
            }
            Command::MoveLineUp => d.move_lines(true),
            Command::MoveLineDown => d.move_lines(false),
            Command::ToggleLineEnding => {
                d.toggle_line_ending();
                true
            }
            Command::ToggleIndent => {
                d.insert_spaces = !d.insert_spaces;
                true
            }
            _ => false,
        };
        self.activity += 1;
        self.ensure_cursor_visible();
        ok
    }

    pub fn copy_text(&self) -> Option<String> {
        let d = self.d();
        d.has_selection().then(|| d.selected_text())
    }

    pub fn cut_text(&mut self) -> Option<String> {
        let t = self.copy_text()?;
        self.dm().delete_selection();
        self.ensure_cursor_visible();
        Some(t)
    }

    pub fn paste_text(&mut self, text: &str) {
        self.dm().paste(text);
        self.ensure_cursor_visible();
    }

    pub fn toggle_wrap(&mut self) {
        self.cfg.editor.word_wrap = !self.cfg.editor.word_wrap;
        for d in &mut self.docs {
            d.wrap_row = 0.0;
            d.scroll_x = 0.0;
            d.want_col = None;
        }
        self.ensure_cursor_visible();
        self.activity += 1;
    }

    pub fn zoom(&mut self, delta: f32) {
        self.cfg.font.size = (self.cfg.font.size + delta).clamp(6.0, 72.0);
    }
    pub fn zoom_reset(&mut self, base: f32) {
        self.cfg.font.size = base;
    }

    // ---- search ---------------------------------------------------------------

    pub fn open_find(&mut self) {
        self.search.active = true;
        let d = self.d();
        if d.has_selection() {
            let t = d.selected_text();
            if !t.contains('\n') && t.chars().count() <= 200 {
                self.search.query = t;
            }
        }
    }

    pub fn close_find(&mut self) {
        self.search.active = false;
    }

    fn select_match(&mut self, s: usize, e: usize) {
        let d = self.dm();
        d.set_selection(s, e);
        let (line, _) = d.line_col(s);
        let (rows, top) = (self.rows_f, self.d().scroll_y);
        // Centre the hit when it is off-screen.
        if (line as f64) < top || (line as f64) + 1.0 > top + rows {
            self.dm().scroll_y = (line as f64 - rows / 2.0).max(0.0);
        }
        self.ensure_cursor_visible();
        self.activity += 1;
    }

    /// The query text changed: jump to the first match at/after the selection start.
    pub fn find_query_changed(&mut self, q: String) {
        self.search.query = q;
        self.search.active = true;
        if self.search.query.is_empty() {
            return;
        }
        let from = self.d().sel().0;
        let needle = self.search.needle();
        if let Some((s, e)) = search::find_next(&self.d().rope, &needle, from, self.search.case_sensitive) {
            self.select_match(s, e);
        }
    }

    pub fn set_case_sensitive(&mut self, on: bool) {
        self.search.case_sensitive = on;
        let q = self.search.query.clone();
        self.find_query_changed(q);
    }

    pub fn find_step(&mut self, forward: bool) -> bool {
        if self.search.query.is_empty() {
            return false;
        }
        let needle = self.search.needle();
        let case = self.search.case_sensitive;
        let (s0, e0) = self.d().sel();
        let hit = if forward { search::find_next(&self.d().rope, &needle, e0, case) } else { search::find_prev(&self.d().rope, &needle, s0, case) };
        match hit {
            Some((s, e)) => {
                self.select_match(s, e);
                true
            }
            None => {
                self.flash("No matches");
                false
            }
        }
    }

    fn selection_is_match(&self) -> bool {
        let d = self.d();
        if !d.has_selection() {
            return false;
        }
        let (s, e) = d.sel();
        let q: Vec<char> = self.search.needle();
        if e - s != q.len() {
            return false;
        }
        let sel: Vec<char> = d.rope.slice(s..e).chars().collect();
        if self.search.case_sensitive {
            sel == q
        } else {
            sel.iter().zip(&q).all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
        }
    }

    pub fn replace_one(&mut self, with: &str) {
        if self.search.query.is_empty() {
            return;
        }
        if self.selection_is_match() {
            let w = crate::document::normalize_newlines(with);
            self.dm().paste(&w);
        }
        self.find_step(true);
    }

    pub fn replace_all(&mut self, with: &str) -> usize {
        if self.search.query.is_empty() {
            return 0;
        }
        let needle = self.search.needle();
        let all = search::find_all(&self.d().rope, &needle, self.search.case_sensitive, usize::MAX);
        let n = all.len();
        if n > 0 {
            let w = crate::document::normalize_newlines(with);
            self.dm().replace_ranges(&all, &w);
            self.ensure_cursor_visible();
        }
        self.flash(if n == 1 { "Replaced 1 occurrence".to_string() } else { format!("Replaced {n} occurrences") });
        n
    }

    fn all_matches(&mut self) -> &[(usize, usize)] {
        let d = &self.docs[self.active];
        let valid = matches!(&self.matches, Some(m) if m.doc == d.id && m.rev == d.rev && m.query == self.search.query && m.case == self.search.case_sensitive);
        if !valid {
            let all = if d.len_chars() > MAX_SEARCH_CHARS {
                Vec::new()
            } else {
                search::find_all(&d.rope, &self.search.needle(), self.search.case_sensitive, MAX_MATCHES)
            };
            self.matches = Some(MatchCache { doc: d.id, rev: d.rev, query: self.search.query.clone(), case: self.search.case_sensitive, all });
        }
        &self.matches.as_ref().unwrap().all
    }

    fn find_status(&mut self) -> (String, bool) {
        if !self.search.active || self.search.query.is_empty() {
            return (String::new(), false);
        }
        if self.d().len_chars() > MAX_SEARCH_CHARS {
            return (String::new(), false);
        }
        let sel_start = self.d().sel().0;
        let sel_is_match = self.selection_is_match();
        let all = self.all_matches();
        if all.is_empty() {
            return ("No results".into(), true);
        }
        let n = all.len();
        let plus = if n >= MAX_MATCHES { "+" } else { "" };
        let idx = all.partition_point(|m| m.0 < sel_start);
        if sel_is_match && idx < n && all[idx].0 == sel_start {
            (format!("{} of {n}{plus}", idx + 1), false)
        } else {
            (format!("{n}{plus} matches"), false)
        }
    }

    // ---- view building ------------------------------------------------------------

    fn wrap_view(&mut self, rows_vis: usize) -> WrapPart {
        let case = self.search.case_sensitive;
        let needle = if self.search.active { search::prepare(&self.search.needle(), case) } else { None };
        let highlight_cur = self.cfg.editor.highlight_current_line;
        let w = self.wrap_width();
        let max_top = self.wrap_max_top;
        let cache = &self.wrap_cache;
        let d = &mut self.docs[self.active];
        let total = d.len_lines();
        let tab = d.tab_width;
        let first_line = (d.scroll_y.floor() as usize).min(total - 1);
        let first_k = d.wrap_row.floor() as usize;
        let sub_y = d.wrap_row.fract() as f32;
        let last_line = (first_line + rows_vis).min(total);
        let classes = d.hl.lines(&d.rope, first_line, last_line);
        let has_sel = d.has_selection();
        let sel = if has_sel { Some(d.sel()) } else { None };
        let (cl, cc) = d.line_col(d.cursor);

        let mut out = WrapPart { lines: Vec::new(), matches: Vec::new(), selections: Vec::new(), cursor_row: -1, cursor_col: 0, current_row: -1, sub_y, thumb_pos: 0.0, thumb_size: 1.0 };
        let mut buf = Vec::new();
        let (mut row, mut l, mut k0) = (0usize, first_line, first_k);
        while row < rows_vis && l < total {
            let len = d.line_len(l);
            let chars: Vec<char> = d.rope.line(l).chars().take(len).collect();
            let segs = line_segs(cache, d, w, l);
            let mut vc = Vec::with_capacity(len + 1);
            let mut v = 0usize;
            vc.push(0);
            for &c in &chars {
                v += if c == '\t' { tab - v % tab } else { cell_width(c) };
                vc.push(v);
            }
            let ls = d.line_start(l);
            let sel_range = sel.and_then(|(s, e)| {
                let (a, b) = (s.max(ls), e.min(ls + len + 1));
                (a < b).then(|| (a - ls, (b - ls).min(len), b - ls > len))
            });
            buf.clear();
            if let Some(n) = &needle {
                if len <= MAX_MATCH_LINE {
                    search::matches_in(&chars, n, case, &mut buf);
                }
            }
            let nlen = needle.as_ref().map(|n| n.len()).unwrap_or(0);
            let k_first = k0.min(segs.len() - 1);
            for k in k_first..segs.len() {
                if row >= rows_vis {
                    break;
                }
                let (s, e) = segs[k];
                let spans = build_spans(chars.iter().copied(), &classes[l - first_line], tab, vc[s], vc[e]);
                out.lines.push(LineView { number: if k == 0 { l + 1 } else { 0 }, spans });
                for &m in &buf {
                    let (a, b) = (m.max(s), (m + nlen).min(e));
                    if a < b {
                        out.matches.push(RectView { row: row as i32, col: (vc[a] - vc[s]) as i32, cols: (vc[b] - vc[a]) as i32 });
                    }
                }
                if let Some((st, en, nl)) = sel_range {
                    let (a, b) = (st.max(s), en.min(e));
                    let mut r = if a < b { Some(((vc[a] - vc[s]) as i32, (vc[b] - vc[a]) as i32)) } else { None };
                    if nl && k + 1 == segs.len() {
                        r = Some(match r {
                            Some((c, w)) => (c, w + 1),
                            None => ((vc[e] - vc[s]) as i32, 1),
                        });
                    }
                    if let Some((col, cols)) = r {
                        out.selections.push(RectView { row: row as i32, col, cols });
                    }
                }
                if l == cl && seg_of(&segs, cc) == k {
                    out.cursor_row = row as i32;
                    out.cursor_col = (vc[cc.min(len)] - vc[s]) as i32;
                    if highlight_cur && !has_sel {
                        out.current_row = row as i32;
                    }
                }
                row += 1;
            }
            k0 = 0;
            l += 1;
        }
        if max_top > 0.0 {
            out.thumb_size = (((l - first_line).max(1)) as f64 / total as f64).clamp(0.02, 1.0) as f32;
            let top = first_line as f64 + d.wrap_row / segs_len_hint(cache, d, w, first_line);
            out.thumb_pos = ((top / max_top).clamp(0.0, 1.0) * (1.0 - out.thumb_size as f64)) as f32;
        }
        out
    }

    pub fn build_view(&mut self) -> ViewData {
        self.clamp_scroll();
        let (find_status, find_no_match) = self.find_status();
        let rows_vis = self.rows_f.ceil() as usize + 1;
        let cols_win = self.cols_f.ceil() as usize + 2;
        let case = self.search.case_sensitive;
        let needle = if self.search.active { search::prepare(&self.search.needle(), case) } else { None };
        let highlight_cur = self.cfg.editor.highlight_current_line;
        let rows_f = self.rows_f;
        let message = self.message.clone();
        let font_size = self.cfg.font.size;
        let tabs: Vec<(String, bool)> = self.docs.iter().map(|d| (d.title(), d.is_dirty())).collect();
        let active = self.active;
        let activity = self.activity;
        let dark = self.cfg.is_dark();
        let mut longest = self.longest_line_hint;

        let d = &mut self.docs[self.active];
        let total = d.len_lines();
        let first_line = d.scroll_y.floor() as usize;
        let mut sub_y = (d.scroll_y - d.scroll_y.floor()) as f32;
        let first_col = d.scroll_x.floor() as usize;
        let mut sub_x = (d.scroll_x - d.scroll_x.floor()) as f32;
        let last_line = (first_line + rows_vis).min(total);
        let tab = d.tab_width;

        let classes = d.hl.lines(&d.rope, first_line, last_line);
        let mut lines: Vec<LineView> = Vec::with_capacity(last_line.saturating_sub(first_line));
        let mut matches: Vec<RectView> = Vec::new();
        let mut buf = Vec::new();
        for (i, l) in (first_line..last_line).enumerate() {
            let spans = build_spans(d.rope.line(l).chars(), &classes[i], tab, first_col, first_col + cols_win);
            lines.push(LineView { number: l + 1, spans });
            let len = d.line_len(l);
            longest = longest.max(len.min(100_000));

            if let Some(n) = &needle {
                if len <= MAX_MATCH_LINE {
                    let chars: Vec<char> = d.rope.line(l).chars().take(len).collect();
                    buf.clear();
                    search::matches_in(&chars, n, case, &mut buf);
                    for &m in &buf {
                        let v0 = vcol_in(&chars, m, tab);
                        let v1 = vcol_in(&chars, m + n.len(), tab);
                        matches.push(RectView { row: (l - first_line) as i32, col: v0 as i32 - first_col as i32, cols: (v1 - v0) as i32 });
                    }
                }
            }
        }

        // selection
        let mut selections: Vec<RectView> = Vec::new();
        if d.has_selection() {
            let (s, e) = d.sel();
            let (sl, sc) = d.line_col(s);
            let (el, ec) = d.line_col(e);
            let from = sl.max(first_line);
            let to = el.min(last_line.saturating_sub(1));
            for l in from..=to {
                if l < first_line || l >= last_line {
                    continue;
                }
                let start_v = if l == sl { d.vcol_of(l, sc) } else { 0 };
                let end_v = if l == el {
                    d.vcol_of(l, ec)
                } else if d.line_len(l) > MAX_MATCH_LINE {
                    first_col + cols_win
                } else {
                    d.vcol_of(l, d.line_len(l)) + 1
                };
                let cols = end_v as i32 - start_v as i32;
                if cols > 0 {
                    selections.push(RectView { row: (l - first_line) as i32, col: start_v as i32 - first_col as i32, cols });
                }
            }
        }

        // cursor + current line
        let (cl, cc) = d.line_col(d.cursor);
        let cvcol = d.vcol_of(cl, cc);
        let in_view = cl >= first_line && cl < last_line;
        let (mut cursor_row, mut cursor_col) = if in_view { ((cl - first_line) as i32, cvcol as i32 - first_col as i32) } else { (-1, 0) };
        let mut current_row = if highlight_cur && in_view && !d.has_selection() { (cl - first_line) as i32 } else { -1 };

        // scrollbar
        let maxy = (total as f64 - rows_f + 1.0).max(0.0);
        let mut thumb_size = (rows_f / (total as f64 + 1.0)).clamp(0.02, 1.0);
        let mut thumb_pos = if maxy > 0.0 { d.scroll_y / maxy * (1.0 - thumb_size) } else { 0.0 };

        let wrap = self.cfg.editor.word_wrap;
        let (mut hthumb_pos, mut hthumb_size) = (0.0f64, 1.0f64);
        let maxx = (longest as f64 - self.cols_f * 0.5).max(0.0);
        if !wrap && maxx > 0.0 {
            hthumb_size = (self.cols_f / (maxx + self.cols_f)).clamp(0.05, 1.0);
            hthumb_pos = (d.scroll_x / maxx).clamp(0.0, 1.0) * (1.0 - hthumb_size);
        }
        let (dirty_cl, dirty_cvcol) = (cl, cvcol);
        let _ = (dirty_cl, dirty_cvcol);

        let sel_len = if d.has_selection() { let (s, e) = d.sel(); e - s } else { 0 };
        let status = StatusView {
            position: format!("Ln {}, Col {}", cl + 1, cvcol + 1),
            selection: if sel_len > 0 { format!("({} selected)", sel_len) } else { String::new() },
            indent: if d.insert_spaces { format!("Spaces: {}", d.tab_width) } else { format!("Tab: {}", d.tab_width) },
            encoding: format!("{}{}", d.encoding.name(), if d.bom { " BOM" } else { "" }),
            eol: d.line_ending.label().to_string(),
            language: d.language(),
        };

        let dirty = d.is_dirty();
        let title = d.title();
        let window_title = match &d.path {
            Some(p) => format!("{}{} — {} — {}", title, if dirty { " *" } else { "" }, p.parent().map(|x| x.display().to_string()).unwrap_or_default(), crate::config::APP_TITLE),
            None => format!("{}{} — {}", title, if dirty { " *" } else { "" }, crate::config::APP_TITLE),
        };
        let banner = match d.external {
            Some(External::Modified(_)) => format!("“{title}” was changed on disk."),
            Some(External::Deleted) => format!("“{title}” was deleted from disk."),
            None => String::new(),
        };
        let digits = total.to_string().len().max(3) as i32;
        self.longest_line_hint = longest;

        if wrap {
            let w = self.wrap_view(rows_vis);
            lines = w.lines;
            matches = w.matches;
            selections = w.selections;
            cursor_row = w.cursor_row;
            cursor_col = w.cursor_col;
            current_row = w.current_row;
            sub_y = w.sub_y;
            sub_x = 0.0;
            thumb_pos = w.thumb_pos as f64;
            thumb_size = w.thumb_size as f64;
        }

        ViewData {
            tabs,
            active,
            window_title,
            lines,
            selections,
            matches,
            current_row,
            current_number: cl + 1,
            cursor_row,
            cursor_col,
            gutter_digits: digits,
            sub_x,
            sub_y,
            thumb_pos: thumb_pos as f32,
            thumb_size: thumb_size as f32,
            status,
            message,
            banner,
            find_status,
            find_no_match,
            font_size,
            activity,
            dark,
            hthumb_pos: hthumb_pos as f32,
            hthumb_size: hthumb_size as f32,
            wrap,
        }
    }
}

// ---- helpers -----------------------------------------------------------------

fn segs_len_hint(cache: &RefCell<WrapCache>, d: &Document, w: usize, line: usize) -> f64 {
    line_segs(cache, d, w, line).len() as f64
}

fn vcol_in(chars: &[char], upto: usize, tab: usize) -> usize {
    let mut v = 0;
    for c in chars.iter().take(upto) {
        v += if *c == '\t' { tab - v % tab } else { cell_width(*c) };
    }
    v
}

fn display_char(c: char) -> char {
    if c.is_control() { '·' } else { c }
}

/// Turn one line into coloured runs for the visible column window `[first_col, end_col)`.
///
/// Whitespace never starts or ends a run (its position is implicit in the next run's
/// column), which keeps the number of Slint `Text` items small.
fn build_spans(chars: impl Iterator<Item = char>, classes: &[u8], tab: usize, first_col: usize, end_col: usize) -> Vec<SpanView> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut buf_col = 0i32;
    let mut buf_kind = 0u8;
    let mut trailing_ws = 0usize;
    let mut v = 0usize;

    let flush = |spans: &mut Vec<SpanView>, buf: &mut String, col: i32, kind: u8, trailing: &mut usize| {
        buf.truncate(buf.len() - *trailing);
        *trailing = 0;
        if !buf.is_empty() {
            spans.push(SpanView { col, text: std::mem::take(buf), kind });
        }
        buf.clear();
    };

    for (i, c) in chars.enumerate() {
        if c == '\n' || v >= end_col {
            break;
        }
        let w = if c == '\t' { tab - v % tab } else { cell_width(c) };
        let kind = classes.get(i).copied().unwrap_or(0);
        if v + w > first_col || (w == 0 && v >= first_col) {
            if c == ' ' || c == '\t' {
                if !buf.is_empty() {
                    for _ in 0..w {
                        buf.push(' ');
                    }
                    trailing_ws += w;
                }
            } else {
                if !buf.is_empty() && kind != buf_kind && w > 0 {
                    flush(&mut spans, &mut buf, buf_col, buf_kind, &mut trailing_ws);
                }
                if buf.is_empty() {
                    buf_col = v as i32 - first_col as i32;
                    buf_kind = kind;
                }
                buf.push(display_char(c));
                trailing_ws = 0;
            }
        }
        v += w;
    }
    flush(&mut spans, &mut buf, buf_col, buf_kind, &mut trailing_ws);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn spans(s: &str, classes: &[u8], first: usize, end: usize) -> Vec<(i32, String, u8)> {
        build_spans(s.chars(), classes, 4, first, end).into_iter().map(|x| (x.col, x.text, x.kind)).collect()
    }

    #[test]
    fn spans_merge_whitespace_and_split_on_class() {
        let r = spans("fn  main", &[4, 4, 0, 0, 5, 5, 5, 5], 0, 100);
        assert_eq!(r, vec![(0, "fn".into(), 4), (4, "main".into(), 5)]);
        let r = spans("a b", &[0, 0, 0], 0, 100);
        assert_eq!(r, vec![(0, "a b".into(), 0)]);
        let r = spans("    x", &[], 0, 100);
        assert_eq!(r, vec![(4, "x".into(), 0)]);
        let r = spans("a\tb", &[], 0, 100);
        assert_eq!(r, vec![(0, "a   b".into(), 0)]);
    }

    #[test]
    fn spans_clip_to_window() {
        let r = spans("0123456789", &[], 3, 6);
        assert_eq!(r, vec![(0, "345".into(), 0)]);
        // a long minified line only yields the visible slice
        let long = "x".repeat(1_000_000);
        let r = spans(&long, &[], 500_000, 500_080);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].1.len(), 80);
    }

    fn editor_with(text: &str) -> Editor {
        let mut e = Editor::new(Config::default());
        e.dm().rope = ropey::Rope::from_str(text);
        e.set_viewport(800.0, 200.0, 8.0, 20.0); // 100 cols x 10 rows
        e
    }

    #[test]
    fn view_is_bounded_by_viewport_not_file_size() {
        let text: String = (0..200_000).map(|i| format!("line {i}\n")).collect();
        let mut e = editor_with(&text);
        e.dm().scroll_y = 150_000.5;
        let v = e.build_view();
        assert!(v.lines.len() <= 12);
        assert_eq!(v.lines[0].number, 150_001);
        assert!((v.sub_y - 0.5).abs() < 1e-6);
        assert_eq!(v.gutter_digits, 6);
    }

    #[test]
    fn click_and_drag_select_by_grid() {
        let mut e = editor_with("hello world\nsecond");
        e.mouse_down(8.0 * 6.0 + 1.0, 5.0, false); // col 6
        assert_eq!(e.d().cursor, 6);
        e.mouse_drag(8.0 * 11.0, 25.0); // line 1 col 6 -> pos 12+6
        assert_eq!(e.d().sel(), (6, 18));
        let v = e.build_view();
        assert_eq!(v.selections.len(), 2);
        assert_eq!(v.selections[0], RectView { row: 0, col: 6, cols: 6 }); // "world" + newline cell
    }

    #[test]
    fn double_click_selects_word() {
        let mut e = editor_with("hello world");
        e.mouse_down(8.0 * 7.0, 5.0, false);
        e.mouse_down(8.0 * 7.0, 5.0, false);
        assert_eq!(e.d().selected_text(), "world");
        e.mouse_down(8.0 * 7.0, 5.0, false);
        assert_eq!(e.d().selected_text(), "hello world");
    }

    #[test]
    fn find_replace_flow() {
        let mut e = editor_with("one two one\nthree one");
        e.open_find();
        e.find_query_changed("one".into());
        assert_eq!(e.d().selected_text(), "one");
        assert_eq!(e.d().sel(), (0, 3));
        assert!(e.find_step(true));
        assert_eq!(e.d().sel(), (8, 11));
        let v = e.build_view();
        assert_eq!(v.find_status, "2 of 3");
        assert_eq!(v.matches.len(), 3);
        e.replace_one("1");
        assert_eq!(e.d().rope.to_string(), "one two 1\nthree one");
        assert_eq!(e.d().sel(), (16, 19)); // moved on to the next match
        assert_eq!(e.replace_all("X"), 2);
        assert_eq!(e.d().rope.to_string(), "X two 1\nthree X");
        e.dm().undo();
        assert_eq!(e.d().rope.to_string(), "one two 1\nthree one");
        e.find_query_changed("zzz".into());
        let v = e.build_view();
        assert!(v.find_no_match);
    }

    #[test]
    fn ensure_visible_scrolls_both_axes() {
        let text: String = (0..100).map(|i| format!("{}{}\n", " ".repeat(150), i)).collect();
        let mut e = editor_with(&text);
        let p = e.d().line_start(50) + 151;
        e.dm().set_cursor(p, false);
        e.ensure_cursor_visible();
        assert!(e.d().scroll_y >= 41.0 && e.d().scroll_y <= 50.0);
        assert!(e.d().scroll_x > 50.0);
        let v = e.build_view();
        assert!(v.cursor_row >= 0 && v.cursor_col >= 0 && (v.cursor_col as f64) < 100.0);
    }

    #[test]
    fn wrap_segments_break_on_whitespace_and_cover_line() {
        let chars: Vec<char> = "hello world foo bar".chars().collect();
        let segs = wrap_segments(&chars, 4, 8);
        assert_eq!(segs.first().unwrap().0, 0);
        assert_eq!(segs.last().unwrap().1, chars.len());
        for w in segs.windows(2) {
            assert_eq!(w[0].1, w[1].0);
        }
        assert_eq!(segs[0], (0, 6)); // "hello " breaks after the space
        let long: Vec<char> = "x".repeat(25).chars().collect();
        assert_eq!(wrap_segments(&long, 4, 10), vec![(0, 10), (10, 20), (20, 25)]);
        assert_eq!(wrap_segments(&[], 4, 10), vec![(0, 0)]);
    }

    #[test]
    fn move_tab_keeps_active_document() {
        let mut e = Editor::new(Config::default());
        e.new_doc();
        e.new_doc();
        let ids: Vec<u64> = e.docs.iter().map(|d| d.id).collect();
        e.switch_to(0);
        e.move_tab(0, 2);
        assert_eq!(e.docs.iter().map(|d| d.id).collect::<Vec<_>>(), vec![ids[1], ids[2], ids[0]]);
        assert_eq!(e.active, 2);
        e.switch_to(1);
        e.move_tab(2, 0);
        assert_eq!(e.active, 2);
        assert_eq!(e.docs[e.active].id, ids[2]);
    }

    #[test]
    fn closing_tabs_keeps_one_doc() {
        let mut e = editor_with("a");
        e.new_doc();
        assert_eq!(e.docs.len(), 2);
        let id = e.active_id();
        e.remove_doc(id);
        assert_eq!(e.docs.len(), 1);
        let id = e.active_id();
        e.remove_doc(id);
        assert_eq!(e.docs.len(), 1);
    }
}
