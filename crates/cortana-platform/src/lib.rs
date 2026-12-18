//! OS primitives shared by the host and local extensions.
#![warn(missing_docs)]

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};
#[cfg(windows)]
use std::{
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null_mut,
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::PSECURITY_DESCRIPTOR,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT,
    },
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

#[cfg(any(windows, test))]
fn private_sddl(user_sid: &str, inherit: bool) -> String {
    let flags = if inherit { "OICI" } else { "" };
    // An elevated token can create objects owned by Administrators. Grant the
    // user's own SID access even when that group is deny-only under UAC.
    let user = match user_sid {
        "S-1-5-18" | "S-1-5-32-544" => String::new(),
        _ => format!("(A;{flags};FA;;;{user_sid})"),
    };
    format!("D:P{user}(A;{flags};FA;;;OW)(A;{flags};FA;;;SY)(A;{flags};FA;;;BA)")
}

#[cfg(windows)]
fn current_user_sid() -> io::Result<String> {
    use windows_sys::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    struct SidString(*mut u16);
    impl Drop for SidString {
        fn drop(&mut self) {
            // SAFETY: ConvertSidToStringSidW transfers this allocation to us.
            unsafe { LocalFree(self.0.cast()) };
        }
    }

    let mut token = null_mut();
    // SAFETY: OpenProcessToken returns a fresh handle on success. OwnedHandle
    // takes sole ownership and calls CloseHandle on every return path.
    let token = unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(token)
    };
    let mut needed = 0;
    // SAFETY: a null output buffer of length zero queries the required size.
    if unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut needed) }
        != 0
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
        return Err(error);
    }
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    let mut wide = null_mut();
    // SAFETY: buf is pointer-aligned and holds at least needed bytes. The SID
    // belongs to buf and is converted before that buffer is dropped.
    unsafe {
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        if ConvertSidToStringSidW(sid, &mut wide) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let wide = SidString(wide);
    // SAFETY: the converted SID is NUL-terminated and owned by wide.
    unsafe { windows::core::PCWSTR(wide.0).to_string() }
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(windows)]
struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

#[cfg(windows)]
impl SecurityDescriptor {
    fn new(inherit: bool) -> io::Result<Self> {
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        let sddl = private_sddl(&current_user_sid()?, inherit);
        let wide: Vec<_> = sddl.encode_utf16().chain([0]).collect();
        let mut descriptor = null_mut();
        // SAFETY: wide is NUL-terminated. On success we own the descriptor.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }

    fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }
}

#[cfg(windows)]
impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: the conversion allocated this descriptor with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

#[cfg(windows)]
fn protect(file: &File) -> io::Result<()> {
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SetKernelObjectSecurity,
    };
    let desc = SecurityDescriptor::new(false)?;
    // SAFETY: the file and its descriptor outlive this synchronous call.
    if unsafe {
        SetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            desc.as_ptr(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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

/// Read an ordinary file without following a final symlink or link reparse point.
pub fn read_regular(path: &Path) -> io::Result<File> {
    let mut opts = File::options();
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let probe = opts.read(true).open(path)?;
    #[cfg(windows)]
    return checked_regular(probe, || File::open(path));
    #[cfg(unix)]
    {
        if !probe.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        Ok(probe)
    }
}

#[cfg(any(windows, test))]
fn is_transparent_reparse_tag(tag: u32) -> bool {
    // Only Cloud Files (CLOUD through CLOUD_F) and CompactOS (WOF).
    (tag & !0x0000_F000) == 0x9000_001A || tag == 0x8000_0017
}

#[cfg(windows)]
fn reparse_tag(file: &File) -> io::Result<u32> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TAG_INFO, FileAttributeTagInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: the output type and size match FileAttributeTagInfo.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ReparseTag)
}

#[cfg(windows)]
fn checked_regular(probe: File, reopen: impl FnOnce() -> io::Result<File>) -> io::Result<File> {
    let meta = probe.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        if !meta.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        return Ok(probe);
    }
    if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
        || !is_transparent_reparse_tag(reparse_tag(&probe)?)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    // Keep the probe open to pin the file ID while the filter hydrates the file.
    // Reopening must never create or truncate a replacement at the same name.
    let expected = file_identity(&probe)?;
    let hydrated = reopen()?;
    let hydrated_meta = hydrated.metadata()?;
    if !hydrated_meta.is_file()
        || (hydrated_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            && !is_transparent_reparse_tag(reparse_tag(&hydrated)?))
        || file_identity(&hydrated)? != expected
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(hydrated)
}

#[cfg(windows)]
fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns the live handle and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(windows)]
fn identity(info: &BY_HANDLE_FILE_INFORMATION) -> (u32, u64) {
    (
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    )
}

