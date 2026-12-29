//! One locked slot per concurrent window. Only file metadata survives exit.
use crate::{document::Document, editor::Editor, fileio, recovery};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

pub struct Slot {
    path: PathBuf,
    _lock: File,
}

impl Slot {
    pub fn acquire() -> io::Result<Self> {
        Self::at(&recovery::state_dir()?.join("sessions"))
    }

    fn at(base: &Path) -> io::Result<Self> {
        for i in 0u64.. {
            let dir = base.join(i.to_string());
            DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
            let lock = File::open(&dir)?;
            match lock.try_lock() {
                Ok(()) => {
                    return Ok(Self {
                        path: dir.join("tabs.toml"),
                        _lock: lock,
                    })
                }
                Err(fs::TryLockError::WouldBlock) => continue,
                Err(fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        unreachable!()
    }

    pub fn save(&self, snapshot: &Snapshot) -> io::Result<()> {
        if snapshot.tabs.is_empty() {
            return self.clear();
        }
        let text = toml::to_string(snapshot).map_err(io::Error::other)?;
        fileio::atomic_write(&self.path, |w| w.write_all(text.as_bytes()))
    }

    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub fn restore(&self, ed: &mut Editor) -> io::Result<usize> {
        let text = match fs::read_to_string(&self.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            result => result?,
        };
        let snapshot: Snapshot = toml::from_str(&text).map_err(io::Error::other)?;
        let mut active = 0;
        let mut skipped = 0;
        for t in snapshot.tabs {
            let Some(enc) = [
                encoding_rs::UTF_8,
                encoding_rs::ISO_8859_2,
                encoding_rs::WINDOWS_1250,
            ]
            .into_iter()
            .find(|enc| enc.name() == t.encoding) else {
                skipped += 1;
                continue;
            };
            if !t.path.is_file() || ed.open_encoded(&t.path, None, Some(enc)).is_err() {
                skipped += 1;
                continue;
            }
            if t.active {
                active = ed.active;
            }
            let d = ed.dm();
            let line = t.line.min(d.len_lines() - 1);
            d.set_cursor(d.line_start(line) + t.col.min(d.line_len(line)), false);
            d.scroll_y = t.y.max(0.).min((d.len_lines() - 1) as f64);
            d.scroll_x = t.x.max(0.);
            d.wrap_row = t.wrap.max(0.);
        }
        ed.switch_to(active);
        Ok(skipped)
    }
}

#[derive(Serialize, Deserialize, Default)]
pub struct Snapshot {
    tabs: Vec<Tab>,
}

#[derive(Serialize, Deserialize)]
struct Tab {
    path: PathBuf,
    encoding: String,
    active: bool,
    line: usize,
    col: usize,
    x: f64,
    y: f64,
    wrap: f64,
}

impl Snapshot {
    pub fn push(&mut self, d: &Document, active: u64) {
        if !d.recovery_enabled {
            return;
        }
        let Some(path) = d.path.clone() else { return };
        let (line, col) = d.line_col(d.cursor);
        self.tabs.push(Tab {
            path,
            encoding: d.disk_encoding.name().into(),
            active: d.id == active,
            line,
            col,
            x: d.scroll_x,
            y: d.scroll_y,
            wrap: d.wrap_row,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn private_tab_is_omitted_from_session() {
        let mut ed = Editor::new(Config::default());
        ed.dm().path = Some(PathBuf::from("/private.txt"));
        ed.dm().recovery_enabled = false;
        let mut snapshot = Snapshot::default();
        snapshot.push(ed.d(), ed.d().id);
        assert!(snapshot.tabs.is_empty());
    }

    #[test]
    fn independent_windows_restore_only_saved_text() {
        let base = std::env::temp_dir().join(format!(
            "pis-session-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let slot = Slot::at(&base).unwrap();
        let other = Slot::at(&base).unwrap();
        assert_ne!(slot.path, other.path);
        let mut ed = Editor::new(Config::default());
        for name in ["a", "b", "c"] {
            let path = base.join(name);
            fs::write(&path, "čćž\nsecond\nthird").unwrap();
            ed.open_path(&path, None).unwrap();
        }
        ed.move_tab(2, 0);
        ed.switch_to(1);
        ed.dm().reload(Some(encoding_rs::ISO_8859_2)).unwrap();
        ed.dm().convert_to(encoding_rs::UTF_8);
        ed.dm().set_cursor(10, false);
        ed.dm().insert_text("discard me");
        ed.docs[0].scroll_y = 1.;
        ed.docs[0].scroll_x = 2.;
        let mut snapshot = Snapshot::default();
        for d in &ed.docs {
            snapshot.push(d, ed.d().id);
        }
        slot.save(&snapshot).unwrap();
        other.clear().unwrap();
        drop(slot);
        fs::remove_file(base.join("b")).unwrap();
        fs::write(base.join("a"), b"x").unwrap();
        let mut restored = Editor::new(Config::default());
        let slot = Slot::at(&base).unwrap();
        assert_eq!(slot.restore(&mut restored).unwrap(), 1);
        assert_eq!(restored.docs.len(), 2);
        assert_eq!(restored.docs[0].title(), "c");
        assert_eq!(
            (restored.docs[0].scroll_x, restored.docs[0].scroll_y),
            (2., 1.)
        );
        assert_eq!(restored.d().title(), "a");
        assert_eq!(restored.d().encoding, encoding_rs::ISO_8859_2);
        assert_eq!(restored.d().rope.to_string(), "x");
        assert_eq!(restored.d().cursor, 1);
        restored.open_path(&base.join("c"), Some(2)).unwrap();
        assert_eq!(restored.docs.len(), 2);
        assert_eq!(restored.d().line_col(restored.d().cursor), (1, 0));
        slot.clear().unwrap();
        assert!(!slot.path.exists());
        fs::remove_dir_all(base).unwrap();
    }
}
