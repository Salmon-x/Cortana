//! OS primitives shared by the host and local extensions.
#![warn(missing_docs)]

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

/// Owner-only creation mode on Unix. On Windows inherit the parent directory's ACL.
pub fn private_options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    #[cfg(unix)]
    opts.mode(0o600);
    #[cfg(windows)]
    opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    opts
}

/// Open a fresh file for private content. Restrict its ACL before writing any bytes.
pub fn create_private(path: &Path) -> io::Result<File> {
    let mut opts = private_options();
    opts.create_new(true).write(true);
    #[cfg(windows)]
    opts.access_mode(
        windows_sys::Win32::Foundation::GENERIC_WRITE
            | windows_sys::Win32::Storage::FileSystem::WRITE_DAC,
    );
    let file = opts.open(path)?;
    if let Err(error) = protect(&file) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(file)
}

#[cfg(unix)]
fn protect(file: &File) -> io::Result<()> {
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

#[cfg(windows)]
fn protect(file: &File) -> io::Result<()> {
    use std::{os::windows::io::AsRawHandle, ptr::null_mut};
    use windows_sys::{
        Win32::{
            Foundation::LocalFree,
            Security::{
                Authorization::{
                    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
                },
                DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
                SetKernelObjectSecurity,
            },
        },
        core::w,
    };
    // Protected DACL: owner rights, SYSTEM and local administrators only.
    let mut descriptor = null_mut();
    // SAFETY: the string is static and NUL-terminated. Windows allocates the
    // descriptor, which remains valid through SetKernelObjectSecurity.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;;FA;;;OW)(A;;FA;;;SY)(A;;FA;;;BA)"),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let ok = SetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        );
        let error = (ok == 0).then(io::Error::last_os_error);
        LocalFree(descriptor);
        error.map_or(Ok(()), Err)
    }
}

/// Replace an existing document without discarding its Windows DACL.
#[cfg(windows)]
pub fn replace_document(temp: &Path, path: &Path) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (path, temp) = (wide(path), wide(temp));
    // SAFETY: both paths were opened through std::fs (no embedded NUL), and the
    // terminated buffers outlive this synchronous call. ACL merge errors are fatal.
    if unsafe { ReplaceFileW(path.as_ptr(), temp.as_ptr(), null(), 0, null(), null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Read an ordinary file without following a final symlink or reparse point.
pub fn read_regular(path: &Path) -> io::Result<File> {
    let mut opts = File::options();
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let file = opts.read(true).open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    Ok(file)
}

/// Return the volume and file index of a regular Windows file with one link.
/// The metadata comes from the live handle so a replaced name cannot redirect it.
#[cfg(windows)]
pub fn single_link_identity(file: &File) -> io::Result<(u32, u64)> {
    use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    let mut info = MaybeUninit::uninit();
    // SAFETY: the live file owns the handle, and the OS initializes info on success.
    let info = unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) == 0 {
            return Err(io::Error::last_os_error());
        }
        info.assume_init()
    };
    if info.nNumberOfLinks != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one hard link",
        ));
    }
    Ok((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

/// Create private directories recursively, inheriting the profile ACL on Windows.
pub fn private_dir(path: &Path) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    dir.mode(0o700);
    dir.recursive(true).create(path)
}

/// Return a handle suitable for locking a cache. Windows locks byte ranges
/// on ordinary files only, so keep a stable sidecar outside the prune set.
pub fn directory_lock_file(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path);
    #[cfg(windows)]
    {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut name = path.as_os_str().to_os_string();
        name.push(".lock");
        let file = private_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(name)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(file)
    }
}

/// A process tree owned by a Windows job.
#[cfg(windows)]
pub type JobChild = Box<dyn process_wrap::tokio::ChildWrapper>;

/// Assign the child before it runs, suppress console windows, and terminate
/// remaining descendants when the job is dropped, even on cancellation.
#[cfg(windows)]
pub fn job(command: tokio::process::Command) -> process_wrap::tokio::CommandWrap {
    use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject, KillOnDrop};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;
    let mut wrapped = CommandWrap::from(command);
    wrapped
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(JobObject)
        .wrap(KillOnDrop);
    wrapped
}
