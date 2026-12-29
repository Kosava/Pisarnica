//! Private, per-document crash snapshots. A directory lock stays valid across
//! atomic replacement of the data file and is released by the OS on exit.
use crate::{
    config::APP_NAME,
    document::Document,
    editor::Editor,
    fileio::{self, LineEnding},
};
use std::{
    collections::HashMap,
    fs::{self, DirBuilder, File},
    io::{self, BufRead, BufReader},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    thread::JoinHandle,
};

type Version = (u64, &'static encoding_rs::Encoding, LineEnding, bool);

struct Draft {
    dir: PathBuf,
    _lock: File,
    version: Option<Version>,
    writer: Option<JoinHandle<io::Result<()>>>,
}

impl Draft {
    fn lock(dir: PathBuf) -> io::Result<Option<Self>> {
        let lock = File::open(&dir)?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self {
                dir,
                _lock: lock,
                version: None,
                writer: None,
            })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(job) = self.writer.take() {
            let result = job
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("snapshot worker failed")));
            if result.is_err() {
                self.version = None;
            }
            result?;
        }
        Ok(())
    }

    fn update(&mut self, d: &Document) -> io::Result<()> {
        if self.writer.as_ref().is_some_and(|w| !w.is_finished()) {
            return Ok(());
        }
        self.finish()?;
        let version = (d.rev, d.encoding, d.line_ending, d.bom);
        if self.version == Some(version) {
            return Ok(());
        }
        let rope = d.rope.clone();
        let title = d
            .recovered
            .clone()
            .unwrap_or_else(|| d.title())
            .replace(['\r', '\n'], " ");
        let header = format!(
            "P1 {} {} {} {} {}\n",
            d.encoding.name(),
            d.line_ending.label(),
            d.bom,
            d.cursor,
            title
        );
        let path = self.dir.join("data");
        self.writer = Some(std::thread::Builder::new().spawn(move || {
            fileio::atomic_write(&path, |out| {
                out.write_all(header.as_bytes())?;
                rope.write_to(out)
            })
        })?);
        self.version = Some(version);
        Ok(())
    }

    fn restore(&self, ed: &mut Editor) -> io::Result<u64> {
        let mut input = BufReader::new(File::open(self.dir.join("data"))?);
        let mut header = String::new();
        input.read_line(&mut header)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid recovery header");
        let fields: Vec<_> = header
            .strip_suffix('\n')
            .ok_or_else(invalid)?
            .splitn(6, ' ')
            .collect();
        let ["P1", enc, eol, bom, cursor, title] = fields.as_slice() else {
            return Err(invalid());
        };
        let encoding = [
            encoding_rs::UTF_8,
            encoding_rs::WINDOWS_1250,
            encoding_rs::ISO_8859_2,
        ]
        .into_iter()
        .find(|e| e.name() == *enc)
        .ok_or_else(invalid)?;
        let line_ending = match *eol {
            "LF" => LineEnding::Lf,
            "CRLF" => LineEnding::CrLf,
            _ => return Err(invalid()),
        };
        let bom = bom.parse::<bool>().map_err(|_| invalid())?;
        let cursor = cursor.parse::<usize>().map_err(|_| invalid())?;
        let rope = ropey::Rope::from_reader(input)?;
        if ed.docs.len() != 1 || !ed.d().is_pristine() {
            ed.new_doc();
        }
        let d = ed.dm();
        d.rope = rope;
        d.encoding = encoding;
        d.line_ending = line_ending;
        d.bom = bom;
        d.mark_recovered(title.to_string());
        d.set_cursor(cursor.min(d.len_chars()), false);
        Ok(d.id)
    }
}

#[derive(Default)]
pub struct Recovery {
    drafts: HashMap<u64, Draft>,
}

pub(crate) fn state_dir() -> io::Result<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .ok_or_else(|| io::Error::other("missing state directory"))?;
    Ok(base.join(APP_NAME))
}

impl Recovery {
    pub fn restore(&mut self, ed: &mut Editor) -> io::Result<()> {
        self.scan(&state_dir()?.join("recovery"), ed)
    }

