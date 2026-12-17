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
    #[cfg(windows)]
    let expanded = path.strip_prefix(r"~\").map(|part| format!("~/{part}"));
    #[cfg(windows)]
    let path = expanded.as_deref().unwrap_or(path);
    let path = if let Some(suffix) = path.strip_prefix('~') {
        if !suffix.is_empty() && !suffix.starts_with('/') {
            return Err("Only ~ and ~/ can be expanded in a file path.".into());
        }
        let home = home
            .filter(|home| home.is_absolute())
            .ok_or("Cannot expand ~ because HOME is unavailable.")?;
        home.join(suffix.trim_start_matches('/'))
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
