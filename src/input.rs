//! Toolkit-independent input vocabulary: keys, key events and commands.

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Char(String),
    Backspace,
    Delete,
    Enter,
    Tab,
    Backtab,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    F(u8),
    Other,
}

#[derive(Clone, Debug)]
pub struct KeyEvent {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    New,
    Open,
    Save,
    SaveAs,
    CloseTab,
    Quit,
    NextTab,
    PrevTab,
    GotoTab(usize),
    Find,
    Replace,
    FindNext,
    FindPrev,
    CloseFind,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleMenubar,
    RestoreFrame,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    DuplicateLine,
    DeleteLine,
    MoveLineUp,
    MoveLineDown,
    ToggleLineEnding,
    ToggleIndent,
    ReloadConfig,
    ToggleRecovery,
    ReloadFile,
    ReopenAs(&'static encoding_rs::Encoding),
    ConvertTo(&'static encoding_rs::Encoding),
    KeepMine,
    ThemeDark,
    ThemeLight,
    OpenConfig,
    Preferences,
    ToggleWrap,
}

impl Command {
    /// Ids used by the Slint menus.
    pub fn from_id(id: &str) -> Option<Command> {
        use Command::*;
        Some(match id {
            "new" => New,
            "open" => Open,
            "save" => Save,
            "save-as" => SaveAs,
            "close-tab" => CloseTab,
            "quit" => Quit,
            "undo" => Undo,
            "redo" => Redo,
            "cut" => Cut,
            "copy" => Copy,
            "paste" => Paste,
            "select-all" => SelectAll,
            "duplicate-line" => DuplicateLine,
            "delete-line" => DeleteLine,
            "move-up" => MoveLineUp,
            "move-down" => MoveLineDown,
            "find" => Find,
            "replace" => Replace,
            "find-next" => FindNext,
            "find-prev" => FindPrev,
            "zoom-in" => ZoomIn,
            "zoom-out" => ZoomOut,
            "zoom-reset" => ZoomReset,
            "toggle-menubar" => ToggleMenubar,
            "restore-frame" => RestoreFrame,
            "toggle-eol" => ToggleLineEnding,
            "toggle-indent" => ToggleIndent,
            "reload-config" => ReloadConfig,
            "toggle-recovery" => ToggleRecovery,
            "reload-file" => ReloadFile,
            "reopen-utf-8" => ReopenAs(encoding_rs::UTF_8),
            "reopen-windows-1250" => ReopenAs(encoding_rs::WINDOWS_1250),
            "reopen-iso-8859-2" => ReopenAs(encoding_rs::ISO_8859_2),
            "convert-utf-8" => ConvertTo(encoding_rs::UTF_8),
            "convert-windows-1250" => ConvertTo(encoding_rs::WINDOWS_1250),
            "convert-iso-8859-2" => ConvertTo(encoding_rs::ISO_8859_2),
            "keep-mine" => KeepMine,
            "theme-dark" => ThemeDark,
            "theme-light" => ThemeLight,
            "open-config" => OpenConfig,
            "preferences" => Preferences,
            "toggle-wrap" => ToggleWrap,
            "next-tab" => NextTab,
            "prev-tab" => PrevTab,
            _ => return None,
        })
    }

    /// Map a key press to a command.
    ///
    /// `from_editor` is true when the editor surface had focus; editing shortcuts
    /// (undo, clipboard, ...) are only claimed then, so that a focused text field
    /// (the find bar) keeps its own behaviour for them.
    pub fn from_key(ev: &KeyEvent, from_editor: bool) -> Option<Command> {
        use Command::*;
        if ev.meta {
            return None;
        }
        if let Key::F(n) = ev.key {
            return match (n, ev.shift) {
                (3, false) => Some(FindNext),
                (3, true) => Some(FindPrev),
                _ => None,
            };
        }
        if ev.key == Key::Escape {
            return Some(CloseFind);
        }
        if ev.alt && !ev.ctrl {
            if let Key::Char(s) = &ev.key {
                if let Some(d) = s.chars().next().and_then(|c| c.to_digit(10)) {
                    if (1..=9).contains(&d) {
                        return Some(GotoTab(d as usize - 1));
                    }
                }
            }
            if let Key::Char(s) = &ev.key {
                if s.eq_ignore_ascii_case("z") {
                    return Some(ToggleWrap);
                }
            }
            if from_editor {
                match ev.key {
                    Key::Up => return Some(MoveLineUp),
                    Key::Down => return Some(MoveLineDown),
                    _ => {}
                }
            }
            return None;
        }
        if !ev.ctrl || ev.alt {
            return None;
        }
        match &ev.key {
            Key::Tab => return Some(if ev.shift { PrevTab } else { NextTab }),
            Key::Backtab => return Some(PrevTab),
            Key::PageUp => return Some(PrevTab),
            Key::PageDown => return Some(NextTab),
            Key::Char(s) => {
                let c = ctrl_letter(s)?;
                let cmd = match (c, ev.shift) {
                    ('n', _) | ('t', false) => New,
                    ('o', _) => Open,
                    ('s', false) => Save,
                    ('s', true) => SaveAs,
                    ('w', _) => CloseTab,
                    ('q', _) => Quit,
                    ('f', _) => Find,
                    ('h', _) => Replace,
                    ('+', _) | ('=', _) => ZoomIn,
                    ('-', _) | ('_', _) => ZoomOut,
                    ('0', _) => ZoomReset,
                    ('m', true) => ToggleMenubar,
                    ('z', false) if from_editor => Undo,
                    ('z', true) if from_editor => Redo,
                    ('y', _) if from_editor => Redo,
                    ('x', _) if from_editor => Cut,
                    ('c', _) if from_editor => Copy,
                    ('v', _) if from_editor => Paste,
                    ('a', _) if from_editor => SelectAll,
                    ('d', _) if from_editor => DuplicateLine,
                    ('k', true) if from_editor => DeleteLine,
                    _ => return None,
                };
                Some(cmd)
            }
            _ => None,
        }
    }
}

/// The letter a Ctrl+<key> chord refers to (Shift may produce upper case).
pub fn ctrl_letter(s: &str) -> Option<char> {
    let mut it = s.chars();
    let c = it.next()?;
    if it.next().is_some() {
        return None;
    }
    if c.is_control() {
        return None; // Slint reports bare modifier presses as control code points
    }
    Some(c.to_lowercase().next().unwrap_or(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(key: Key, ctrl: bool, shift: bool, alt: bool) -> KeyEvent {
        KeyEvent { key, ctrl, shift, alt, meta: false }
    }
    fn ch(s: &str) -> Key {
        Key::Char(s.into())
    }

    #[test]
    fn new_tab_shortcuts() {
        for editor in [true, false] {
            for key in ["t", "T", "n"] {
                assert_eq!(Command::from_key(&ev(ch(key), true, false, false), editor), Some(Command::New));
            }
        }
        assert_eq!(Command::from_key(&ev(ch("t"), false, false, false), true), None);
        assert_eq!(Command::from_key(&ev(ch("t"), true, true, false), true), None);
    }

    #[test]
    fn shortcuts() {
        assert_eq!(Command::from_key(&ev(ch("s"), true, false, false), true), Some(Command::Save));
        assert_eq!(Command::from_key(&ev(ch("S"), true, true, false), true), Some(Command::SaveAs));
        assert_eq!(Command::from_key(&ev(ch("\u{11}"), true, false, false), true), None); // bare Ctrl press
        assert_eq!(Command::from_key(&ev(Key::Tab, true, true, false), true), Some(Command::PrevTab));
        assert_eq!(Command::from_key(&ev(ch("+"), true, true, false), true), Some(Command::ZoomIn));
        assert_eq!(Command::from_key(&ev(ch("3"), false, false, true), true), Some(Command::GotoTab(2)));
        assert_eq!(Command::from_key(&ev(Key::F(3), false, true, false), false), Some(Command::FindPrev));
    }

    #[test]
    fn edit_shortcuts_only_from_editor() {
        assert_eq!(Command::from_key(&ev(ch("z"), true, false, false), true), Some(Command::Undo));
        assert_eq!(Command::from_key(&ev(ch("z"), true, false, false), false), None);
        assert_eq!(Command::from_key(&ev(ch("c"), true, false, false), false), None);
        assert_eq!(Command::from_key(&ev(ch("w"), true, false, false), false), Some(Command::CloseTab));
    }

    #[test]
    fn plain_typing_is_not_a_command() {
        assert_eq!(Command::from_key(&ev(ch("s"), false, false, false), true), None);
        assert_eq!(Command::from_key(&ev(ch("é"), false, false, false), true), None);
    }
}
