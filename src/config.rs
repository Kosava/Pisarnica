//! Configuration: `~/.config/pisarnica/config.toml` (or `$XDG_CONFIG_HOME/pisarnica/config.toml`).
//!
//! Every key is optional. Colours are looked up by name in the active palette, so a
//! user only has to override the handful of colours that differ from the defaults:
//!
//! ```toml
//! [theme]
//! mode = "dark"
//! [theme.dark]
//! bg = "#101418"
//! accent = "#ff8800"
//! ```

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

pub const APP_NAME: &str = "pisarnica";
/// Display name (window titles).
pub const APP_TITLE: &str = "Pisarnica";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub ui: UiConfig,
    pub font: FontConfig,
    pub editor: EditorConfig,
    pub theme: ThemeConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// "auto" | "software" | "femtovg". `software` has the lowest RAM/startup cost.
    pub renderer: String,
    pub show_menubar: bool,
    pub window_width: u32,
    pub window_height: u32,
    /// Font used for menus, tabs and the status bar ("" = system default).
    pub font_family: String,
    pub font_size: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    pub family: String,
    pub size: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    pub tab_width: usize,
    pub insert_spaces: bool,
    pub auto_indent: bool,
    pub highlight_current_line: bool,
    pub syntax_highlighting: bool,
    /// Poll the active file for external modification.
    pub check_external_changes: bool,
    /// Soft-wrap long lines at the window edge.
    pub word_wrap: bool,
    pub remember_session: bool,
    pub recovery_seconds: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// "dark" | "light"
    pub mode: String,
    pub dark: HashMap<String, String>,
    pub light: HashMap<String, String>,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            renderer: "auto".into(),
            show_menubar: true,
            window_width: 1000,
            window_height: 700,
            font_family: String::new(),
            font_size: 13.0,
        }
    }
}
impl Default for FontConfig {
    fn default() -> Self {
        Self { family: "monospace".into(), size: 14.0 }
    }
}
impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_width: 4,
            insert_spaces: true,
            auto_indent: true,
            highlight_current_line: true,
            syntax_highlighting: true,
            check_external_changes: true,
            word_wrap: false,
            remember_session: false,
            recovery_seconds: 5,
        }
    }
}
impl Default for ThemeConfig {
    fn default() -> Self {
        Self { mode: "dark".into(), dark: HashMap::new(), light: HashMap::new() }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join(APP_NAME).join("config.toml"))
    }

    /// Load the config, then apply runtime preferences saved by the UI (`state.toml`).
    pub fn load(explicit: Option<PathBuf>) -> (Config, Vec<String>) {
        let (mut cfg, warnings) = Config::load_file(explicit);
        State::load().apply(&mut cfg);
        (cfg, warnings)
    }

    /// Load the config file. Never fails: problems become human-readable warnings.
    fn load_file(explicit: Option<PathBuf>) -> (Config, Vec<String>) {
        let mut warnings = Vec::new();
        let path = explicit.or_else(Config::path);
        let Some(path) = path else { return (Config::default(), warnings) };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Config::default(), warnings),
            Err(e) => {
                warnings.push(format!("config: cannot read {}: {e}", path.display()));
                return (Config::default(), warnings);
            }
        };
        match toml::from_str::<Config>(&text) {
            Ok(mut cfg) => {
                cfg.sanitize();
                (cfg, warnings)
            }
            Err(e) => {
                warnings.push(format!("config: {}: {}", path.display(), e.message()));
                (Config::default(), warnings)
            }
        }
    }

    fn sanitize(&mut self) {
        self.editor.tab_width = self.editor.tab_width.clamp(1, 16);
        self.editor.recovery_seconds = self.editor.recovery_seconds.clamp(1, 60);
        self.font.size = self.font.size.clamp(6.0, 72.0);
        self.ui.font_size = self.ui.font_size.clamp(8.0, 32.0);
        self.ui.window_width = self.ui.window_width.clamp(320, 10_000);
        self.ui.window_height = self.ui.window_height.clamp(200, 10_000);
    }

    pub fn is_dark(&self) -> bool {
        !self.theme.mode.eq_ignore_ascii_case("light")
    }

    pub fn palette(&self) -> (Palette, Vec<String>) {
        if self.is_dark() {
            Palette::resolve(DARK, &self.theme.dark)
        } else {
            Palette::resolve(LIGHT, &self.theme.light)
        }
    }
}

