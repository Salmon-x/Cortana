#[cfg(unix)]
use std::{
    fs::Permissions,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Creates the directory that will hold `path`.
pub(crate) fn create_parent(path: &Path) -> io::Result<()> {
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => fs::create_dir_all(parent),
        None => Ok(()),
    }
}

/// Creates the directory that will hold `path` and limits it to the owner (mode 0700).
pub(crate) fn create_private_parent(path: &Path) -> io::Result<()> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Ok(());
    };
    cortana_platform::private_dir(parent)?;
    #[cfg(unix)]
    fs::set_permissions(parent, Permissions::from_mode(0o700))?;
    Ok(())
}

/// Replaces `path` with `bytes` through a synced temporary file and a rename, so readers see
/// either the old or the new contents. Removes the temporary file on failure.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_through(path, bytes, |p| {
        OpenOptions::new().write(true).create_new(true).open(p)
    })
}

/// [`replace`] for secrets: the file is readable and writable only by the owner (mode 0600)
/// from the moment it is created.
pub(crate) fn replace_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_through(path, bytes, cortana_platform::create_private)
}

/// [`replace`] for an executable accessible only to the owner (mode 0700).
pub(crate) fn replace_private_executable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    return write_through(path, bytes, |p| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(p)
    });
    #[cfg(windows)]
    replace_private(path, bytes)
}

fn write_through(
    path: &Path,
    bytes: &[u8],
    create: impl Fn(&Path) -> io::Result<File>,
) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = side_path(path, &format!(".tmp-{}-{id}", std::process::id()));
        match create(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let write = || {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Holds an exclusive lock on the side file `path.lock` until the returned file drops.
pub(crate) fn lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(side_path(path, ".lock"))?;
    file.lock()?;
    Ok(file)
}

/// `path` with `suffix` appended to its file name.
pub(crate) fn side_path(path: &Path, suffix: &str) -> PathBuf {
    let mut side = path.as_os_str().to_owned();
    side.push(suffix);
    side.into()
}
