use std::{
    env, io,
    path::{Path, PathBuf},
};

use crate::PowerShellVersion;

pub(super) struct PowerShell {
    pub(super) name: &'static str,
    path: Option<PathBuf>,
}

impl PowerShell {
    pub(super) fn resolve(version: PowerShellVersion) -> Self {
        // Read the host's installation roots, never the command's cwd, PATH or shell.env.
        Self::select(version, |key, relative| {
            let root = PathBuf::from(env::var_os(key)?);
            let path = root.join(relative);
            cortana_platform::resolve_local_dir_no_network(path.parent()?).ok()?;
            path.is_file().then_some(path)
        })
    }

    fn select(version: PowerShellVersion, find: impl Fn(&str, &str) -> Option<PathBuf>) -> Self {
        if version != PowerShellVersion::Windows {
            let path = find("ProgramFiles", r"PowerShell\7\pwsh.exe").or_else(|| {
                find(
                    "LOCALAPPDATA",
                    r"Microsoft\WindowsApps\Microsoft.PowerShell_8wekyb3d8bbwe\pwsh.exe",
                )
            });
            if path.is_some() || version == PowerShellVersion::Seven {
                return Self {
                    name: "PowerShell 7",
                    path,
                };
            }
        }
        Self {
            name: "Windows PowerShell 5.1",
            path: find(
                "SystemRoot",
                r"System32\WindowsPowerShell\v1.0\powershell.exe",
            ),
        }
    }

    pub(super) fn executable(&self) -> io::Result<&Path> {
        self.path.as_deref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} was not found. Install it or change shell.powershell and restart the backend", self.name),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_prefers_seven_and_falls_back_only_if_missing() {
        let choose = |available: &[&str]| {
            PowerShell::select(PowerShellVersion::Auto, |root, relative| {
                available.contains(&root).then(|| PathBuf::from(relative))
            })
        };
        let msi = choose(&["ProgramFiles", "LOCALAPPDATA", "SystemRoot"]);
        assert_eq!(
            msi.executable().unwrap(),
            Path::new(r"PowerShell\7\pwsh.exe")
        );
        let store = choose(&["LOCALAPPDATA", "SystemRoot"]);
        assert_eq!(store.name, "PowerShell 7");
        assert!(
            store
                .executable()
                .unwrap()
                .ends_with(r"Microsoft.PowerShell_8wekyb3d8bbwe\pwsh.exe")
        );
        let system = choose(&["SystemRoot"]);
        assert_eq!(system.name, "Windows PowerShell 5.1");
        assert!(system.executable().unwrap().ends_with("powershell.exe"));
    }

    #[test]
    fn pinned_versions_never_switch_interpreters() {
        let seven = PowerShell::select(PowerShellVersion::Seven, |root, _| {
            assert_ne!(root, "SystemRoot");
            None
        });
        assert_eq!(
            seven.executable().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let system = PowerShell::select(PowerShellVersion::Windows, |root, relative| {
            assert_eq!(root, "SystemRoot");
            Some(relative.into())
        });
        assert_eq!(system.name, "Windows PowerShell 5.1");
    }
}