    fn scan(&mut self, base: &Path, ed: &mut Editor) -> io::Result<()> {
        if !base.try_exists()? {
            return Ok(());
        }
        let mut error = None;
        for entry in fs::read_dir(base)? {
            if let Err(e) = entry.and_then(|entry| self.restore_entry(entry, ed)) {
                error = Some(e);
            }
        }
        if !self.drafts.is_empty() {
            ed.ensure_cursor_visible();
            ed.flash(format!(
                "Recovered {} unsaved document(s). Use Save As.",
                self.drafts.len()
            ));
        }
        error.map_or(Ok(()), Err)
    }

    fn restore_entry(&mut self, entry: fs::DirEntry, ed: &mut Editor) -> io::Result<()> {
        if !entry.file_type()?.is_dir()
            || !entry.file_name().as_encoded_bytes().starts_with(b"draft-")
        {
            return Ok(());
        }
        let Some(draft) = Draft::lock(entry.path())? else {
            return Ok(());
        };
        if draft.dir.join("data").try_exists()? {
            let id = draft.restore(ed)?;
            self.drafts.insert(id, draft);
        }
        Ok(())
    }

    pub fn forget(&mut self, id: u64) {
        if let Err(e) = self.remove(id) {
            eprintln!("Recovery cleanup: {e}");
        }
    }

