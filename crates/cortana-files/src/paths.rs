use std::{
    borrow::Cow,
    fs, io,
    path::{Component, Path, PathBuf},
};

use cortana_core::ToolError;

/// Expand the owner’s home shorthand and validate the resulting absolute path.
pub fn expand(path: &str, home: Option<&Path>) -> Result<PathBuf, ToolError> {
    if path.is_empty() || path.contains('\0') {
        return Err("path must be nonempty and cannot contain NUL bytes.".into());
    }
    let path = if let Some(suffix) = path.strip_prefix('~') {
        let relative = suffix
            .strip_prefix(std::path::is_separator)
            .or_else(|| suffix.is_empty().then_some(""))
            .ok_or("Expected ~ or a path below ~/")?;
        if relative.starts_with(['/', '\\'])
            || Path::new(relative).is_absolute()
            || matches!(
                Path::new(relative).components().next(),
                Some(std::path::Component::Prefix(_))
            )
        {
            return Err("Expected a relative path after ~/".into());
        }
        let home = home
            .filter(|home| home.is_absolute())
            .ok_or("Cannot expand ~ because HOME is unavailable.")?;
        home.join(relative)
    } else {
        PathBuf::from(path)
    };
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err("Expected an absolute path or a path starting with ~/.".into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        // Never open device names, network shares or alternate data streams as ordinary files.
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || path.components().any(|part| matches!(part, Component::Normal(name) if {
                let name = name.to_string_lossy();
                let base = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
                name.contains(':') || name.ends_with([' ', '.']) || matches!(base.as_str(), "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$")
                    || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.as_bytes()[3].is_ascii_digit())
            })) {
            return Err("Expected a local drive path to an ordinary Windows file.".into());
        }
    }
    Ok(path)
}

fn push_component(path: &mut PathBuf, component: Component<'_>) {
    match component {
        Component::ParentDir => {
            path.pop();
        }
        Component::CurDir => (),
        component => path.push(component.as_os_str()),
    }
}

/// Resolve symbolic links, including those in ancestors of a missing target.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut base = path;
    let mut missing = Vec::new();
    loop {
        match base.canonicalize() {
            Ok(mut resolved) => {
                // Windows can report PathNotFound for a child of a regular file.
                #[cfg(windows)]
                if !missing.is_empty() && !resolved.is_dir() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
                for &component in missing.iter().rev() {
                    push_component(&mut resolved, component);
                }
                // A .. in the missing suffix can expose an existing link after normalization.
                if missing.contains(&Component::ParentDir) {
                    return resolve(&resolved);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::symlink_metadata(base) {
                    // A dangling link is an existing entry. Never treat it as a new file.
                    Ok(_) => return Err(error),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                }
                let parent = base.parent().ok_or(error)?;
                missing.push(base.components().next_back().expect("path has a parent"));
                base = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn shown(path: &Path) -> Cow<'_, str> {
    let Some(text) = path.to_str() else {
        return format!("{path:?}").into();
    };
    if text
        .chars()
        .any(|ch| !matches!(ch, '\'' | '"' | '\\') && ch.escape_debug().next() != Some(ch))
    {
        format!("{path:?}").into()
    } else {
        Cow::Borrowed(text)
    }
}

#[test]
fn home_expansion_never_replaces_the_base() {
    let home = std::env::temp_dir();
    let parse = |raw: &str| expand(raw, Some(&home)).ok();
    assert_eq!(parse("~"), Some(home.clone()));
    assert_eq!(parse("~/notes"), Some(home.join("notes")));
    for bad in ["~//etc/passwd", r"~/\Windows"] {
        assert!(parse(bad).is_none(), "{bad}");
    }
    #[cfg(windows)]
    {
        assert_eq!(parse(r"~\notes"), Some(home.join("notes")));
        for bad in [
            r"~\\Windows\System32",
            r"~\D:\secret.txt",
            r"~/D:\secret.txt",
            r"~\C:foo",
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }
}
