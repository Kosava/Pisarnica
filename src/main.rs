//! Pisarnica - a tiny, fast plain-text / code editor (Rust + Slint).
//!
//! Module map
//!   config.rs    TOML config + palette
//!   fileio.rs    load, atomic save, disk stamps
//!   document.rs  ropey buffer, selection, undo/redo, edit operations   (no UI)
//!   search.rs    find / replace over a rope                             (no UI)
//!   highlight.rs syntect-backed, cached, bounded-work highlighter       (no UI)
//!   input.rs     Key / KeyEvent / Command vocabulary                    (no UI)
//!   editor.rs    tabs, viewport, mouse, search state, ViewData builder  (no UI)
//!   bridge.rs    ViewData/Theme -> Slint properties, Slint keys -> Key
//!   main.rs      CLI, window wiring, async dialogs, timers
//!   ui/*.slint   the view

mod bridge;
mod config;
mod document;
mod editor;
mod fileio;
mod highlight;
mod input;
mod search;
mod recovery;
mod session;

slint::include_modules!();

use clap::Parser;
use config::{Config, APP_NAME, DEFAULT_CONFIG};
use editor::Editor;
use input::{Command, KeyEvent};
use slint::{CloseRequestResponse, ComponentHandle};
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "pisarnica", version, about = "Pisarnica - a tiny, fast plain-text and code editor")]
struct Cli {
    /// Files to open. `+N file` and `file:N` jump to line N (handy as $EDITOR).
    files: Vec<String>,
    /// Print a commented default config.toml and exit.
    #[arg(long)]
    print_default_config: bool,
    /// Use this config file instead of ~/.config/pisarnica/config.toml.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Override [ui] renderer: auto | software | femtovg.
    #[arg(long, value_name = "NAME")]
    renderer: Option<String>,
}

fn parse_targets(args: &[String]) -> Vec<(PathBuf, Option<usize>)> {
    let mut out = Vec::new();
    let mut pending: Option<usize> = None;
    for a in args {
        if let Some(n) = a.strip_prefix('+').and_then(|r| r.parse::<usize>().ok()) {
            pending = Some(n);
            continue;
        }
        let p = PathBuf::from(a);
        if !p.exists() {
            if let Some((f, l)) = a.rsplit_once(':') {
                if let (Ok(n), fp) = (l.parse::<usize>(), PathBuf::from(f)) {
                    if fp.exists() {
                        out.push((fp, Some(n)));
                        pending = None;
                        continue;
                    }
                }
            }
        }
        out.push((p, pending.take()));
    }
    out
}

// ---- application -----------------------------------------------------------------

struct App {
    ui: slint::Weak<AppWindow>,
    ed: RefCell<Editor>,
    recovery: RefCell<recovery::Recovery>,
    session: Option<session::Slot>,
    /// Only one dialog-driven flow (open / save / close / quit) at a time.
    busy: Cell<bool>,
    base_font: Cell<f32>,
    config_path: Option<PathBuf>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

// Winit caches the requested decoration flag even if the WM hides its frame.
// Keep both requests in one event callback. Yielding between them lets Wayland
// configure a temporary client frame and leaves its negative geometry offset.
fn restore_frame(mut set_decorations: impl FnMut(bool)) {
    set_decorations(false);
    set_decorations(true);
}

#[test]
fn restore_frame_finishes_before_next_dispatch() {
    assert_eq!(Command::from_id("restore-frame"), Some(Command::RestoreFrame));
    let mut requests = Vec::new();
    for _ in 0..3 {
        restore_frame(|enabled| requests.push(enabled));
        assert_eq!(requests, [false, true]);
        requests.clear();
    }
}

impl App {
    fn refresh(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = self.ed.borrow_mut().build_view();
        ui.set_recovery_enabled(self.ed.borrow().d().recovery_enabled);
        bridge::apply_view(&ui, &view);
    }

    fn spawn<F, Fut>(self: &Rc<Self>, f: F)
    where
        F: FnOnce(Rc<App>) -> Fut + 'static,
        Fut: Future<Output = ()> + 'static,
    {
        if self.busy.replace(true) {
            return;
        }
        let app = self.clone();
        let started = slint::spawn_local(async move {
            f(app.clone()).await;
            app.busy.set(false);
            app.refresh();
        });
        if started.is_err() {
            self.busy.set(false);
        }
    }

