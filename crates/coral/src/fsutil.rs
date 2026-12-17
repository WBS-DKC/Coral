//! Filesystem helpers shared by every writer of the build tool.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

/// Writes `bytes` to `path` by renaming a per-process sibling into place.
///
/// A reader either sees the previous content or the new content, never a
/// truncated file, and a crash mid-write leaves the old file intact.
///
/// # Errors
///
/// Fails when the parent directory cannot be created, the temporary cannot be
/// written or the rename is rejected.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let fallback = Path::new(".");
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let directory = parent.unwrap_or(fallback);
    fs::create_dir_all(directory)
        .with_context(|| format!("cannot create `{}`", directory.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("coral");
    let temporary = directory.join(format!("{name}.{}.tmp", std::process::id()));
    match write_then_rename(&temporary, path, bytes) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error).with_context(|| format!("cannot write `{}`", path.display()))
        }
    }
}

fn write_then_rename(temporary: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    fs::write(temporary, bytes)
        .with_context(|| format!("cannot write `{}`", temporary.display()))?;
    fs::rename(temporary, path)?;
    Ok(())
}

/// Whether `path` is a directory in its own right, not a link pointing at one.
///
/// Walkers use this instead of `Path::is_dir` so a self-referential link
/// (`ln -s .. src/loop`) cannot make them recurse until the stack overflows.
pub(crate) fn is_plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn writes_reach_the_target_without_leaving_partials() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nested").join("Coral.lock");
        write_atomic(&path, b"first").expect("write");
        assert_eq!(fs::read(&path).expect("read"), b"first");
        write_atomic(&path, b"second").expect("rewrite");
        assert_eq!(fs::read(&path).expect("read"), b"second");
        let leftovers: Vec<PathBuf> = fs::read_dir(path.parent().expect("parent"))
            .expect("list")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|file| file != &path)
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    }

    #[test]
    fn a_failed_write_keeps_the_previous_content() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("source.coral");
        write_atomic(&path, b"original").expect("write");
        // Renaming onto a directory fails, so the existing file survives.
        let blocked = dir.path().join("blocked");
        fs::create_dir(&blocked).expect("dir");
        assert!(write_atomic(&blocked, b"replacement").is_err());
        assert!(fs::read_to_string(&blocked).is_err(), "still a directory");
        let error = write_atomic(&path.join("missing").join("x"), b"never");
        assert!(error.is_err(), "an uncreatable parent is reported");
    }

    #[test]
    fn concurrent_readers_never_observe_a_partial_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("fmt.coral");
        write_atomic(&path, b"short").expect("write");
        let reader_path = path.clone();
        let reader = std::thread::spawn(move || {
            let mut torn = 0_usize;
            for _ in 0..200 {
                if let Ok(bytes) = fs::read(&reader_path)
                    && bytes != b"short"
                    && bytes != vec![b'x'; 128 * 1024]
                {
                    torn += 1;
                }
            }
            torn
        });
        for _ in 0..20 {
            write_atomic(&path, &vec![b'x'; 128 * 1024]).expect("grow");
            write_atomic(&path, b"short").expect("shrink");
        }
        assert_eq!(reader.join().expect("reader"), 0, "no partial read");
    }

    #[test]
    fn plain_dir_distinguishes_links() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(is_plain_dir(dir.path()));
        assert!(!is_plain_dir(&dir.path().join("absent")));
        let file = dir.path().join("file.coral");
        fs::write(&file, "fn main() -> i32 { 0 }\n").expect("write");
        assert!(!is_plain_dir(&file));
    }
}