    pub fn remove(&mut self, id: u64) -> io::Result<()> {
        if let Some(draft) = self.drafts.get_mut(&id) {
            let _ = draft.finish();
            match fs::remove_dir_all(&draft.dir) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                result => result?,
            }
            self.drafts.remove(&id);
        }
        Ok(())
    }

    pub fn tick(&mut self, ed: &Editor) -> io::Result<()> {
        self.sync(&state_dir()?.join("recovery"), ed)
    }

    fn sync(&mut self, base: &Path, ed: &Editor) -> io::Result<()> {
        let mut error = None;
        for d in &ed.docs {
            if let Err(e) = self.sync_document(base, d) {
                error = Some(e);
            }
        }
        error.map_or(Ok(()), Err)
    }

    fn sync_document(&mut self, base: &Path, d: &Document) -> io::Result<()> {
        if !d.recovery_enabled || !d.is_dirty() {
            return self.remove(d.id);
        }
        if let std::collections::hash_map::Entry::Vacant(slot) = self.drafts.entry(d.id) {
            DirBuilder::new().mode(0o700).recursive(true).create(base)?;
            let dir = base.join(format!(
                "draft-{}-{}-{}",
                std::process::id(),
                d.id,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            DirBuilder::new().mode(0o700).create(&dir)?;
            let Some(draft) = Draft::lock(dir)? else {
                return Ok(());
            };
            slot.insert(draft);
        }
        self.drafts.get_mut(&d.id).unwrap().update(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn interrupted_session() {
        const KEY: &str = "PISARNICA_RECOVERY_TEST_CHILD";
        let mut ed = Editor::new(Config::default());
        let mut recovery = Recovery::default();
        if let Some(base) = std::env::var_os(KEY) {
            let base = PathBuf::from(base);
            ed.open_path(&base.join("original.txt"), None).unwrap();
            ed.dm().insert_text("Žć\n");
            ed.dm().convert_to(encoding_rs::WINDOWS_1250);
            ed.dm().toggle_line_ending();
            ed.new_doc();
            ed.dm().insert_text("unsaved");
            recovery.sync(&base, &ed).unwrap();
            for draft in recovery.drafts.values_mut() {
                draft.finish().unwrap();
            }
            let mut other = Recovery::default();
            other
                .scan(&base, &mut Editor::new(Config::default()))
                .unwrap();
            assert!(other.drafts.is_empty());
            // Exit without normal window shutdown or Rust destructors.
            std::process::exit(0);
        }
        let base = std::env::temp_dir().join(format!("pisarnica-recovery-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let original = base.join("original.txt");
        fs::write(&original, "original").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "recovery::tests::interrupted_session"])
            .env(KEY, &base)
            .status()
            .unwrap();
        assert!(status.success());
        recovery.scan(&base, &mut ed).unwrap();
        assert_eq!(ed.docs.len(), 2);
        assert!(ed.docs.iter().all(|d| d.path.is_none() && d.is_dirty()));
        let d = ed
            .docs
            .iter()
            .find(|d| d.title().contains("original.txt"))
            .unwrap();
        assert_eq!(d.rope, "Žć\noriginal");
        assert_eq!(d.cursor, 3);
        assert_eq!(d.encoding, encoding_rs::WINDOWS_1250);
        assert_eq!(d.line_ending, LineEnding::CrLf);
        assert!(ed.docs.iter().any(|d| d.rope == "unsaved"));
        assert_eq!(fs::read_to_string(original).unwrap(), "original");
        for d in &ed.docs {
            recovery.forget(d.id);
        }
        assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn bad_draft_does_not_block_valid_draft() {
        let base = std::env::temp_dir().join(format!("pisarnica-bad-{}", std::process::id()));
        for (name, data) in [
            ("draft-corrupt", "invalid"),
            ("draft-good", "P1 UTF-8 LF false 1 ok\nhello"),
        ] {
            fs::create_dir_all(base.join(name)).unwrap();
            fs::write(base.join(name).join("data"), data).unwrap();
        }
        let mut ed = Editor::new(Config::default());
        let mut recovery = Recovery::default();
        assert!(recovery.scan(&base, &mut ed).is_err());
        assert_eq!(ed.d().rope, "hello");
        assert!(base.join("draft-corrupt/data").exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn unavailable_directory_and_full_disk_allow_retry() {
        let base = std::env::temp_dir().join(format!("pisarnica-retry-{}", std::process::id()));
        let mut ed = Editor::new(Config::default());
        let mut recovery = Recovery::default();
        ed.dm().insert_text("first");
        fs::write(&base, "blocked").unwrap();
        assert!(recovery.sync(&base, &ed).is_err());
        fs::remove_file(&base).unwrap();
        recovery.sync(&base, &ed).unwrap();
        let draft = recovery.drafts.get_mut(&ed.d().id).unwrap();
        draft.finish().unwrap();
        // Simulate a failed background write without filling the real disk.
        draft.writer = Some(std::thread::spawn(
            || Err(io::ErrorKind::StorageFull.into()),
        ));
        while !draft.writer.as_ref().unwrap().is_finished() {
            std::thread::yield_now();
        }
        ed.new_doc();
        ed.dm().insert_text("second");
        assert_eq!(
            recovery.sync(&base, &ed).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
        assert_eq!(recovery.drafts.len(), 2);
        recovery.sync(&base, &ed).unwrap();
        for draft in recovery.drafts.values_mut() {
            draft.finish().unwrap();
            assert!(draft.version.is_some());
            assert!(draft.dir.join("data").exists());
        }
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn disabling_recovery_removes_only_the_selected_copy() {
        let base = std::env::temp_dir().join(format!("pisarnica-private-{}", std::process::id()));
        let mut ed = Editor::new(Config::default());
        let mut recovery = Recovery::default();
        ed.dm().insert_text("public");
        ed.new_doc();
        ed.dm().insert_text("private");
        recovery.sync(&base, &ed).unwrap();
        ed.dm().recovery_enabled = false;
        recovery.remove(ed.d().id).unwrap();
        ed.dm().insert_text(" more");
        recovery.sync(&base, &ed).unwrap();
        assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
        assert!(recovery.drafts.contains_key(&ed.docs[0].id));
        assert!(!recovery.drafts.contains_key(&ed.d().id));
        ed.dm().recovery_enabled = true;
        recovery.sync(&base, &ed).unwrap();
        assert_eq!(recovery.drafts.len(), 2);
        for d in &ed.docs {
            recovery.remove(d.id).unwrap();
        }
        fs::remove_dir(base).unwrap();
    }

    #[test]
    fn undo_to_clean_removes_snapshot() {
        let base = std::env::temp_dir().join(format!("pisarnica-undo-{}", std::process::id()));
        let mut ed = Editor::new(Config::default());
        let mut recovery = Recovery::default();
        ed.dm().insert_text("abc");
        recovery.sync(&base, &ed).unwrap();
        ed.dm().undo();
        recovery.sync(&base, &ed).unwrap();
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
        fs::remove_dir(base).unwrap();
    }
}
