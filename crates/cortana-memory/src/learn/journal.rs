use std::{
    io::{self, ErrorKind},
    path::Path,
};

use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};

use super::{INDEX, Snapshot, learn_path};
use crate::notes;

const LEARN_TX_DIR: &str = ".learn-tx";
const MANIFEST: &str = "manifest.json";

#[derive(Default, Deserialize, Serialize)]
struct Manifest {
    backups: Vec<String>,
    created: Vec<String>,
}

fn sync(dir: &Dir) -> io::Result<()> {
    // Windows cannot flush a directory handle. write_file already flushes the file.
    #[cfg(unix)]
    dir.try_clone()?.into_std_file().sync_all()?;
    #[cfg(windows)]
    let _ = dir;
    Ok(())
}

// Flush newly created parents as well as the final rename.
fn put(root: &Dir, name: &str, bytes: &[u8]) -> io::Result<()> {
    let path = Path::new(name);
    let (dir, file) = notes::location(root, path, true)?;
    notes::write_file(&dir, file, bytes)?;
    sync(&dir)?;
    for ancestor in path
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        sync(&notes::location(root, ancestor, false)?.0)?;
    }
    Ok(())
}

fn remove(root: &Dir, name: &str) -> io::Result<()> {
    let (dir, file) = notes::location(root, Path::new(name), false)?;
    dir.remove_file(file)?;
    sync(&dir)
}

fn prune(root: &Dir, name: &str) -> io::Result<()> {
    for path in Path::new(name)
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        let result = notes::location(root, path, false).and_then(|(dir, file)| {
            dir.remove_dir(file)?;
            sync(&dir)
        });
        match result {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => break,
            other => other?,
        }
    }
    Ok(())
}

// Removing the manifest is the commit point. Never discard a backup while
// recovery could still see the manifest, even after a second crash.
fn discard(root: &Dir, tx: Dir) -> io::Result<()> {
    tx.remove_file(MANIFEST)?;
    sync(&tx)?;
    drop(tx);
    root.remove_dir_all(LEARN_TX_DIR)?;
    sync(root)
}

pub(crate) fn recover_learn_tx(root: &Dir) -> io::Result<()> {
    let tx = match root.open_dir_nofollow(LEARN_TX_DIR) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let Some(file) = notes::optional_file(&tx, MANIFEST)? else {
        drop(tx);
        root.remove_dir_all(LEARN_TX_DIR)?;
        return sync(root);
    };
    let manifest: Manifest = serde_json::from_reader(file)?;
    for name in manifest.backups.iter().chain(&manifest.created) {
        if name != INDEX {
            learn_path(name, true, true)?;
        }
    }
    for name in &manifest.created {
        match remove(root, name) {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            other => other?,
        }
        prune(root, name)?;
    }
    for name in &manifest.backups {
        let backup = Path::new("old").join(name);
        let (dir, file) = notes::location(&tx, &backup, false)?;
        let text = notes::read_text(&dir, file)?;
        put(root, name, text.as_bytes())?;
    }
    discard(root, tx)
}

pub(super) fn commit(
    root: &Dir,
    base: &Snapshot,
    staged: &Snapshot,
    cancelled: impl Fn() -> bool,
) -> io::Result<()> {
    let changes = staged
        .keys()
        .filter(|p| p.as_str() != INDEX && base.get(*p) != staged.get(*p))
        .chain(base.keys().filter(|p| !staged.contains_key(*p)))
        .map(String::as_str)
        .chain((base.get(INDEX) != staged.get(INDEX)).then_some(INDEX))
        .collect::<Vec<_>>();
    if changes.is_empty() {
        return Ok(());
    }
    let check = || {
        if cancelled() {
            Err(io::Error::other("learning cancelled"))
        } else {
            Ok(())
        }
    };
    check()?;
    root.create_dir(LEARN_TX_DIR)?;
    let tx = root.open_dir_nofollow(LEARN_TX_DIR)?;
    let apply = || {
        let mut manifest = Manifest::default();
        for &name in &changes {
            if name != INDEX {
                learn_path(name, true, true)?;
            }
            let existing = notes::location(root, Path::new(name), false)
                .and_then(|(dir, file)| notes::read_text(&dir, file));
            match existing {
                Ok(text) if Some(&text) == base.get(name) => {
                    put(&tx, &format!("old/{name}"), text.as_bytes())?;
                    manifest.backups.push(name.to_owned());
                }
                Err(e) if e.kind() == ErrorKind::NotFound && !base.contains_key(name) => {
                    manifest.created.push(name.to_owned());
                }
                Err(e) => return Err(e),
                _ => return Err(io::Error::other("memory changed since the snapshot")),
            }
        }
        check()?;
        put(&tx, MANIFEST, &serde_json::to_vec(&manifest)?)?;
        sync(root)?;
        for &name in &changes {
            if let Some(text) = staged.get(name) {
                put(root, name, text.as_bytes())?;
            } else {
                remove(root, name)?;
                prune(root, name)?;
            }
        }
        check()
    };
    if let Err(error) = apply() {
        drop(tx);
        recover_learn_tx(root)?;
        return Err(error);
    }
    discard(root, tx)
}
