use std::{
    fs,
    path::{Path, PathBuf},
};

/// Create a mount point without opening its target, even for a UNC fixture.
pub fn junction(dir: &Path, name: &str, target: &str) -> PathBuf {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
        System::{
            IO::DeviceIoControl, Ioctl::FSCTL_SET_REPARSE_POINT,
            SystemServices::IO_REPARSE_TAG_MOUNT_POINT,
        },
    };
    let path = dir.join(name);
    fs::create_dir(&path).unwrap();
    let file = fs::File::options()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .unwrap();
    let mut buf = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    let len = (target.encode_utf16().count() * 2) as u16;
    for word in [len + 12, 0, 0, len, len + 2, 0]
        .into_iter()
        .chain(target.encode_utf16())
        .chain([0, 0])
    {
        buf.extend_from_slice(&word.to_le_bytes());
    }
    let mut returned = 0;
    // SAFETY: the directory and complete input buffer live to synchronous completion.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            buf.as_ptr().cast(),
            buf.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    path
}
