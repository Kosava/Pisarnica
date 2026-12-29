//! File loading and crash-safe saving.

use encoding_rs::{Encoding, ISO_8859_2, UTF_8, WINDOWS_1250};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::{fchown, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        }
    }
    pub fn toggled(self) -> Self {
        match self {
            LineEnding::Lf => LineEnding::CrLf,
            LineEnding::CrLf => LineEnding::Lf,
        }
    }
}

/// File identity and timestamp snapshot used to detect external modification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskStamp {
    identity: (u64, u64),
    changed: (i64, i64),
    mtime: Option<SystemTime>,
    len: u64,
}

impl DiskStamp {
    pub fn of(path: &Path) -> Option<DiskStamp> {
        let m = fs::metadata(path).ok()?;
        Some(DiskStamp {
            identity: (m.dev(), m.ino()),
            changed: (m.ctime(), m.ctime_nsec()),
            mtime: m.modified().ok(),
            len: m.len(),
        })
    }
}

pub struct LoadedText {
    /// Always `\n`-normalised.
    pub text: String,
    pub line_ending: LineEnding,
    pub bom: bool,
    pub encoding: &'static Encoding,
}

pub fn read_text(path: &Path, requested: Option<&'static Encoding>) -> Result<LoadedText, String> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!("{}: is a directory", path.display()));
    }
    let mut bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return Err(format!("{}: looks like a binary file (NUL bytes) - not opened", path.display()));
    }
    let bom = requested.unwrap_or(UTF_8) == UTF_8 && bytes.starts_with(b"\xEF\xBB\xBF");
    if bom {
        bytes.drain(..3);
    }
    let (mut text, encoding) = match requested {
        Some(enc) if enc != UTF_8 => (decode_legacy(&bytes, enc)?, enc),
        _ => match String::from_utf8(bytes) {
            Ok(text) => (text, UTF_8),
            Err(e) if bom || requested.is_some() => return Err(format!("Invalid UTF-8: {e}")),
            Err(e) => {
                // C1 bytes usually mean Windows punctuation or ŠšŽž. In Latin-2
                // those letters use A9/B9/AE/BE. Ambiguous files can be reopened.
                let bytes = e.as_bytes();
                let enc = if !bytes.iter().any(|b| (0x80..=0x9f).contains(b))
                    && bytes.iter().any(|b| matches!(*b, 0xa9 | 0xb9 | 0xae | 0xbe))
                {
                    ISO_8859_2
                } else {
                    WINDOWS_1250
                };
                (decode_legacy(bytes, enc)?, enc)
            }
        },
    };
    let crlf = text.matches("\r\n").count();
    let lf = text.bytes().filter(|&b| b == b'\n').count();
    let line_ending = if crlf > 0 && crlf * 2 > lf { LineEnding::CrLf } else { LineEnding::Lf };
    if crlf > 0 {
        text = text.replace("\r\n", "\n");
    }
    Ok(LoadedText { text, line_ending, bom, encoding })
}

fn decode_legacy(bytes: &[u8], enc: &'static Encoding) -> Result<String, String> {
    enc.decode_without_bom_handling_and_without_replacement(bytes)
        .map(|s| s.into_owned())
        .ok_or_else(|| format!("Invalid {} text", enc.name()))
}

/// Write `path` atomically: temp file in the same directory -> fsync -> rename.
///
/// * symlinks are resolved first, so the link itself is preserved;
/// * permissions (and, when allowed, owner/group) of an existing file are kept;
/// * if the directory is not writable but the file is, falls back to in-place write.
pub fn atomic_write(path: &Path, fill: impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    let target: PathBuf = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let existing = fs::metadata(&target).ok();
    if existing.is_some() {
        // Surfaces EACCES / EROFS before we replace anything.
        OpenOptions::new().write(true).open(&target)?;
    }
    let dir = target.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let tmp = dir.join(format!(".{name}.{}.{APP}.tmp", std::process::id(), APP = crate::config::APP_NAME));

    let attempt = (|| -> io::Result<()> {
        let f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        let mut w = BufWriter::with_capacity(1 << 16, f);
        fill(&mut w)?;
        w.flush()?;
        let f = w.into_inner().map_err(|e| e.into_error())?;
        if let Some(m) = &existing {
            f.set_permissions(m.permissions())?;
            let _ = fchown(&f, Some(m.uid()), Some(m.gid())); // best effort
        }
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &target)
    })();

    match attempt {
        Ok(()) => {
            // Make the rename durable too (best effort).
            if let Ok(d) = File::open(&dir) {
                let _ = d.sync_all();
            }
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            if e.kind() == io::ErrorKind::PermissionDenied && existing.is_some() {
                // Directory not writable, file is: write in place.
                let f = OpenOptions::new().write(true).truncate(true).open(&target)?;
                let mut w = BufWriter::new(f);
                fill(&mut w)?;
                w.flush()?;
                w.get_ref().sync_all()?;
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pisarnica-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn atomic_write_preserves_mode_and_leaves_no_temp() {
        let d = tmpdir("atomic");
        let p = d.join("a.sh");
        fs::write(&p, "old").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o750)).unwrap();
        atomic_write(&p, |w| w.write_all(b"new contents")).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new contents");
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o750);
        let leftovers: Vec<_> = fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).collect();
        assert_eq!(leftovers.len(), 1);
    }

    #[test]
    fn atomic_write_follows_symlink() {
        let d = tmpdir("symlink");
        let real = d.join("real.txt");
        let link = d.join("link.txt");
        fs::write(&real, "x").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        atomic_write(&link, |w| w.write_all(b"y")).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "y");
    }

    #[test]
    fn read_text_detects_crlf_bom_and_binary() {
        let d = tmpdir("read");
        let p = d.join("c.txt");
        fs::write(&p, b"\xEF\xBB\xBFa\r\nb\r\nc").unwrap();
        let l = read_text(&p, None).unwrap();
        assert_eq!(l.text, "a\nb\nc");
        assert_eq!(l.line_ending, LineEnding::CrLf);
        assert!(l.bom);
        let b = d.join("bin");
        fs::write(&b, b"ab\0cd").unwrap();
        assert!(read_text(&b, None).is_err());
        let bad = d.join("bad");
        fs::write(&bad, b"ok \xFF\xFE").unwrap();
        assert!(read_text(&bad, Some(UTF_8)).is_err());
    }
}
