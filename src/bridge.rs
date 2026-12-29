//! The only place that converts between the toolkit-free model (`editor.rs`,
//! `input.rs`, `config.rs`) and generated Slint types.

use crate::config::{Config, Palette, Rgba};
use crate::editor::{RectView, ViewData};
use crate::input::{Key, KeyEvent};
use crate::{AppWindow, LineData, RectData, SpanData, TabData, Theme};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};

pub fn color(c: Rgba) -> Color {
    Color::from_argb_u8(c.3, c.0, c.1, c.2)
}

pub fn apply_theme(ui: &AppWindow, pal: &Palette, cfg: &Config) {
    let t = ui.global::<Theme>();
    let c = |k: &str| color(pal.get(k));
    t.set_bg(c("bg"));
    t.set_fg(c("fg"));
    t.set_chrome_bg(c("chrome_bg"));
    t.set_chrome_fg(c("chrome_fg"));
    t.set_border(c("border"));
    t.set_hover(c("hover"));
    t.set_popup_bg(c("popup_bg"));
    t.set_input_bg(c("input_bg"));
    t.set_gutter_bg(c("gutter_bg"));
    t.set_gutter_fg(c("gutter_fg"));
    t.set_gutter_fg_active(c("gutter_fg_active"));
    t.set_current_line(c("current_line"));
    t.set_selection(c("selection"));
    t.set_cursor(c("cursor"));
    t.set_find_match(c("find_match"));
    t.set_accent(c("accent"));
    t.set_warn_bg(c("warn_bg"));
    t.set_warn_fg(c("warn_fg"));
    t.set_error(c("error"));
    t.set_scrollbar(c("scrollbar"));
    let syntax: Vec<Color> = ["fg", "syn_comment", "syn_string", "syn_number", "syn_keyword", "syn_function", "syn_type", "syn_constant", "syn_operator", "syn_special"]
        .iter()
        .map(|k| c(k))
        .collect();
    t.set_syntax(ModelRc::new(VecModel::from(syntax)));
    t.set_font_family(SharedString::from(crate::config::resolve_font_family(&cfg.font.family).as_str()));
    t.set_font_size(cfg.font.size);
    t.set_ui_font_family(SharedString::from(if cfg.ui.font_family.is_empty() { String::new() } else { crate::config::resolve_font_family(&cfg.ui.font_family) }.as_str()));
    t.set_ui_font_size(cfg.ui.font_size);
}

fn rects(v: &[RectView]) -> ModelRc<RectData> {
    ModelRc::new(VecModel::from(v.iter().map(|r| RectData { row: r.row, col: r.col, cols: r.cols }).collect::<Vec<_>>()))
}

