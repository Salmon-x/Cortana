//! Install the same offline CLI fixture on both platforms.
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn command(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) { "cli.cmd" } else { "cli" })
}

pub fn install(dir: &Path) {
    let path = command(dir);
    let script = include_str!("lark-cli.sh").replace("\r\n", "\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    #[cfg(windows)]
    {
        let sh = shell();
        fs::write(
            dir.join("cli.sh"),
            format!("export PATH=/usr/bin:$PATH\n{script}"),
        )
        .unwrap();
        fs::write(
            path,
            format!(
                "@echo off\r\n\"{}\" \"{}\" %*\r\n",
                sh.display(),
                dir.join("cli.sh").to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
    }
}

#[cfg(windows)]
pub fn shell() -> &'static Path {
    use std::{process::Command, sync::OnceLock};
    static SH: OnceLock<PathBuf> = OnceLock::new();
    SH.get_or_init(|| {
        let output = Command::new("git").arg("--exec-path").output().unwrap();
        let git = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
        let sh = git.ancestors().nth(3).unwrap().join("usr/bin/sh.exe");
        assert!(sh.is_file(), "Windows Lark tests need Git for Windows");
        sh
    })
}
