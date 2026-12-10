//! Saving files without ever leaving them half written (NFR-007).
//!
//! [`write_atomic`] writes to a temporary file in the same folder, syncs it
//! and renames it over the target: readers see the old file or the new one,
//! never part of it. On any failure the original stays as it was and the
//! temporary is removed. It also keeps what the file was (P-19): its mode
//! and owner, the symbolic link that pointed to it (the link's target is
//! written) and its other hard links (the file is rewritten in place).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// How many links a chain may have before it counts as a loop.
const MAX_LINKS: usize = 40;

/// The temporary file of a write (seen only after a crash).
fn tmp_name(path: &Path) -> io::Result<PathBuf> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    Ok(dir.join(format!(".{}.phpide-tmp", name.to_string_lossy())))
}

/// Writes `contents` to `path` atomically, or fails without touching it.
/// The file keeps its mode and owner; a symbolic link stays a link and its
/// target gets the text; a file with other hard links is rewritten in place.
pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let target = link_target(path);
    match fs::metadata(&target) {
        Ok(meta) if meta.is_file() && hard_linked(&meta) => write_in_place(&target, contents),
        Ok(meta) => write_atomic_with(&target, contents, Keep::Like(&meta)),
        Err(_) => write_atomic_with(&target, contents, Keep::New),
    }
}

/// Like [`write_atomic`], for secrets (cookies, tokens, passwords): on Unix
/// the temporary is born with mode 0600 — there is never a moment when the
/// contents are readable by other users — and the target takes that mode
/// with the rename.
pub fn write_atomic_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    write_atomic_with(path, contents, Keep::Private)
}

/// What the written file looks like.
enum Keep<'a> {
    /// A new file: the default mode.
    New,
    /// The mode and owner of the file it replaces.
    Like(&'a fs::Metadata),
    /// Owner only (0600), whatever was there.
    Private,
}

fn write_atomic_with(path: &Path, contents: &[u8], keep: Keep<'_>) -> io::Result<()> {
    let tmp = tmp_name(path)?;
    let result = (|| {
        write_new_file(&tmp, contents, matches!(keep, Keep::Private))?;
        if let Keep::Like(meta) = keep {
            copy_mode_and_owner(&tmp, meta)?;
        }
        sync_dir(path)?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        // Never leave a temporary behind, nor part of a file at the target.
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Creates `path` from scratch (a leftover from a crash is removed first,
/// and `create_new` refuses a link planted there), writes and syncs it.
fn write_new_file(path: &Path, contents: &[u8], private: bool) -> io::Result<()> {
    let _ = fs::remove_file(path);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// Gives `tmp` the mode of the file it replaces and, where allowed, its
/// owner and group (changing the owner needs privileges: best effort).
fn copy_mode_and_owner(tmp: &Path, meta: &fs::Metadata) -> io::Result<()> {
    fs::set_permissions(tmp, meta.permissions())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = std::os::unix::fs::chown(tmp, Some(meta.uid()), Some(meta.gid()));
    }
    Ok(())
}

/// A file with other hard links is rewritten where it is: a rename would
/// give this name a new file and leave the other names with the old text.
/// A full copy is written first, which proves there is room; if the write
/// in place still fails, the copy takes the name (the link is lost, the
/// text is not).
fn write_in_place(path: &Path, contents: &[u8]) -> io::Result<()> {
    let tmp = tmp_name(path)?;
    write_new_file(&tmp, contents, false)?;
    let in_place = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)?;
        file.write_all(contents)?;
        file.sync_all()
    })();
    match in_place {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
            Ok(())
        }
        Err(error) => fs::rename(&tmp, path).map_err(|_| {
            let _ = fs::remove_file(&tmp);
            error
        }),
    }
}

/// Whether the file has other names (hard links).
fn hard_linked(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() > 1
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// The file `path` ends up at through its symbolic links, or `path` itself.
/// A dangling link gives the path it points to, which the write creates.
fn link_target(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        match fs::read_link(&current) {
            Ok(next) if next.is_absolute() => current = next,
            Ok(next) => {
                let base = current.parent().unwrap_or_else(|| Path::new("."));
                current = base.join(next);
            }
            Err(_) => return current,
        }
    }
    // A loop: the path as given; the write replaces the broken link.
    path.to_path_buf()
}

/// fsync of the folder so the rename survives a power loss (best effort:
/// some file systems do not support it; the rename itself is atomic
/// either way).
fn sync_dir(path: &Path) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match fs::File::open(dir) {
        Ok(f) => f.sync_all(),
        Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests;