    fn on_key(self: &Rc<Self>, ev: KeyEvent, from_editor: bool) -> bool {
        if std::env::var_os("PISARNICA_DEBUG_KEYS").is_some() {
            eprintln!("key {:?} editor={from_editor}", ev);
        }
        if let Some(cmd) = Command::from_key(&ev, from_editor) {
            if cmd == Command::CloseFind && !self.ui.upgrade().is_some_and(|u| u.get_find_visible()) {
                return false; // Escape with no find bar: not ours
            }
            self.run(cmd);
            return true;
        }
        if from_editor {
            let handled = self.ed.borrow_mut().edit_key(&ev);
            if handled {
                self.refresh();
            }
            return handled;
        }
        false
    }

    fn run(self: &Rc<Self>, cmd: Command) {
        let Some(ui) = self.ui.upgrade() else { return };
        use Command::*;
        match cmd {
            New => self.ed.borrow_mut().new_doc(),
            Open => return self.spawn(open_flow),
            Save => {
                let id = self.ed.borrow().active_id();
                return self.spawn(move |app| async move {
                    save_flow(app, id, false).await;
                });
            }
            SaveAs => {
                let id = self.ed.borrow().active_id();
                return self.spawn(move |app| async move {
                    save_flow(app, id, true).await;
                });
            }
            CloseTab => {
                let id = self.ed.borrow().active_id();
                return self.spawn(move |app| async move {
                    close_flow(app, id).await;
                });
            }
            Quit => return self.spawn(quit_flow),
            NextTab => self.ed.borrow_mut().next_tab(),
            PrevTab => self.ed.borrow_mut().prev_tab(),
            GotoTab(i) => self.ed.borrow_mut().switch_to(i),
            Find | Replace => {
                let query = {
                    let mut ed = self.ed.borrow_mut();
                    ed.open_find();
                    ed.search.query.clone()
                };
                ui.invoke_show_find(cmd == Replace, query.as_str().into(), true);
            }
            FindNext | FindPrev => {
                if self.ed.borrow().search.query.is_empty() {
                    ui.invoke_show_find(false, "".into(), false);
                    self.ed.borrow_mut().open_find();
                } else {
                    self.ed.borrow_mut().find_step(cmd == FindNext);
                }
            }
            CloseFind => {
                self.ed.borrow_mut().close_find();
                ui.invoke_hide_find();
                ui.invoke_focus_editor();
            }
            ZoomIn => self.ed.borrow_mut().zoom(1.0),
            ZoomOut => self.ed.borrow_mut().zoom(-1.0),
            ZoomReset => {
                let base = self.base_font.get();
                self.ed.borrow_mut().zoom_reset(base);
            }
            ToggleMenubar => ui.set_menubar_visible(!ui.get_menubar_visible()),
            RestoreFrame => {
                use slint::winit_030::WinitWindowAccessor;
                ui.window().with_winit_window(|window| {
                    restore_frame(|enabled| window.set_decorations(enabled));
                    window.request_redraw();
                });
            }
            Copy => {
                let text = self.ed.borrow().copy_text();
                if let Some(t) = text {
                    ui.invoke_clipboard_copy(t.as_str().into());
                }
            }
            Cut => {
                let text = self.ed.borrow_mut().cut_text();
                if let Some(t) = text {
                    ui.invoke_clipboard_copy(t.as_str().into());
                }
            }
            Paste => {
                let t = ui.invoke_clipboard_paste();
                self.ed.borrow_mut().paste_text(&t);
            }
            ReloadConfig => self.reload_config(&ui),
            ToggleWrap => {
                self.ed.borrow_mut().toggle_wrap();
                let mut st = config::State::load();
                st.word_wrap = Some(self.ed.borrow().cfg.editor.word_wrap);
                st.save();
            }
            Preferences => {
                let cfg = self.ed.borrow().cfg.clone();
                ui.invoke_show_prefs(PrefsData {
                    dark: cfg.is_dark(),
                    font_family: cfg.font.family.as_str().into(),
                    font_size: cfg.font.size.round() as i32,
                    tab_width: cfg.editor.tab_width as i32,
                    insert_spaces: cfg.editor.insert_spaces,
                    auto_indent: cfg.editor.auto_indent,
                    highlight_line: cfg.editor.highlight_current_line,
                    syntax: cfg.editor.syntax_highlighting,
                    check_external: cfg.editor.check_external_changes,
                    show_menubar: ui.get_menubar_visible(),
                    word_wrap: cfg.editor.word_wrap,
                    remember_session: cfg.editor.remember_session,
                    recovery_seconds: cfg.editor.recovery_seconds as i32,
                });
            }
            ThemeDark | ThemeLight => {
                let mode = if cmd == ThemeDark { "dark" } else { "light" };
                config::State::save_theme(mode);
                let cfg = {
                    let mut ed = self.ed.borrow_mut();
                    ed.cfg.theme.mode = mode.into();
                    ed.cfg.clone()
                };
                let (pal, _) = cfg.palette();
                bridge::apply_theme(&ui, &pal, &cfg);
            }
            OpenConfig => {
                match config::ensure_config_file(self.config_path.clone()) {
                    Some(p) => {
                        let r = self.ed.borrow_mut().open_path(&p, None);
                        if let Err(e) = r {
                            self.ed.borrow_mut().flash(e);
                        }
                    }
                    None => self.ed.borrow_mut().flash("Cannot create the config file"),
                }
            }
            ToggleRecovery => {
                let mut ed = self.ed.borrow_mut();
                let d = ed.dm();
                d.recovery_enabled = !d.recovery_enabled;
                if d.recovery_enabled {
                    ed.flash("Recovery enabled for this tab");
                } else {
                    let result = self.recovery.borrow_mut().remove(d.id);
                    match result {
                        Ok(()) => ed.flash("Recovery off. Copy removed. Tab excluded from next session."),
                        Err(e) => ed.flash(format!("Recovery off. Could not delete copy: {e}")),
                    }
                }
            }
            ReloadFile => self.ed.borrow_mut().reload_active(None),
            ReopenAs(enc) => self.ed.borrow_mut().reload_active(Some(enc)),
            ConvertTo(enc) => self.ed.borrow_mut().dm().convert_to(enc),
            KeepMine => self.ed.borrow_mut().dm().ignore_external(),
            Undo | Redo | SelectAll | DuplicateLine | DeleteLine | MoveLineUp | MoveLineDown | ToggleLineEnding | ToggleIndent => {
                self.ed.borrow_mut().run_edit_command(&cmd);
            }
        }
        self.refresh();
    }

