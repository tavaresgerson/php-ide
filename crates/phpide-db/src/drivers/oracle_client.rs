//! Oracle Instant Client for the Oracle driver (L-38): the IDE does not
//! ship it (Oracle's license), but downloads Basic Light from Oracle's
//! permanent links when the user asks, into the IDE's data folder
//! (`~/.local/share/phpide/oracle`, `%LOCALAPPDATA%\phpide\oracle`), where
//! the driver looks for it.
//!
//! On Linux the client's libraries need each other (`libnnz`,
//! `libclntshcore`), which the system finds only with `LD_LIBRARY_PATH` or
//! `ldconfig`: the IDE loads them from the client's folder first
//! ([`preload`]). `libnnz` has no name of its own (no SONAME), so loading it
//! first does not answer `libclntsh`'s need for it: in the client the IDE
//! downloaded, that need is turned into one `libclntsh` already has
//! ([`unlink_nnz`]); its functions come from the `libnnz` loaded before. Distributions that renamed `libaio.so.1` (Ubuntu 24.04
//! and Debian 13: `libaio.so.1t64`) would keep any Instant Client from
//! loading: the IDE keeps a copy under the old name in its data folder and
//! loads it too, so the client finds it among the libraries loaded.

use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::time::Duration;

use phpide_core::{Component, ErrorKind, IdeError};

fn client_error(message: impl Into<String>, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "oracle.client",
        ErrorKind::Io,
        message.into(),
        action.to_string(),
    )
}

/// Where the IDE keeps the Instant Client it downloaded.
pub fn install_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join("phpide").join("oracle"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
            .map(|base| base.join("phpide").join("oracle"))
    }
}

/// Oracle's permanent link to the newest Basic Light for this system.
pub fn download_url() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some(
            "https://download.oracle.com/otn_software/linux/instantclient/instantclient-basiclite-linuxx64.zip",
        ),
        ("linux", "aarch64") => Some(
            "https://download.oracle.com/otn_software/linux/instantclient/instantclient-basiclite-linux-arm64.zip",
        ),
        ("windows", "x86_64") => Some(
            "https://download.oracle.com/otn_software/nt/instantclient/instantclient-basiclite-windows.zip",
        ),
        _ => None,
    }
}

/// The library file the client folder must have.
pub fn library_name() -> &'static str {
    if cfg!(windows) {
        "oci.dll"
    } else if cfg!(target_os = "macos") {
        "libclntsh.dylib"
    } else {
        "libclntsh.so"
    }
}

/// The newest Instant Client the IDE downloaded, if any.
pub fn installed() -> Option<PathBuf> {
    let base = install_dir()?;
    let mut found: Vec<PathBuf> = std::fs::read_dir(&base)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|folder| folder.join(library_name()).exists())
        .collect();
    found.sort_by_key(|folder| version_key(folder));
    found.pop()
}

/// `instantclient_23_7` → `[23, 7]`, to sort versions.
pub fn version_key(folder: &Path) -> Vec<u32> {
    folder
        .to_string_lossy()
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse::<u32>().ok())
        .collect()
}

/// Downloads Basic Light and unpacks it into [`install_dir`]; the folder
/// of the client.
pub fn download() -> Result<PathBuf, IdeError> {
    let url = download_url().ok_or_else(|| {
        client_error(
            format!(
                "Oracle has no Instant Client download for {} {}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            "install Oracle Instant Client by hand and set PHPIDE_ORACLE_CLIENT to its folder",
        )
    })?;
    let base = install_dir().ok_or_else(|| {
        client_error(
            "no folder for the IDE's data",
            "set HOME (or XDG_DATA_HOME)",
        )
    })?;
    let wire = phpide_http::client::WireRequest::new("GET", url);
    let options = phpide_http::client::Options {
        timeout: Some(Duration::from_secs(30 * 60)),
        ..Default::default()
    };
    let response = phpide_http::client::send(
        &wire,
        &options,
        None,
        &phpide_http::client::CancelToken::new(),
    )
    .map_err(|error| {
        client_error(
            "the Instant Client download failed",
            "check the internet connection (download.oracle.com) and try again",
        )
        .with_detail(error.to_string())
    })?;
    if response.status != 200 {
        return Err(client_error(
            format!("Oracle answered {} to the download", response.status),
            "try again later, or install Instant Client by hand",
        ));
    }
    unpack(std::io::Cursor::new(response.body), &base)
}

/// Unpacks an Instant Client zip into `base`; its folder.
pub fn unpack(archive: impl Read + Seek, base: &Path) -> Result<PathBuf, IdeError> {
    let broken = |detail: String| {
        client_error(
            "the Instant Client archive could not be unpacked",
            "try the download again",
        )
        .with_detail(detail)
    };
    let mut zip = zip::ZipArchive::new(archive).map_err(|error| broken(error.to_string()))?;
    // Unpacked beside, then moved in place: a half-done folder is never
    // taken for a client.
    let staging = base.join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|error| broken(error.to_string()))?;
    zip.extract(&staging)
        .map_err(|error| broken(error.to_string()))?;
    let top = std::fs::read_dir(&staging)
        .map_err(|error| broken(error.to_string()))?
        .flatten()
        .map(|entry| entry.path())
        .find(|folder| folder.join(library_name()).exists())
        .ok_or_else(|| broken(format!("no {} in the archive", library_name())))?;
    let name = top.file_name().map(PathBuf::from).unwrap_or_default();
    let target = base.join(&name);
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&top, &target).map_err(|error| broken(error.to_string()))?;
    let _ = std::fs::remove_dir_all(&staging);
    if cfg!(target_os = "linux") {
        prepare(&target);
    }
    Ok(target)
}