/// Preferences changed from the UI (Preferences dialog, theme menu). Kept apart from
/// `config.toml` so the user's hand-edited, commented config is never rewritten.
/// Anything set here overrides the same key in `config.toml`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_width: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insert_spaces: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_indent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_current_line: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syntax_highlighting: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_external_changes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_menubar: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub word_wrap: Option<bool>,
    pub remember_session: Option<bool>,
    pub recovery_seconds: Option<u64>,
}

impl State {
    fn path() -> Option<PathBuf> {
        Config::path().map(|p| p.with_file_name("state.toml"))
    }
    pub fn load() -> State {
        Self::path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }
    pub fn save(&self) {
        if let Some(p) = Self::path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(t) = toml::to_string(self) {
                let _ = std::fs::write(p, t);
            }
        }
    }
    pub fn save_theme(mode: &str) {
        let mut s = State::load();
        s.theme = Some(mode.into());
        s.save();
    }
    /// Remember every preference shown in the Preferences dialog.
    pub fn from_config(cfg: &Config) -> State {
        let mut s = State::load();
        s.theme = Some(cfg.theme.mode.clone());
        s.font_family = Some(cfg.font.family.clone());
        s.font_size = Some(cfg.font.size);
        s.tab_width = Some(cfg.editor.tab_width);
        s.insert_spaces = Some(cfg.editor.insert_spaces);
        s.auto_indent = Some(cfg.editor.auto_indent);
        s.highlight_current_line = Some(cfg.editor.highlight_current_line);
        s.syntax_highlighting = Some(cfg.editor.syntax_highlighting);
        s.check_external_changes = Some(cfg.editor.check_external_changes);
        s.show_menubar = Some(cfg.ui.show_menubar);
        s.word_wrap = Some(cfg.editor.word_wrap);
        s.remember_session = Some(cfg.editor.remember_session);
        s.recovery_seconds = Some(cfg.editor.recovery_seconds);
        s
    }
    fn apply(self, cfg: &mut Config) {
        if let Some(v) = self.theme { cfg.theme.mode = v; }
        if let Some(v) = self.font_family { cfg.font.family = v; }
        if let Some(v) = self.font_size { cfg.font.size = v; }
        if let Some(v) = self.tab_width { cfg.editor.tab_width = v; }
        if let Some(v) = self.insert_spaces { cfg.editor.insert_spaces = v; }
        if let Some(v) = self.auto_indent { cfg.editor.auto_indent = v; }
        if let Some(v) = self.highlight_current_line { cfg.editor.highlight_current_line = v; }
        if let Some(v) = self.syntax_highlighting { cfg.editor.syntax_highlighting = v; }
        if let Some(v) = self.check_external_changes { cfg.editor.check_external_changes = v; }
        if let Some(v) = self.show_menubar { cfg.ui.show_menubar = v; }
        if let Some(v) = self.word_wrap { cfg.editor.word_wrap = v; }
        if let Some(v) = self.remember_session { cfg.editor.remember_session = v; }
        if let Some(v) = self.recovery_seconds { cfg.editor.recovery_seconds = v.clamp(1, 60); }
    }
}

/// Create the default config file if missing; returns its path.
pub fn ensure_config_file(explicit: Option<PathBuf>) -> Option<PathBuf> {
    let p = explicit.or_else(Config::path)?;
    if !p.exists() {
        std::fs::create_dir_all(p.parent()?).ok()?;
        std::fs::write(&p, DEFAULT_CONFIG).ok()?;
    }
    Some(p)
}