    fn reload_config(&self, ui: &AppWindow) {
        let (cfg, mut warnings) = Config::load(self.config_path.clone());
        let (pal, w2) = cfg.palette();
        warnings.extend(w2);
        bridge::apply_theme(ui, &pal, &cfg);
        self.base_font.set(cfg.font.size);
        let mut ed = self.ed.borrow_mut();
        ed.apply_config(cfg);
        ed.flash(warnings.first().cloned().unwrap_or_else(|| "Config reloaded".into()));
    }
}

// ---- async dialog flows (never block the event loop) ------------------------------

async fn open_flow(app: Rc<App>) {
    let start_dir = app.ed.borrow().d().path.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let mut dlg = rfd::AsyncFileDialog::new().set_title("Open files");
    if let Some(d) = start_dir {
        dlg = dlg.set_directory(d);
    }
    let Some(files) = dlg.pick_files().await else { return };
    let mut first = None;
    let mut errors = Vec::new();
    {
        let mut ed = app.ed.borrow_mut();
        for f in files {
            match ed.open_path(f.path(), None) {
                Ok(()) => {
                    first.get_or_insert(ed.active);
                }
                Err(e) => errors.push(e),
            }
        }
        if let Some(i) = first {
            ed.switch_to(i);
        }
        if let Some(e) = errors.first() {
            ed.flash(e.clone());
        }
    }
    if let Some(ui) = app.ui.upgrade() {
        ui.invoke_focus_editor();
    }
}

async fn save_flow(app: Rc<App>, id: u64, force_dialog: bool) -> bool {
    let (path, current) = {
        let ed = app.ed.borrow();
        let Some(d) = ed.doc_by_id(id) else { return false };
        (if force_dialog { None } else { d.path.clone() }, (d.path.clone(), d.title()))
    };
    let path = match path {
        Some(p) => p,
        None => {
            let mut dlg = rfd::AsyncFileDialog::new().set_title("Save As");
            match &current.0 {
                Some(p) => {
                    if let Some(dir) = p.parent() {
                        dlg = dlg.set_directory(dir);
                    }
                    if let Some(n) = p.file_name() {
                        dlg = dlg.set_file_name(n.to_string_lossy().as_ref());
                    }
                }
                None => dlg = dlg.set_file_name(current.1.as_str()),
            }
            match dlg.save_file().await {
                Some(h) => h.path().to_path_buf(),
                None => return false,
            }
        }
    };
    let res = app.ed.borrow_mut().save_doc(id, Some(path));
    match res {
        Ok(()) => {
            app.recovery.borrow_mut().forget(id);
            app.refresh();
            true
        }
        Err(e) => {
            app.ed.borrow_mut().flash(e);
            app.refresh();
            false
        }
    }
}

/// Returns true if the document was closed (saved or discarded), false if cancelled.
async fn close_flow(app: Rc<App>, id: u64) -> bool {
    if !confirm_close(app.clone(), id).await { return false; }
    app.recovery.borrow_mut().forget(id);
    app.ed.borrow_mut().remove_doc(id);
    app.refresh();
    true
}

async fn confirm_close(app: Rc<App>, id: u64) -> bool {
    let (dirty, title) = {
        let ed = app.ed.borrow();
        match ed.doc_by_id(id) {
            Some(d) => (d.is_dirty(), d.title()),
            None => return true,
        }
    };
    if dirty {
        let idx = app.ed.borrow().idx_of(id);
        if let Some(i) = idx {
            app.ed.borrow_mut().switch_to(i);
            app.refresh();
        }
        let answer = rfd::AsyncMessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Unsaved changes")
            .set_description(format!("Save changes to “{title}” before closing?"))
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom("Save".into(), "Discard".into(), "Cancel".into()))
            .show()
            .await;
        match answer {
            rfd::MessageDialogResult::Yes => {
                if !save_flow(app.clone(), id, false).await {
                    return false;
                }
            }
            rfd::MessageDialogResult::Custom(s) if s == "Save" => {
                if !save_flow(app.clone(), id, false).await {
                    return false;
                }
            }
            rfd::MessageDialogResult::No => {}
            rfd::MessageDialogResult::Custom(s) if s == "Discard" => {}
            _ => return false,
        }
    }
    true
}

