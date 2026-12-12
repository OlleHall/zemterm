//! Files that zemterm hands to the programs of a tab: a picture pasted from the clipboard,
//! or a file dropped on a `--connect` tab. They are saved where the shell runs (by the agent
//! on the host), so that a program there, such as Claude Code or Codex, can read the path
//! that is pasted. Old files are removed after a day.
//!
//! Shared by both programs (`#[path]` include in the agent), so it only uses std.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::lang::{tr, trf};

/// Largest file that is copied (the protocol carries it in one frame).
pub const MAX_SIZE: usize = 48 << 20;
/// How long the files are kept.
const KEEP: Duration = Duration::from_secs(24 * 3600);

/// `$XDG_CACHE_HOME/zemterm/files`, or `~/.cache/zemterm/files`.
fn dir() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|d| Path::new(d).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| Path::new(&h).join(".cache")))?;
    Some(cache.join("zemterm").join("files"))
}

/// A file name that needs no quoting in a shell: other characters become `_`.
pub fn clean_name(name: &str) -> String {
    let base = Path::new(name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut clean: String =
        base.chars().map(|c| if c.is_alphanumeric() || "._-+,@".contains(c) { c } else { '_' }).collect();
    if clean.starts_with(['.', '-']) {
        clean.replace_range(..1, "_");
    }
    if clean.is_empty() { "file".into() } else { clean }
}

/// `name` with `-n` before the extension.
fn numbered(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}-{n}.{ext}"),
        _ => format!("{name}-{n}"),
    }
}

/// Save `data` under (a cleaned) `name`, with a number added when the name is taken; the
/// full path. Only the user can read the directory and the file.
pub fn save(name: &str, data: &[u8]) -> io::Result<PathBuf> {
    let dir =
        dir().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr!("HOME is not set", "HOME är inte satt",)))?;
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    cleanup(&dir);
    let name = clean_name(name);
    for n in 1..1000 {
        let path = dir.join(if n == 1 { name.clone() } else { numbered(&name, n) });
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path);
        match file {
            Ok(mut f) => {
                if let Err(e) = f.write_all(data) {
                    let _ = fs::remove_file(&path);
                    return Err(e);
                }
                return Ok(path);
            },
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {},
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, trf!("{name} already exists", "{name} finns redan")))
}

/// Sweep on startup, then even when no new files arrive. Both the local
/// application and the persistent remote server own their respective cache.
pub fn start_cleanup() {
    let Some(dir) = dir() else { return };
    let _ = std::thread::Builder::new().name("file-cleanup".into()).spawn(move || {
        loop {
            cleanup(&dir);
            std::thread::sleep(Duration::from_secs(10 * 60));
        }
    });
}

fn cleanup(dir: &Path) {
    sweep(dir);
    // Where earlier versions put them.
    let old = dir.with_file_name("filer");
    sweep(&old);
    let _ = fs::remove_dir(old);
}

/// Remove files older than `KEEP`.
fn sweep(dir: &Path) {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    let now = SystemTime::now();
    for e in entries.flatten() {
        let old = e
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > KEEP);
        if old {
            let _ = fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_removes_only_expired_files() {
        let root = std::env::temp_dir().join(format!("zemterm-sweep-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join("files");
        fs::create_dir(&dir).unwrap();
        let expired = dir.join("expired");
        let file = fs::File::create(&expired).unwrap();
        file.set_modified(SystemTime::now() - KEEP - Duration::from_secs(1)).unwrap();
        fs::write(dir.join("recent"), b"keep").unwrap();
        fs::create_dir(dir.join("subdir")).unwrap();
        cleanup(&dir);
        assert!(!expired.exists());
        assert!(dir.join("recent").exists());
        assert!(dir.join("subdir").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cleans_names() {
        assert_eq!(clean_name("skärmbild 1.png"), "skärmbild_1.png");
        assert_eq!(clean_name("/tmp/a'b$c.txt"), "a_b_c.txt");
        assert_eq!(clean_name(".bashrc"), "_bashrc");
        assert_eq!(clean_name("-rf"), "_rf");
        assert_eq!(clean_name(""), "file");
        assert_eq!(numbered("a.png", 2), "a-2.png");
        assert_eq!(numbered("a.tar.gz", 3), "a.tar-3.gz");
        assert_eq!(numbered("README", 2), "README-2");
    }
}