#[cfg(windows)]
fn file_identity(file: &File) -> io::Result<(u32, u64)> {
    Ok(identity(&file_info(file)?))
}

/// Return the volume and file index of a regular Windows file with one link.
/// The metadata comes from the live handle so a replaced name cannot redirect it.
#[cfg(windows)]
pub fn single_link_identity(file: &File) -> io::Result<(u32, u64)> {
    let info = file_info(file)?;
    if info.nNumberOfLinks != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one hard link",
        ));
    }
    Ok(identity(&info))
}

/// Create missing directories with mode 0700 on Unix or a protected, inheritable
/// private DACL on Windows. Leave permissions on existing directories untouched.
pub fn private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            Foundation::ERROR_ALREADY_EXISTS, Security::SECURITY_ATTRIBUTES,
            Storage::FileSystem::CreateDirectoryW,
        };

        if path.as_os_str().is_empty() {
            return Ok(());
        }
        let mut missing = Vec::new();
        for dir in path.ancestors() {
            if dir.as_os_str().is_empty() {
                break;
            }
            match fs::symlink_metadata(dir) {
                Ok(meta) if meta.is_dir() => break,
                Ok(meta) => {
                    if meta.is_symlink() {
                        match fs::metadata(dir) {
                            Ok(target) if target.is_dir() => break,
                            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                                return Err(error);
                            }
                            _ => {}
                        }
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "path exists and is not a directory",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => missing.push(dir),
                Err(error) => return Err(error),
            }
        }
        if missing.is_empty() {
            return Ok(());
        }

        let desc = SecurityDescriptor::new(true)?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: desc.as_ptr(),
            bInheritHandle: 0,
        };
        for dir in missing.into_iter().rev() {
            let wide: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: symlink_metadata rejected embedded NULs. The terminated
            // path, attributes and descriptor all outlive this synchronous call.
            if unsafe { CreateDirectoryW(wide.as_ptr(), &attrs) } == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32)
                    && fs::metadata(dir).is_ok_and(|meta| meta.is_dir())
                {
                    continue;
                }
                return Err(error);
            }
        }
        Ok(())
    }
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
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        };
        let dir = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = dir.metadata()?;
        if !meta.is_dir()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                && !is_transparent_reparse_tag(reparse_tag(&dir)?))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut name = path.as_os_str().to_os_string();
        name.push(".lock");
        let probe = private_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&name)?;
        checked_regular(probe, || File::options().read(true).write(true).open(&name))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_dacl_includes_the_user_once_and_only_directories_propagate_it() {
        let user = "S-1-5-21-1-2-3-1001";
        for (inherit, explicit, common) in [
            (
                false,
                "(A;;FA;;;S-1-5-21-1-2-3-1001)",
                "(A;;FA;;;OW)(A;;FA;;;SY)(A;;FA;;;BA)",
            ),
            (
                true,
                "(A;OICI;FA;;;S-1-5-21-1-2-3-1001)",
                "(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            ),
        ] {
            assert_eq!(
                private_sddl(user, inherit),
                format!("D:P{explicit}{common}")
            );
            for sid in ["S-1-5-18", "S-1-5-32-544"] {
                assert_eq!(private_sddl(sid, inherit), format!("D:P{common}"));
            }
        }
    }

    #[test]
    fn only_cloud_files_and_wof_are_transparent() {
        for variant in 0..=0xf {
            assert!(is_transparent_reparse_tag(0x9000_001A | (variant << 12)));
        }
        assert!(is_transparent_reparse_tag(0x8000_0017));
        for tag in [
            0xA000_000C, // SYMLINK
            0xA000_0003, // MOUNT_POINT
            0xA000_001D, // LX_SYMLINK
            0xA000_0019, // GLOBAL_REPARSE
            0x8000_001B, // APPEXECLINK
            0x8000_0023, // AF_UNIX
            0x8000_0024, // LX_FIFO
            0x8000_0015, // FILE_PLACEHOLDER
            0x8000_0013, // DEDUP
            0x9001_001A,
            0x9000_001B,
            0,
            u32::MAX,
        ] {
            assert!(!is_transparent_reparse_tag(tag), "{tag:#010x}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_restricts_only_new_directories() {
        struct Guard(std::path::PathBuf);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let parent =
            Guard(std::env::temp_dir().join(format!("cortana-mode-{}", std::process::id())));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        fs::create_dir(&parent.0).unwrap();
        fs::set_permissions(&parent.0, fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&parent.0).unwrap();
        assert_eq!(mode(&parent.0), 0o755);
        let child = parent.0.join("new");
        let nested = child.join("nested");
        private_dir(&nested).unwrap();
        assert_eq!(mode(&parent.0), 0o755);
        assert_eq!(mode(&child), 0o700);
        assert_eq!(mode(&nested), 0o700);
    }
}
