//! Resolve a PowerShell working directory before the owner has approved any I/O.
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
};

use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    },
    Win32::{
        Foundation::{
            INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
        },
        Storage::FileSystem::*,
        System::{
            IO::{DeviceIoControl, IO_STATUS_BLOCK},
            Ioctl::FSCTL_GET_REPARSE_POINT,
            SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK},
            WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
        },
    },
};

use super::{file_info, is_transparent_reparse_tag, reparse_tag, wide_path};

const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a local disk directory",
    )
}

/// Resolve an existing local drive directory without following a network mapping
/// or asking the filesystem to traverse a link, including links inside SUBST.
pub fn resolve_local_dir_no_network(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_owned();
    'restart: for hop in 0..=32 {
        if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(invalid());
        }
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(invalid());
        };
        let device = match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                format!("{}:", char::from(letter))
            }
            Prefix::Verbatim(name) if hop > 0 && volume_name(name) => {
                name.to_string_lossy().into_owned()
            }
            _ => return Err(invalid()),
        };
        if parts.next() != Some(Component::RootDir) {
            return Err(invalid());
        }
        let target = dos_device(&device)?;
        if target.starts_with(r"\??\") {
            // A SUBST target can itself contain a junction. Do not open the
            // substituted root or call GetDriveType on it before expanding it.
            path = substitute(&target)?.join(parts.as_path());
            continue;
        }
        if !local_device(&target) {
            return Err(invalid());
        }
        let root = wide_path(Path::new(&format!(r"\\?\{device}\")))?;
        let mut current = if device.ends_with(':') {
            PathBuf::from(format!(r"{device}\"))
        } else {
            PathBuf::from(format!(r"\\?\{device}\"))
        };
        // SAFETY: root names a locally mapped disk and is NUL terminated.
        if !matches!(
            unsafe { GetDriveTypeW(root.as_ptr()) },
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK
        ) {
            return Err(invalid());
        }
        // Open the verified device, not a potentially reassigned drive letter.
        let root = wide_path(Path::new(&format!(r"\\?\GLOBALROOT{target}\")))?;
        // SAFETY: root lives through the call. Only a successful handle is adopted.
        let mut dir = unsafe {
            let handle = CreateFileW(
                root.as_ptr(),
                FILE_READ_ATTRIBUTES,
                SHARE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_handle(handle)
        };
        let mut stack = Vec::new();
        while let Some(part) = parts.next() {
            let name = match part {
                Component::CurDir => continue,
                Component::ParentDir => {
                    if let Some(parent) = stack.pop() {
                        dir = parent;
                        current.pop();
                    }
                    continue;
                }
                Component::Normal(name)
                    if !name.to_string_lossy().contains([':', '/', '\\'])
                        && !name.to_string_lossy().ends_with([' ', '.']) =>
                {
                    name
                }
                _ => return Err(invalid()),
            };
            let child = open_child(&dir, name)?;
            let attrs = file_info(&child)?.dwFileAttributes;
            if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                let tag = reparse_tag(&child)?;
                if !is_transparent_reparse_tag(tag) {
                    path = link_target(&child, tag, &current)?.join(parts.as_path());
                    continue 'restart;
                }
            }
            if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            current.push(name);
            stack.push(dir);
            dir = child;
        }
        if file_info(&dir)?.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        // Use the final handle for long-name expansion and case normalization.
        let mut buf = vec![0; 32768];
        // Local mount points can refer to volumes with no drive letter.
        for format in [VOLUME_NAME_DOS, VOLUME_NAME_GUID] {
            // SAFETY: the output buffer holds the indicated number of UTF-16 units.
            let len = unsafe {
                GetFinalPathNameByHandleW(
                    dir.as_raw_handle(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    format,
                )
            } as usize;
            if len > 0 && len < buf.len() {
                return Ok(OsString::from_wide(&buf[..len]).into());
            }
        }
        return Err(invalid());
    }
    Err(invalid())
}

fn volume_name(name: &OsStr) -> bool {
    let s = name.to_string_lossy();
    s.len() == 44
        && s.starts_with("Volume{")
        && s.ends_with('}')
        && s[7..43].bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn dos_device(device: &str) -> io::Result<String> {
    let name = wide_path(Path::new(device))?;
    let mut buf = vec![0; 32768];
    // SAFETY: the name is terminated and buf holds the requested capacity.
    let len = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return Err(invalid());
    }
    let first = buf[..len as usize]
        .split(|&c| c == 0)
        .next()
        .ok_or_else(invalid)?;
    String::from_utf16(first).map_err(|_| invalid())
}

fn local_device(target: &str) -> bool {
    [
        r"\Device\HarddiskVolume",
        r"\Device\CdRom",
        r"\Device\Ramdisk",
    ]
    .iter()
    .any(|prefix| {
        target
            .strip_prefix(prefix)
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn substitute(target: &str) -> io::Result<PathBuf> {
    let name = target.strip_prefix(r"\??\").ok_or_else(invalid)?;
    let path = Path::new(name);
    if path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return Ok(path.into());
    }
    if name
        .split_once('\\')
        .is_some_and(|(volume, _)| volume_name(OsStr::new(volume)))
    {
        return Ok(format!(r"\\?\{name}").into());
    }
    Err(invalid())
}

// CreateFileW's OPEN_REPARSE_POINT only protects the last component. Use
// its NT equivalent relative to the pinned parent so a concurrent rename
// cannot redirect an already checked ancestor while we open the next name.
fn open_child(parent: &File, name: &OsStr) -> io::Result<File> {
    let mut buf: Vec<_> = name.encode_wide().collect();
    let size = u16::try_from(buf.len() * 2).map_err(|_| invalid())?;
    let name = UNICODE_STRING {
        Length: size,
        MaximumLength: size,
        Buffer: buf.as_mut_ptr(),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        ObjectName: &name,
        RootDirectory: parent.as_raw_handle(),
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let mut handle = null_mut();
    // SAFETY: the parent, single-component name and outputs stay live for this
    // synchronous open. No kernel traversal of reparse points is requested.
    unsafe {
        let status = NtCreateFile(
            &mut handle,
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attrs,
            &mut IO_STATUS_BLOCK::default(),
            null(),
            0,
            SHARE,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT | FILE_OPEN_FOR_BACKUP_INTENT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        );
        if status < 0 {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(status) as i32
            ));
        }
        Ok(File::from_raw_handle(handle))
    }
}

fn link_target(file: &File, tag: u32, parent: &Path) -> io::Result<PathBuf> {
    // REPARSE_DATA_BUFFER has an 8-byte header, four u16 offsets/lengths
    // and (only for symbolic links) a u32 Flags before PathBuffer.
    let start = match tag {
        IO_REPARSE_TAG_MOUNT_POINT => 8,
        IO_REPARSE_TAG_SYMLINK => 10,
        _ => return Err(invalid()),
    };
    let mut buf = [0u16; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize / 2];
    let mut bytes = 0;
    // SAFETY: file was opened synchronously without following the reparse point.
    unsafe {
        if DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            null(),
            0,
            buf.as_mut_ptr().cast(),
            MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
            &mut bytes,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    if u32::from(buf[0]) | (u32::from(buf[1]) << 16) != tag
        || bytes < (start * 2) as u32
        || bytes != u32::from(buf[2]) + 8
        || (buf[4] | buf[5]) & 1 != 0
    {
        return Err(invalid());
    }
    let offset = start + usize::from(buf[4]) / 2;
    let name = buf[..bytes as usize / 2]
        .get(offset..offset + usize::from(buf[5]) / 2)
        .ok_or_else(invalid)?;
    let name = String::from_utf16(name).map_err(|_| invalid())?;
    if tag == IO_REPARSE_TAG_SYMLINK && buf[8] == 1 && buf[9] == 0 {
        return relative_target(parent, &name);
    }
    substitute(&name)
}

fn relative_target(parent: &Path, name: &str) -> io::Result<PathBuf> {
    if name.is_empty() || name.starts_with(['/', '\\']) || name.contains([':', '\0']) {
        return Err(invalid());
    }
    // Every ancestor in `parent` has already been verified not to be a link.
    let mut resolved = parent.to_path_buf();
    for component in Path::new(name).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if resolved.parent().is_some() {
                    resolved.pop();
                }
            }
            Component::Normal(part) => resolved.push(part),
            _ => return Err(invalid()),
        }
    }
    Ok(resolved)
}

#[test]
fn only_local_device_mappings_and_substitutions_are_accepted() {
    for name in [
        r"\Device\Mup\server",
        r"\Device\LanmanRedirector\share",
        r"\Device\WebDavRedirector\share",
        r"\??\UNC\server\share",
        r"\\server\share",
        r"\Device\HarddiskVolume1\link",
    ] {
        assert!(!local_device(name));
        assert!(substitute(name).is_err());
    }
    assert!(local_device(r"\Device\HarddiskVolume12"));
    assert_eq!(substitute(r"\??\C:\dir").unwrap(), Path::new(r"C:\dir"));
    assert_eq!(
        relative_target(Path::new(r"C:\a\b"), r"..\target").unwrap(),
        Path::new(r"C:\a\target")
    );
    assert_eq!(
        relative_target(
            Path::new(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\a\b"),
            r"..\target"
        )
        .unwrap(),
        Path::new(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\a\target")
    );
}