pub fn apply_view(ui: &AppWindow, v: &ViewData) {
    let lines: Vec<LineData> = v
        .lines
        .iter()
        .map(|l| LineData {
            number: l.number as i32,
            spans: ModelRc::new(VecModel::from(
                l.spans.iter().map(|s| SpanData { col: s.col, text: SharedString::from(s.text.as_str()), kind: s.kind as i32 }).collect::<Vec<_>>(),
            )),
        })
        .collect();
    ui.set_lines(ModelRc::new(VecModel::from(lines)));
    ui.set_selections(rects(&v.selections));
    ui.set_matches(rects(&v.matches));
    ui.set_current_row(v.current_row);
    ui.set_current_number(v.current_number as i32);
    ui.set_cursor_row(v.cursor_row);
    ui.set_cursor_col(v.cursor_col);
    ui.set_gutter_digits(v.gutter_digits);
    ui.set_sub_x(v.sub_x);
    ui.set_sub_y(v.sub_y);
    ui.set_thumb_pos(v.thumb_pos);
    ui.set_thumb_size(v.thumb_size);
    ui.set_hthumb_pos(v.hthumb_pos);
    ui.set_hthumb_size(v.hthumb_size);
    ui.set_wrap_on(v.wrap);
    ui.set_activity(v.activity as i32);

    // Tabs: only touch the model when something changed.
    let tabs: Vec<TabData> = v.tabs.iter().map(|(t, d)| TabData { title: SharedString::from(t.as_str()), dirty: *d }).collect();
    let same = {
        let cur = ui.get_tabs();
        cur.row_count() == tabs.len() && tabs.iter().enumerate().all(|(i, t)| cur.row_data(i).map(|c| c.title == t.title && c.dirty == t.dirty).unwrap_or(false))
    };
    if !same {
        ui.set_tabs(ModelRc::new(VecModel::from(tabs)));
    }
    ui.set_active_tab(v.active as i32);

    ui.set_window_title(SharedString::from(v.window_title.as_str()));
    ui.set_banner_text(SharedString::from(v.banner.as_str()));
    ui.set_find_status(SharedString::from(v.find_status.as_str()));
    ui.set_find_no_match(v.find_no_match);
    ui.set_st_message(SharedString::from(v.message.as_str()));
    ui.set_st_position(SharedString::from(v.status.position.as_str()));
    ui.set_st_selection(SharedString::from(v.status.selection.as_str()));
    ui.set_st_indent(SharedString::from(v.status.indent.as_str()));
    ui.set_st_encoding(SharedString::from(v.status.encoding.as_str()));
    ui.set_st_eol(SharedString::from(v.status.eol.as_str()));
    ui.set_st_language(SharedString::from(v.status.language.as_str()));
    ui.global::<Theme>().set_font_size(v.font_size);
    ui.set_theme_dark(v.dark);
}

/// Translate Slint's key text (special keys are private-use code points) into our `Key`.
pub fn key_event(text: &str, ctrl: bool, shift: bool, alt: bool, meta: bool) -> KeyEvent {
    use slint::platform::Key as K;
    let mut it = text.chars();
    let first = it.next();
    let single = first.filter(|_| it.next().is_none());
    let key = match single {
        Some(c) if c == char::from(K::Backspace) => Key::Backspace,
        Some(c) if c == char::from(K::Delete) => Key::Delete,
        Some(c) if c == char::from(K::Return) => Key::Enter,
        Some(c) if c == char::from(K::Tab) => Key::Tab,
        Some(c) if c == char::from(K::Backtab) => Key::Backtab,
        Some(c) if c == char::from(K::Escape) => Key::Escape,
        Some(c) if c == char::from(K::LeftArrow) => Key::Left,
        Some(c) if c == char::from(K::RightArrow) => Key::Right,
        Some(c) if c == char::from(K::UpArrow) => Key::Up,
        Some(c) if c == char::from(K::DownArrow) => Key::Down,
        Some(c) if c == char::from(K::Home) => Key::Home,
        Some(c) if c == char::from(K::End) => Key::End,
        Some(c) if c == char::from(K::PageUp) => Key::PageUp,
        Some(c) if c == char::from(K::PageDown) => Key::PageDown,
        Some(c) if c == char::from(K::Insert) => Key::Insert,
        Some(c) if c == char::from(K::F1) => Key::F(1),
        Some(c) if c == char::from(K::F2) => Key::F(2),
        Some(c) if c == char::from(K::F3) => Key::F(3),
        Some(c) if c == char::from(K::F4) => Key::F(4),
        Some(c) if c == char::from(K::F5) => Key::F(5),
        Some(c) if c == char::from(K::F10) => Key::F(10),
        Some(c) if c == char::from(K::F11) => Key::F(11),
        Some(c) if c == char::from(K::F12) => Key::F(12),
        Some(c) if ('\u{F700}'..='\u{F8FF}').contains(&c) || ('\u{10}'..='\u{18}').contains(&c) => Key::Other, // modifiers / other special keys
        _ if text.is_empty() => Key::Other,
        _ => Key::Char(text.to_string()),
    };
    KeyEvent { key, ctrl, shift, alt, meta }
}