/// Linux: makes `libclntsh` in a client the IDE downloaded loadable
/// without `LD_LIBRARY_PATH` (see [`unlink_nnz`]). Done once; nothing when
/// already done or not possible.
pub fn prepare(folder: &Path) {
    let Ok(library) = std::fs::canonicalize(folder.join("libclntsh.so")) else {
        return;
    };
    let Ok(bytes) = std::fs::read(&library) else {
        return;
    };
    if let Some(patched) = unlink_nnz(&bytes) {
        let partial = library.with_extension("partial");
        if std::fs::write(&partial, patched).is_ok() {
            let _ = std::fs::rename(&partial, &library);
        }
    }
}

/// An ELF64 little-endian library whose `DT_NEEDED` for `libnnz…so` is
/// turned into its `DT_NEEDED` for `libclntshcore…` (needed twice is
/// harmless); `None` when there is nothing to change.
pub fn unlink_nnz(elf: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(elf.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(elf.get(at..at + 4)?.try_into().ok()?));
    let u64_at = |at: usize| Some(u64::from_le_bytes(elf.get(at..at + 8)?.try_into().ok()?));
    // ELF64, little endian.
    if elf.get(..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let phoff = u64_at(0x20)? as usize;
    let phentsize = u16_at(0x36)? as usize;
    let phnum = u16_at(0x38)? as usize;
    let mut loads = Vec::new();
    let mut dynamic = None;
    for index in 0..phnum {
        let at = phoff + index * phentsize;
        let kind = u32_at(at)?;
        let (offset, vaddr, filesz) = (u64_at(at + 8)?, u64_at(at + 16)?, u64_at(at + 32)?);
        match kind {
            1 => loads.push((offset, vaddr, filesz)),
            2 => dynamic = Some((offset as usize, filesz as usize)),
            _ => {}
        }
    }
    let (dyn_at, dyn_size) = dynamic?;
    let to_offset = |vaddr: u64| {
        loads
            .iter()
            .find(|(_, start, size)| vaddr >= *start && vaddr < start + size)
            .map(|(offset, start, _)| (offset + (vaddr - start)) as usize)
    };
    let entries: Vec<(usize, u64, u64)> = (0..dyn_size / 16)
        .filter_map(|index| {
            let at = dyn_at + index * 16;
            Some((at, u64_at(at)?, u64_at(at + 8)?))
        })
        .take_while(|(_, tag, _)| *tag != 0)
        .collect();
    let strtab = to_offset(entries.iter().find(|(_, tag, _)| *tag == 5)?.2)?;
    let name = |value: u64| -> Option<&[u8]> {
        let start = strtab + value as usize;
        let rest = elf.get(start..)?;
        Some(&rest[..rest.iter().position(|byte| *byte == 0)?])
    };
    let needed: Vec<(usize, u64)> = entries
        .iter()
        .filter(|(_, tag, _)| *tag == 1)
        .map(|(at, _, value)| (*at, *value))
        .collect();
    let core = needed
        .iter()
        .find(|(_, value)| name(*value).is_some_and(|n| n.starts_with(b"libclntshcore")))?
        .1;
    let nnz: Vec<usize> = needed
        .iter()
        .filter(|(_, value)| {
            name(*value).is_some_and(|n| n.starts_with(b"libnnz") && n.ends_with(b".so"))
        })
        .map(|(at, _)| *at)
        .collect();
    if nnz.is_empty() {
        return None;
    }
    let mut out = elf.to_vec();
    for at in nnz {
        out[at + 8..at + 16].copy_from_slice(&core.to_le_bytes());
    }
    Some(out)
}

/// The system's library folders.
#[cfg(target_os = "linux")]
const LIBRARY_DIRS: [&str; 6] = [
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/usr/lib64",
    "/usr/lib",
    "/lib64",
    "/lib",
];

/// `libaio.so.1t64` renamed back: its name inside (the SONAME, also the
/// base of its version definitions) becomes `libaio.so.1`, shorter, so the
/// file keeps its layout.
pub fn rename_soname(library: &[u8]) -> Option<Vec<u8>> {
    let old: &[u8] = b"libaio.so.1t64\0";
    let new: &[u8] = b"libaio.so.1\0\0\0\0";
    let mut out = library.to_vec();
    let mut found = false;
    let mut at = 0;
    while let Some(offset) = out[at..]
        .windows(old.len())
        .position(|window| window == old)
    {
        let start = at + offset;
        out[start..start + new.len()].copy_from_slice(new);
        at = start + new.len();
        found = true;
    }
    found.then_some(out)
}

/// Loads a library for the whole process (never closed); whether it
/// loaded.
#[cfg(target_os = "linux")]
fn load(path: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(path.to_string_lossy().as_bytes()) else {
        return false;
    };
    // SAFETY: a path to a shared library; the handle is kept.
    !unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) }.is_null()
}