/// Slint looks fonts up by real family name, so generic aliases such as `monospace`
/// are resolved through fontconfig once at startup (only when such an alias is used).
pub fn resolve_font_family(name: &str) -> String {
    let generic = matches!(name.trim().to_ascii_lowercase().as_str(), "monospace" | "mono" | "sans-serif" | "sans" | "serif");
    if !generic {
        return name.to_string();
    }
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{family}", name.trim()])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok());
    match out.as_deref().map(|f| f.split(',').next().unwrap_or("").trim()) {
        Some(f) if !f.is_empty() => f.to_string(),
        _ if name.eq_ignore_ascii_case("monospace") => "DejaVu Sans Mono".to_string(),
        _ => name.to_string(),
    }
}

/// An RGBA colour, kept free of any UI-toolkit type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

pub fn parse_hex(s: &str) -> Option<Rgba> {
    let h = s.trim().strip_prefix('#')?;
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    let nib = |i: usize| u8::from_str_radix(h.get(i..i + 1)?, 16).ok().map(|n| n * 17);
    match h.len() {
        3 => Some(Rgba(nib(0)?, nib(1)?, nib(2)?, 255)),
        6 => Some(Rgba(byte(0)?, byte(2)?, byte(4)?, 255)),
        8 => Some(Rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
        _ => None,
    }
}

/// Fully resolved palette (every key present).
#[derive(Debug, Clone)]
pub struct Palette {
    map: HashMap<&'static str, Rgba>,
}

impl Palette {
    fn resolve(defaults: &'static [(&'static str, &'static str)], user: &HashMap<String, String>) -> (Palette, Vec<String>) {
        let mut warnings = Vec::new();
        let mut map = HashMap::new();
        for (k, def) in defaults {
            let fallback = parse_hex(def).expect("built-in colour must be valid");
            let c = match user.get(*k) {
                Some(v) => parse_hex(v).unwrap_or_else(|| {
                    warnings.push(format!("config: colour `{k}` = {v:?} is not a valid #rgb/#rrggbb/#rrggbbaa"));
                    fallback
                }),
                None => fallback,
            };
            map.insert(*k, c);
        }
        for k in user.keys() {
            if !defaults.iter().any(|(d, _)| d == k) {
                warnings.push(format!("config: unknown colour key `{k}` ignored"));
            }
        }
        (Palette { map }, warnings)
    }

    pub fn get(&self, key: &str) -> Rgba {
        self.map.get(key).copied().unwrap_or(Rgba(255, 0, 255, 255))
    }
}

pub const DARK: &[(&str, &str)] = &[
    ("bg", "#1f2329"),
    ("fg", "#c8ccd4"),
    ("chrome_bg", "#181a1f"),
    ("chrome_fg", "#9da5b4"),
    ("border", "#2c313a"),
    ("hover", "#2a2f38"),
    ("popup_bg", "#252a33"),
    ("input_bg", "#14161a"),
    ("gutter_bg", "#1f2329"),
    ("gutter_fg", "#4b5263"),
    ("gutter_fg_active", "#9da5b4"),
    ("current_line", "#262b33"),
    ("selection", "#3e4a63"),
    ("cursor", "#528bff"),
    ("find_match", "#e5c07b44"),
    ("accent", "#61afef"),
    ("warn_bg", "#4a3b14"),
    ("warn_fg", "#e5c07b"),
    ("error", "#e06c75"),
    ("scrollbar", "#4b526388"),
    ("syn_comment", "#5c6370"),
    ("syn_string", "#98c379"),
    ("syn_number", "#d19a66"),
    ("syn_keyword", "#c678dd"),
    ("syn_function", "#61afef"),
    ("syn_type", "#e5c07b"),
    ("syn_constant", "#d19a66"),
    ("syn_operator", "#56b6c2"),
    ("syn_special", "#e06c75"),
];

pub const LIGHT: &[(&str, &str)] = &[
    ("bg", "#fafafa"),
    ("fg", "#383a42"),
    ("chrome_bg", "#eaeaeb"),
    ("chrome_fg", "#4f525e"),
    ("border", "#d4d4d6"),
    ("hover", "#dcdcde"),
    ("popup_bg", "#ffffff"),
    ("input_bg", "#ffffff"),
    ("gutter_bg", "#fafafa"),
    ("gutter_fg", "#a0a1a7"),
    ("gutter_fg_active", "#383a42"),
    ("current_line", "#f0f0f1"),
    ("selection", "#c5d8f5"),
    ("cursor", "#526fff"),
    ("find_match", "#e5c07b88"),
    ("accent", "#4078f2"),
    ("warn_bg", "#fff3cd"),
    ("warn_fg", "#7a5c00"),
    ("error", "#ca1243"),
    ("scrollbar", "#a0a1a788"),
    ("syn_comment", "#a0a1a7"),
    ("syn_string", "#50a14f"),
    ("syn_number", "#986801"),
    ("syn_keyword", "#a626a4"),
    ("syn_function", "#4078f2"),
    ("syn_type", "#c18401"),
    ("syn_constant", "#986801"),
    ("syn_operator", "#0184bc"),
    ("syn_special", "#e45649"),
];

pub const DEFAULT_CONFIG: &str = r##"# pisarnica configuration  (~/.config/pisarnica/config.toml)
# Every key is optional; the values below are the defaults.

[ui]
renderer = "auto"        # "auto" | "software" (lowest RAM) | "femtovg" (GPU)
show_menubar = true      # Ctrl+Shift+M toggles at runtime
window_width = 1000
window_height = 700
font_family = ""         # menus / tabs / status bar ("" = system default)
font_size = 13

[font]
family = "monospace"     # any installed monospace family, e.g. "JetBrains Mono"
size = 14                # Ctrl +/-/0 zoom at runtime

[editor]
tab_width = 4
insert_spaces = true     # false = insert real tab characters
auto_indent = true
highlight_current_line = true
syntax_highlighting = true
check_external_changes = true
word_wrap = false          # soft-wrap long lines (View > Word Wrap)
remember_session = false
recovery_seconds = 5

[theme]
mode = "dark"            # "dark" | "light"  (View > Theme saves your choice to state.toml, which wins over this)

# Override any colour of the active mode: #rgb, #rrggbb or #rrggbbaa.
# Keys: bg fg chrome_bg chrome_fg border hover popup_bg input_bg gutter_bg gutter_fg
#       gutter_fg_active current_line selection cursor find_match accent warn_bg
#       warn_fg error scrollbar syn_comment syn_string syn_number syn_keyword
#       syn_function syn_type syn_constant syn_operator syn_special
[theme.dark]
# bg = "#1f2329"
# accent = "#61afef"

[theme.light]
# bg = "#fafafa"
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("#fff"), Some(Rgba(255, 255, 255, 255)));
        assert_eq!(parse_hex("#102030"), Some(Rgba(16, 32, 48, 255)));
        assert_eq!(parse_hex("#10203040"), Some(Rgba(16, 32, 48, 64)));
        assert_eq!(parse_hex("102030"), None);
        assert_eq!(parse_hex("#12"), None);
        assert_eq!(parse_hex("#gggggg"), None);
    }

    #[test]
    fn default_config_parses_and_is_default() {
        let c: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.editor.tab_width, 4);
        assert!(c.is_dark());
    }

    #[test]
    fn palette_overrides_and_warnings() {
        let mut cfg = Config::default();
        cfg.theme.dark.insert("bg".into(), "#000000".into());
        cfg.theme.dark.insert("accent".into(), "nope".into());
        cfg.theme.dark.insert("bogus".into(), "#fff".into());
        let (p, w) = cfg.palette();
        assert_eq!(p.get("bg"), Rgba(0, 0, 0, 255));
        assert_eq!(p.get("accent"), parse_hex("#61afef").unwrap());
        assert_eq!(w.len(), 2);
    }

    #[test]
    fn every_palette_key_exists_in_both_modes() {
        for (k, _) in DARK {
            assert!(LIGHT.iter().any(|(l, _)| l == k), "{k} missing in LIGHT");
        }
        assert_eq!(DARK.len(), LIGHT.len());
    }
}