async fn quit_flow(app: Rc<App>) {
    let active = app.ed.borrow().d().id;
    let dirty_ids: Vec<u64> = app.ed.borrow().docs.iter().filter(|d| d.is_dirty()).map(|d| d.id).collect();
    for id in dirty_ids {
        if !confirm_close(app.clone(), id).await { return; }
    }
    // Save As may have assigned a path during confirmation.
    let ed = app.ed.borrow();
    if let Some(slot) = &app.session {
        let mut snapshot = session::Snapshot::default();
        if ed.cfg.editor.remember_session {
            for d in &ed.docs { snapshot.push(d, active); }
        }
        if let Err(e) = slot.save(&snapshot) { eprintln!("Session save failed: {e}"); }
    }
    for d in &ed.docs { app.recovery.borrow_mut().forget(d.id); }
    let _ = slint::quit_event_loop();
}

// ---- startup -------------------------------------------------------------------------

fn select_backend(choice: &str) {
    let name = match choice.to_ascii_lowercase().as_str() {
        "software" => "software",
        "femtovg" => "femtovg",
        _ => return, // auto: Slint picks the best renderer that initialises
    };
    if let Err(e) = slint::BackendSelector::new().backend_name("winit".into()).renderer_name(name.into()).select() {
        eprintln!("{APP_NAME}: could not select renderer '{name}': {e}");
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let cli = Cli::parse();
    if cli.print_default_config {
        print!("{DEFAULT_CONFIG}");
        return Ok(());
    }
    let (cfg, mut warnings) = Config::load(cli.config.clone());
    let (palette, w2) = cfg.palette();
    warnings.extend(w2);
    select_backend(cli.renderer.as_deref().unwrap_or(&cfg.ui.renderer));
    let _ = slint::set_xdg_app_id(APP_NAME);

    let ui = AppWindow::new()?;
    bridge::apply_theme(&ui, &palette, &cfg);
    ui.set_menubar_visible(cfg.ui.show_menubar);
    ui.window().set_size(slint::LogicalSize::new(cfg.ui.window_width as f32, cfg.ui.window_height as f32));

    let app = Rc::new(App {
        ui: ui.as_weak(),
        base_font: Cell::new(cfg.font.size),
        config_path: cli.config.clone(),
        ed: RefCell::new(Editor::new(cfg)),
        recovery: RefCell::default(),
        session: session::Slot::acquire().map_err(|e| eprintln!("Session unavailable: {e}")).ok(),
        busy: Cell::new(false),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    if let Some(w) = warnings.first() {
        app.ed.borrow_mut().flash(w.clone());
    }

    // -- input / view callbacks
    {
        let a = app.clone();
        ui.on_editor_key(move |t, c, s, al, m| a.on_key(bridge::key_event(&t, c, s, al, m), true));
        let a = app.clone();
        ui.on_global_key(move |t, c, s, al, m| a.on_key(bridge::key_event(&t, c, s, al, m), false));
        let a = app.clone();
        ui.on_action(move |id| {
            if let Some(cmd) = Command::from_id(&id) {
                a.run(cmd);
                if !cmd_is_find(&id) {
                    if let Some(ui) = a.ui.upgrade() {
                        ui.invoke_focus_editor();
                    }
                }
            }
        });
        let a = app.clone();
        ui.on_mouse_down(move |x, y, shift| {
            a.ed.borrow_mut().mouse_down(x as f64, y as f64, shift);
            a.refresh();
        });
        let a = app.clone();
        ui.on_right_click(move |x, y| {
            a.ed.borrow_mut().context_click(x as f64, y as f64);
            a.refresh();
        });
        let a = app.clone();
        ui.on_mouse_drag(move |x, y| {
            a.ed.borrow_mut().mouse_drag(x as f64, y as f64);
            a.refresh();
        });
        ui.on_mouse_up(|| {});
        let a = app.clone();
        ui.on_gutter_down(move |y, shift| {
            a.ed.borrow_mut().gutter_down(y as f64, shift);
            a.refresh();
        });
        let a = app.clone();
        ui.on_gutter_drag(move |y| {
            a.ed.borrow_mut().gutter_drag(y as f64);
            a.refresh();
        });
        let a = app.clone();
        ui.on_hscroll_to(move |f| {
            a.ed.borrow_mut().hscroll_to_fraction(f as f64);
            a.refresh();
        });
        let a = app.clone();
        ui.on_scrolled(move |dx, dy, ctrl, shift| {
            if ctrl {
                if dy != 0.0 {
                    a.run(if dy > 0.0 { Command::ZoomIn } else { Command::ZoomOut });
                }
                return;
            }
            let (dx, dy) = if shift && dx == 0.0 { (dy, 0.0) } else { (dx, dy) };
            a.ed.borrow_mut().scroll_pixels(dx as f64, dy as f64);
            a.refresh();
        });
        let a = app.clone();
        ui.on_scroll_to(move |f| {
            a.ed.borrow_mut().scroll_to_fraction(f as f64);
            a.refresh();
        });
        let a = app.clone();
        ui.on_viewport_changed(move |w, h, cw, lh| {
            a.ed.borrow_mut().set_viewport(w as f64, h as f64, cw as f64, lh as f64);
            a.refresh();
        });
        let a = app.clone();
        ui.on_tab_activated(move |i| {
            a.ed.borrow_mut().switch_to(i as usize);
            a.refresh();
            if let Some(ui) = a.ui.upgrade() {
                ui.invoke_focus_editor();
            }
        });
        let a = app.clone();
        ui.on_tab_moved(move |from, to| {
            a.ed.borrow_mut().move_tab(from as usize, to as usize);
            a.refresh();
        });
        let a = app.clone();
        ui.on_prefs_apply(move |d| {
            let Some(ui) = a.ui.upgrade() else { return };
            let cfg = {
                let mut ed = a.ed.borrow_mut();
                let mut cfg = ed.cfg.clone();
                cfg.theme.mode = if d.dark { "dark" } else { "light" }.into();
                let fam = d.font_family.trim();
                cfg.font.family = if fam.is_empty() { "monospace".into() } else { fam.to_string() };
                cfg.font.size = d.font_size as f32;
                cfg.editor.tab_width = d.tab_width.max(1) as usize;
                cfg.editor.insert_spaces = d.insert_spaces;
                cfg.editor.auto_indent = d.auto_indent;
                cfg.editor.highlight_current_line = d.highlight_line;
                cfg.editor.syntax_highlighting = d.syntax;
                cfg.editor.check_external_changes = d.check_external;
                cfg.ui.show_menubar = d.show_menubar;
                cfg.editor.word_wrap = d.word_wrap;
                cfg.editor.remember_session = d.remember_session;
                cfg.editor.recovery_seconds = d.recovery_seconds.clamp(1, 60) as u64;
                ed.apply_config(cfg.clone());
                cfg
            };
            config::State::from_config(&cfg).save();
            a.base_font.set(cfg.font.size);
            let (pal, _) = cfg.palette();
            bridge::apply_theme(&ui, &pal, &cfg);
            ui.set_menubar_visible(cfg.ui.show_menubar);
            if !cfg.editor.remember_session {
                if let Some(slot) = &a.session {
                    if let Err(e) = slot.clear() {
                        a.ed.borrow_mut().flash(format!("Session cleanup failed: {e}"));
                        a.refresh();
                        return;
                    }
                }
            }
            a.ed.borrow_mut().flash("Preferences saved");
            a.refresh();
        });
        let a = app.clone();
        ui.on_prefs_open_config(move || {
            a.run(Command::OpenConfig);
        });
        let a = app.clone();
        ui.on_tab_closed(move |i| {
            let id = a.ed.borrow().docs.get(i as usize).map(|d| d.id);
            if let Some(id) = id {
                a.spawn(move |app| async move {
                    close_flow(app, id).await;
                });
            }
        });
    }

    // -- find / replace callbacks
    {
        let a = app.clone();
        ui.on_find_edited(move |t| {
            a.ed.borrow_mut().find_query_changed(t.to_string());
            a.refresh();
        });
        let a = app.clone();
        ui.on_find_next(move || {
            a.ed.borrow_mut().find_step(true);
            a.refresh();
        });
        let a = app.clone();
        ui.on_find_prev(move || {
            a.ed.borrow_mut().find_step(false);
            a.refresh();
        });
        let a = app.clone();
        ui.on_find_case(move |on| {
            a.ed.borrow_mut().set_case_sensitive(on);
            a.refresh();
        });
        let a = app.clone();
        ui.on_replace_one(move |t| {
            a.ed.borrow_mut().replace_one(&t);
            a.refresh();
        });
        let a = app.clone();
        ui.on_replace_all(move |t| {
            a.ed.borrow_mut().replace_all(&t);
            a.refresh();
        });
        let a = app.clone();
        ui.on_find_closed(move || a.run(Command::CloseFind));
    }

    // -- window close button -> same flow as Quit (asks about unsaved tabs)
    {
        let a = app.clone();
        ui.window().on_close_requested(move || {
            a.spawn(quit_flow);
            CloseRequestResponse::KeepWindowShown
        });
    }

    // -- syntax set loads off-thread; repaint when it is ready
    highlight::load_in_background(|| {
        let _ = slint::invoke_from_event_loop(|| {
            APP.with(|a| {
                if let Some(app) = a.borrow().as_ref() {
                    app.refresh();
                }
            });
        });
    });

    // -- poll the active file for external modification (one stat per tick)
    let poll = slint::Timer::default();
    {
        let a = app.clone();
        poll.start(slint::TimerMode::Repeated, Duration::from_millis(1500), move || {
            let changed = a.ed.borrow_mut().poll_external();
            if changed {
                a.refresh();
            }
        });
    }

    let backup = slint::Timer::default();
    {
        let a = app.clone();
        let mut elapsed = 0;
        backup.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
            elapsed += 1;
            if elapsed < a.ed.borrow().cfg.editor.recovery_seconds { return; }
            elapsed = 0;
            let result = a.recovery.borrow_mut().tick(&a.ed.borrow());
            if let Err(e) = result {
                a.ed.borrow_mut().flash(format!("Recovery backup failed: {e}"));
                a.refresh();
            }
        });
    }

    // -- open CLI files after the window is up (first paint is never delayed by file I/O)
    {
        let a = app.clone();
        let targets = parse_targets(&cli.files);
        slint::Timer::single_shot(Duration::from_millis(0), move || {
            let mut first = None;
            let mut errors = Vec::new();
            {
                let mut ed = a.ed.borrow_mut();
                if ed.cfg.editor.remember_session {
                    if let Some(slot) = &a.session {
                        match slot.restore(&mut ed) {
                            Ok(0) => (),
                            Ok(n) => errors.push(format!("Skipped {n} unavailable session file(s)")),
                            Err(e) => errors.push(format!("Session restore failed: {e}")),
                        }
                    }
                }
                for (p, line) in &targets {
                    match ed.open_path(p, *line) {
                        Ok(()) => {
                            first.get_or_insert(ed.active);
                            if line.is_some() { first = Some(ed.active); }
                        }
                        Err(e) => errors.push(e),
                    }
                }
                if let Some(i) = first {
                    ed.switch_to(i);
                }
                if let Err(e) = a.recovery.borrow_mut().restore(&mut ed) {
                    errors.push(format!("Recovery failed: {e}"));
                }
                if let Some(e) = errors.first() {
                    ed.flash(e.clone());
                }
            }
            a.refresh();
        });
    }

    app.refresh();
    ui.run()
}

fn cmd_is_find(id: &str) -> bool {
    matches!(id, "find" | "replace")
}
