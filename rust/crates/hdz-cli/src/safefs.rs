//! Creating output files safely. `hdz` usually runs via `sudo` (no udev rule), in a directory
//! that may be shared, so:
//! - never follow a symlink when creating or replacing a file (`create_new`; replacing removes
//!   the old directory entry first instead of writing through it),
//! - when running as root, refuse output directories owned by anyone other than root or the
//!   calling user (`SUDO_UID`; without it, e.g. `su`/`doas`, only root),
//! - hand created files and directories back to the calling user (`SUDO_UID`/`SUDO_GID`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// `(uid, gid)` of the user who ran `sudo`, if any.
fn sudo_ids() -> Option<(u32, u32)> {
    let id = |var| std::env::var(var).ok().and_then(|v| v.parse::<u32>().ok());
    Some((id("SUDO_UID")?, id("SUDO_GID")?))
}

/// Hand an open file back to the sudo user (no path lookup, so no symlink race).
fn give_file(file: &File) {
    #[cfg(unix)]
    if let Some((uid, gid)) = sudo_ids() {
        let _ = std::os::unix::fs::fchown(file, Some(uid), Some(gid));
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// Hand a directory we just created back to the sudo user (`lchown`: never follows a symlink).
fn give_dir(dir: &Path) {
    #[cfg(unix)]
    if let Some((uid, gid)) = sudo_ids() {
        let _ = std::os::unix::fs::lchown(dir, Some(uid), Some(gid));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// The user (besides root) whose directories we may write into, or `None` if any owner is fine
/// (not running as root: the kernel's permission checks protect us then).
#[cfg(unix)]
fn trusted_user() -> Option<u32> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    if euid != 0 {
        return None;
    }
    Some(sudo_ids().map_or(0, |(uid, _)| uid))
}

/// Whether a directory owner is acceptable: root or the trusted user.
fn owner_ok(owner: u32, trusted: Option<u32>) -> bool {
    match trusted {
        None => true,
        Some(uid) => owner == 0 || owner == uid,
    }
}

#[cfg(unix)]
fn check_owner(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let trusted = trusted_user();
    // Check both the entry itself (a symlink?) and what it points to.
    for meta in [fs::symlink_metadata(dir)?, fs::metadata(dir)?] {
        if !owner_ok(meta.uid(), trusted) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} is owned by uid {}, not by you or root; refusing to write there as root",
                    dir.display(),
                    meta.uid()
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_owner(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// Create `dir` and any missing parents (new ones go to the sudo user), then check that it is
/// owned by root or the calling user.
pub fn ensure_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    if fs::symlink_metadata(dir).is_err() {
        if let Some(parent) = dir.parent() {
            ensure_dir(parent)?;
        }
        match fs::create_dir(dir) {
            Ok(()) => give_dir(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    if !fs::metadata(dir)?.is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    check_owner(dir)
}

/// Create a new file (fails if anything, including a dangling symlink, is in the way) and hand
/// it to the sudo user.
pub fn create_new(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    give_file(&file);
    Ok(file)
}

/// Create `<dir>/<stem>.<ext>`, or `<stem>-2.<ext>`, `-3`, ... if it exists.
pub fn create_unique(dir: &Path, stem: &str, ext: &str) -> io::Result<(PathBuf, File)> {
    for n in 1..1000 {
        let name = if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let path = dir.join(name);
        match create_new(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{}/{stem}-*.{ext}: too many files", dir.display()),
    ))
}

/// Remove a directory entry if present (a symlink itself, never its target).
fn remove_entry(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Write `data` to a new file at `path`. With `overwrite`, an existing entry is removed first
/// (not written through). A partly written file is removed again.
pub fn write_new(path: &Path, data: &[u8], overwrite: bool) -> io::Result<()> {
    if overwrite {
        remove_entry(path)?;
    }
    let mut file = create_new(path)?;
    let result = file.write_all(data).and_then(|()| file.sync_all());
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

/// Write via `<path>.part` and rename into place (replacing the entry, not following it).
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    write_new(&part, data, true)?;
    fs::rename(&part, path).inspect_err(|_| {
        let _ = fs::remove_file(&part);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hdz-safefs-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn owner_decisions() {
        // (owner, trusted user, ok). None = not root; Some(0) = root without sudo (su, doas).
        let table = [
            (1000, None, true),
            (0, Some(1000), true),
            (1000, Some(1000), true),
            (1001, Some(1000), false),
            (0, Some(0), true),
            (1000, Some(0), false),
        ];
        for (owner, sudo, ok) in table {
            assert_eq!(owner_ok(owner, sudo), ok, "owner {owner} sudo {sudo:?}");
        }
    }

    #[test]
    fn write_new_refuses_existing_unless_overwrite() {
        let d = tmp("write");
        let p = d.join("a.bin");
        write_new(&p, b"one", false).unwrap();
        assert!(write_new(&p, b"two", false).is_err());
        assert_eq!(fs::read(&p).unwrap(), b"one");
        write_new(&p, b"two", true).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_replaced_not_followed() {
        let d = tmp("symlink");
        let victim = d.join("victim");
        fs::write(&victim, b"precious").unwrap();
        let link = d.join("out.bin");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        // Without overwrite: refused (create_new does not follow the link).
        assert!(write_new(&link, b"evil", false).is_err());
        // With overwrite / atomic: the link is replaced, the target is untouched.
        write_new(&link, b"new", true).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"precious");
        std::os::unix::fs::symlink(&victim, d.join("fw.bin")).unwrap();
        write_atomic(&d.join("fw.bin"), b"fw").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"precious");
        assert_eq!(fs::read(d.join("fw.bin")).unwrap(), b"fw");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn unique_names_get_a_suffix() {
        let d = tmp("unique");
        let (a, _) = create_unique(&d, "run", "log").unwrap();
        let (b, _) = create_unique(&d, "run", "log").unwrap();
        assert_eq!(a.file_name().unwrap(), "run.log");
        assert_eq!(b.file_name().unwrap(), "run-2.log");
        let _ = fs::remove_dir_all(&d);
    }
}
