//! Find / replace over a `ropey::Rope`. Queries are single-line (the UI field is
//! single-line), so matching works line by line without ever materialising the
//! whole buffer.

use ropey::Rope;

#[derive(Clone, Debug, Default)]
pub struct SearchState {
    pub query: String,
    pub case_sensitive: bool,
    /// Match highlighting is only drawn while the find bar is open.
    pub active: bool,
}

impl SearchState {
    pub fn needle(&self) -> Vec<char> {
        self.query.chars().collect()
    }
}

#[inline]
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Prepare a needle for matching. Returns None for empty / multi-line needles.
pub fn prepare(needle: &[char], case_sensitive: bool) -> Option<Vec<char>> {
    if needle.is_empty() || needle.contains(&'\n') {
        return None;
    }
    Some(if case_sensitive { needle.to_vec() } else { needle.iter().map(|c| fold(*c)).collect() })
}

/// All non-overlapping match starts (char offsets) in `line`.
pub fn matches_in(line: &[char], needle: &[char], case_sensitive: bool, out: &mut Vec<usize>) {
    let n = needle.len();
    if n == 0 || line.len() < n {
        return;
    }
    let mut i = 0;
    while i + n <= line.len() {
        let hit = if case_sensitive {
            line[i..i + n] == *needle
        } else {
            line[i..i + n].iter().zip(needle).all(|(a, b)| fold(*a) == *b)
        };
        if hit {
            out.push(i);
            i += n;
        } else {
            i += 1;
        }
    }
}

fn line_chars(rope: &Rope, line: usize) -> Vec<char> {
    let mut v: Vec<char> = rope.line(line).chars().collect();
    if v.last() == Some(&'\n') {
        v.pop();
    }
    v
}

/// First match starting at or after `from`, wrapping around. `(start, end)` in chars.
pub fn find_next(rope: &Rope, needle: &[char], from: usize, case_sensitive: bool) -> Option<(usize, usize)> {
    let needle = prepare(needle, case_sensitive)?;
    let n = needle.len();
    let total = rope.len_lines();
    let from = from.min(rope.len_chars());
    let start_line = rope.char_to_line(from);
    let mut buf = Vec::new();
    // pass 1: from `from` to the end; pass 2: from the top up to (and including) the start line
    for step in 0..=total {
        let (line, wrapped) = {
            let l = start_line + step;
            if l < total { (l, false) } else { (l - total, true) }
        };
        if wrapped && line > start_line {
            break;
        }
        let ls = rope.line_to_char(line);
        let chars = line_chars(rope, line);
        buf.clear();
        matches_in(&chars, &needle, case_sensitive, &mut buf);
        for &m in &buf {
            let abs = ls + m;
            let ok = if !wrapped && line == start_line { abs >= from } else { true };
            if ok {
                return Some((abs, abs + n));
            }
        }
    }
    None
}

/// Last match starting strictly before `before`, wrapping around.
pub fn find_prev(rope: &Rope, needle: &[char], before: usize, case_sensitive: bool) -> Option<(usize, usize)> {
    let needle = prepare(needle, case_sensitive)?;
    let n = needle.len();
    let total = rope.len_lines();
    let before = before.min(rope.len_chars());
    let start_line = rope.char_to_line(before);
    let mut buf = Vec::new();
    for step in 0..=total {
        let (line, wrapped) = if step <= start_line { (start_line - step, false) } else { (total + start_line - step, true) };
        if wrapped && line < start_line {
            break;
        }
        let ls = rope.line_to_char(line);
        let chars = line_chars(rope, line);
        buf.clear();
        matches_in(&chars, &needle, case_sensitive, &mut buf);
        for &m in buf.iter().rev() {
            let abs = ls + m;
            let ok = if !wrapped && line == start_line { abs < before } else { true };
            if ok {
                return Some((abs, abs + n));
            }
        }
    }
    None
}

/// All matches (ascending), stopping after `cap`.
pub fn find_all(rope: &Rope, needle: &[char], case_sensitive: bool, cap: usize) -> Vec<(usize, usize)> {
    let Some(needle) = prepare(needle, case_sensitive) else { return Vec::new() };
    let n = needle.len();
    let mut out = Vec::new();
    let mut buf = Vec::new();
    for line in 0..rope.len_lines() {
        let ls = rope.line_to_char(line);
        let chars = line_chars(rope, line);
        buf.clear();
        matches_in(&chars, &needle, case_sensitive, &mut buf);
        for &m in &buf {
            out.push((ls + m, ls + m + n));
            if out.len() >= cap {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn next_wraps_and_respects_case() {
        let r = Rope::from_str("Foo bar\nfoo baz\nFOO");
        assert_eq!(find_next(&r, &c("foo"), 0, false), Some((0, 3)));
        assert_eq!(find_next(&r, &c("foo"), 1, false), Some((8, 11)));
        assert_eq!(find_next(&r, &c("foo"), 12, false), Some((16, 19)));
        assert_eq!(find_next(&r, &c("foo"), 17, false), Some((0, 3))); // wrapped
        assert_eq!(find_next(&r, &c("foo"), 0, true), Some((8, 11)));
        assert_eq!(find_next(&r, &c("nope"), 0, false), None);
        assert_eq!(find_next(&r, &c(""), 0, false), None);
        assert_eq!(find_next(&r, &c("a\nb"), 0, false), None);
    }

    #[test]
    fn prev_wraps() {
        let r = Rope::from_str("ab ab\nab");
        assert_eq!(find_prev(&r, &c("ab"), 8, true), Some((6, 8)));
        assert_eq!(find_prev(&r, &c("ab"), 6, true), Some((3, 5)));
        assert_eq!(find_prev(&r, &c("ab"), 3, true), Some((0, 2)));
        assert_eq!(find_prev(&r, &c("ab"), 0, true), Some((6, 8))); // wrapped to last
    }

    #[test]
    fn all_and_non_overlapping() {
        let r = Rope::from_str("aaaa\naa");
        assert_eq!(find_all(&r, &c("aa"), true, 100), vec![(0, 2), (2, 4), (5, 7)]);
        assert_eq!(find_all(&r, &c("aa"), true, 2).len(), 2);
    }

    #[test]
    fn unicode_case_folding_keeps_offsets() {
        let r = Rope::from_str("Ćevapi i ĆEVAPI");
        assert_eq!(find_all(&r, &c("ćevapi"), false, 10), vec![(0, 6), (9, 15)]);
    }
}