/// Linux: what the Oracle Client in `folder` needs before it loads —
/// `libaio.so.1` (see [`preload_libaio`]), then its own `libclntshcore`
/// and `libnnz`. Nothing elsewhere.
pub fn preload(folder: Option<&Path>) {
    #[cfg(target_os = "linux")]
    {
        preload_libaio();
        let Some(folder) = folder else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        // Only the IDE's own client is changed; one installed by hand finds
        // its libraries as Oracle's instructions set up (ldconfig).
        if install_dir().is_some_and(|ours| folder.starts_with(ours)) {
            prepare(folder);
        }
        // The versioned name (the one the client asks for) first.
        names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        for prefix in ["libclntshcore.so", "libnnz"] {
            for name in names.iter().filter(|name| name.starts_with(prefix)) {
                if load(&folder.join(name)) {
                    break;
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = folder;
}

/// Linux without `libaio.so.1` but with `libaio.so.1t64`: loads a copy
/// named `libaio.so.1` (kept in the IDE's data folder), so that the Oracle
/// Client finds it. Nothing when the system has the library.
#[cfg(target_os = "linux")]
fn preload_libaio() {
    {
        use std::sync::OnceLock;
        static DONE: OnceLock<()> = OnceLock::new();
        DONE.get_or_init(|| {
            let wanted = "libaio.so.1";
            if LIBRARY_DIRS
                .iter()
                .any(|dir| Path::new(dir).join(wanted).exists())
            {
                return;
            }
            let Some(renamed) = LIBRARY_DIRS
                .iter()
                .map(|dir| Path::new(dir).join("libaio.so.1t64"))
                .find(|path| path.exists())
            else {
                return;
            };
            let Some(base) = install_dir() else {
                return;
            };
            let copy = base.join("compat").join(wanted);
            if !copy.exists() {
                let Some(bytes) = std::fs::read(&renamed)
                    .ok()
                    .and_then(|bytes| rename_soname(&bytes))
                else {
                    return;
                };
                let _ = std::fs::create_dir_all(base.join("compat"));
                let partial = copy.with_extension("partial");
                if std::fs::write(&partial, bytes).is_err()
                    || std::fs::rename(&partial, &copy).is_err()
                {
                    return;
                }
            }
            load(&copy);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn an_archive_becomes_a_client_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(format!("instantclient_23_9/{}", library_name()), options)
                .unwrap();
            zip.write_all(b"not really a library").unwrap();
            zip.start_file("instantclient_23_9/BASIC_LITE_LICENSE", options)
                .unwrap();
            zip.write_all(b"license").unwrap();
            zip.finish().unwrap();
        }
        let folder = unpack(std::io::Cursor::new(bytes), dir.path()).unwrap();
        assert_eq!(folder, dir.path().join("instantclient_23_9"));
        assert!(folder.join(library_name()).exists());
        assert!(folder.join("BASIC_LITE_LICENSE").exists());
        // Nothing half-done left beside it.
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1);
        // Not a client: refused.
        let mut empty = Vec::new();
        zip::ZipWriter::new(std::io::Cursor::new(&mut empty))
            .finish()
            .unwrap();
        assert!(unpack(std::io::Cursor::new(empty), dir.path()).is_err());
    }

    /// The real download (75 MB), when asked: `PHPIDE_TEST_ORACLE_DOWNLOAD=1`.
    #[test]
    fn real_download_when_asked() {
        if std::env::var_os("PHPIDE_TEST_ORACLE_DOWNLOAD").is_none() {
            eprintln!("BLOCKED: PHPIDE_TEST_ORACLE_DOWNLOAD missing; the download did not run");
            return;
        }
        let folder = download().unwrap();
        assert!(folder.join(library_name()).exists(), "{}", folder.display());
        assert_eq!(installed(), Some(folder));
    }

    #[test]
    fn the_library_name_inside_is_renamed_in_place() {
        let library = b"\x7fELF..libaio.so.1t64\0..LIBAIO_0.4\0..libaio.so.1t64\0";
        let renamed = rename_soname(library).unwrap();
        assert_eq!(renamed.len(), library.len());
        assert_eq!(
            renamed,
            b"\x7fELF..libaio.so.1\0\0\0\0..LIBAIO_0.4\0..libaio.so.1\0\0\0\0".to_vec()
        );
        assert_eq!(rename_soname(b"no name here"), None);
    }

    /// A minimal ELF64: one LOAD, a dynamic section needing libnnz.so and
    /// libclntshcore.so.23.1.
    fn library(needs: &[&str]) -> Vec<u8> {
        let mut strtab = vec![0u8];
        let mut offsets = Vec::new();
        for name in needs {
            offsets.push(strtab.len() as u64);
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
        }
        let (phoff, strtab_at) = (64usize, 64 + 2 * 56);
        let dyn_at = strtab_at + strtab.len();
        let mut dynamic: Vec<(u64, u64)> = offsets.iter().map(|offset| (1, *offset)).collect();
        dynamic.push((5, strtab_at as u64));
        dynamic.push((0, 0));
        let mut elf = vec![0u8; dyn_at + dynamic.len() * 16];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[0x20..0x28].copy_from_slice(&(phoff as u64).to_le_bytes());
        elf[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        elf[0x38..0x3a].copy_from_slice(&2u16.to_le_bytes());
        let total = elf.len() as u64;
        let program = |elf: &mut Vec<u8>, at: usize, kind: u32, offset: u64, size: u64| {
            elf[at..at + 4].copy_from_slice(&kind.to_le_bytes());
            elf[at + 8..at + 16].copy_from_slice(&offset.to_le_bytes());
            elf[at + 16..at + 24].copy_from_slice(&offset.to_le_bytes());
            elf[at + 32..at + 40].copy_from_slice(&size.to_le_bytes());
        };
        program(&mut elf, phoff, 1, 0, total);
        program(
            &mut elf,
            phoff + 56,
            2,
            dyn_at as u64,
            (dynamic.len() * 16) as u64,
        );
        elf[strtab_at..dyn_at].copy_from_slice(&strtab);
        for (index, (tag, value)) in dynamic.iter().enumerate() {
            let at = dyn_at + index * 16;
            elf[at..at + 8].copy_from_slice(&tag.to_le_bytes());
            elf[at + 8..at + 16].copy_from_slice(&value.to_le_bytes());
        }
        elf
    }

    #[test]
    fn libnnz_is_needed_no_more() {
        let elf = library(&["libnnz.so", "libc.so.6", "libclntshcore.so.23.1"]);
        let patched = unlink_nnz(&elf).unwrap();
        assert_eq!(patched.len(), elf.len());
        // The first DT_NEEDED now names libclntshcore (its string offset).
        let dyn_at = 64 + 2 * 56 + 1 + "libnnz.so\0libc.so.6\0libclntshcore.so.23.1\0".len();
        let value = u64::from_le_bytes(patched[dyn_at + 8..dyn_at + 16].try_into().unwrap());
        assert_eq!(value, ("libnnz.so\0libc.so.6\0".len() + 1) as u64);
        // Done once: nothing more to change.
        assert_eq!(unlink_nnz(&patched), None);
        assert_eq!(unlink_nnz(&library(&["libc.so.6"])), None);
        assert_eq!(unlink_nnz(b"not an elf"), None);
    }

    #[test]
    fn versions_sort_as_numbers() {
        let mut folders = [
            PathBuf::from("/x/instantclient_23_7"),
            PathBuf::from("/x/instantclient_23_10"),
            PathBuf::from("/x/instantclient_21_15"),
        ];
        folders.sort_by_key(|folder| version_key(folder));
        assert_eq!(
            folders.last().unwrap(),
            &PathBuf::from("/x/instantclient_23_10")
        );
    }
}
