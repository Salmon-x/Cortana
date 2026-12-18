use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};
#[cfg(unix)]
use std::{fs::Permissions, os::unix::fs::PermissionsExt};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cortana_core::{EntryKind, Image, LlmRequest, Message, RunContext, ToolError};
use sha2::{Digest, Sha256};

use crate::{FilesConfig, Kind, MAX_BYTES, Output, disk};

pub(super) const EVENT: &str = "file_image";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_FILES: usize = 100;

#[derive(Clone, Copy)]
pub(super) struct Format {
    mime_type: &'static str,
    extension: &'static str,
}

impl Format {
    pub(super) fn detect(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Self::parse("image/png"),
            [0xff, 0xd8, 0xff, ..] => Self::parse("image/jpeg"),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Self::parse("image/gif"),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Self::parse("image/webp"),
            _ => None,
        }
    }

    fn parse(mime_type: &str) -> Option<Self> {
        let (mime_type, extension) = match mime_type {
            "image/png" => ("image/png", "png"),
            "image/jpeg" => ("image/jpeg", "jpg"),
            "image/webp" => ("image/webp", "webp"),
            "image/gif" => ("image/gif", "gif"),
            _ => return None,
        };
        Some(Self {
            mime_type,
            extension,
        })
    }
}

pub(super) struct SavedImage {
    pub(super) file: String,
    pub(super) mime_type: &'static str,
    pub(super) sha256: String,
    pub(super) bytes: usize,
}

pub(super) fn read_file(
    config: &FilesConfig,
    display: &Path,
    mut file: File,
    size: u64,
    format: Format,
) -> Result<Output, ToolError> {
    let mime = format.mime_type;
    let caption = |size: u64, detail: &str| {
        Output::new(
            display,
            format!("[image {mime}, {} KB{detail}]", size.div_ceil(1_024)),
            "image",
        )
        .stat("bytes", size)
    };
    let too_large = " — too large to show; limit is 10 MiB";
    if size > MAX_BYTES as u64 {
        return Ok(caption(size, too_large));
    }
    if config.max_images == 0 {
        return Ok(caption(size, " — image attachments disabled"));
    }

    file.rewind()?;
    let mut bytes = Vec::with_capacity(size as usize);
    let read = file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)? as u64;
    if read > MAX_BYTES as u64 {
        return Ok(caption(read, too_large));
    }
    if read == 0 || Format::detect(&bytes).is_none_or(|current| current.mime_type != mime) {
        return Err("Image file changed while reading.".into());
    }
    let image = save(&config.images_dir, format, &bytes)?;
    let mut output = caption(read, &format!(", sha256 {}", &image.sha256[..12]));
    output.image = Some(image);
    Ok(output)
}

use cortana_platform::directory_lock_file as open_directory;

fn save(dir: &Path, format: Format, bytes: &[u8]) -> io::Result<SavedImage> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    cortana_platform::private_dir(dir)?;
    let directory = open_directory(dir)?;
    directory.lock()?;
    #[cfg(unix)]
    directory.set_permissions(Permissions::from_mode(0o700))?;
    let sha256: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let now = SystemTime::now();
    let millis = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let (file, path) = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let file = format!(
            "{millis:013}-{}-{seq:04}-{}.{}",
            std::process::id(),
            &sha256[..12],
            format.extension
        );
        let path = dir.join(&file);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => break (file, path),
            Err(error) => return Err(error),
            Ok(_) => (),
        }
    };
    disk::replace(&path, bytes, None, true)?;
    prune(dir, now);
    Ok(SavedImage {
        file,
        mime_type: format.mime_type,
        sha256,
        bytes: bytes.len(),
    })
}

fn prune(dir: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut remaining = Vec::new();
    for entry in entries.flatten() {
        if let Ok(metadata) = entry.metadata()
            && metadata.is_file()
            && let Ok(at) = metadata.modified()
        {
            let path = entry.path();
            if now.duration_since(at).is_ok_and(|age| age > MAX_AGE)
                && fs::remove_file(&path).is_ok()
            {
                continue;
            }
            remaining.push((at, path));
        }
    }
    remaining.sort_unstable();
    let mut excess = remaining.len().saturating_sub(MAX_FILES);
    for (_, path) in remaining {
        if excess == 0 {
            break;
        }
        if fs::remove_file(path).is_ok() {
            excess -= 1;
        }
    }
}

struct Candidate {
    target: Target,
    file: PathBuf,
    format: Format,
}

enum Target {
    Tool(usize),
    User(usize),
}

fn candidate(data: &serde_json::Value, target: Target) -> Option<Candidate> {
    let file = data["file"].as_str().filter(|file| safe_file_name(file))?;
    let format = Format::parse(data["mime_type"].as_str()?)?;
    Some(Candidate {
        target,
        file: file.into(),
        format,
    })
}

pub(super) async fn hydrate(config: &FilesConfig, run: &RunContext, request: &mut LlmRequest) {
    if config.max_images == 0 {
        return;
    }
    let mut messages = HashMap::<&str, Vec<usize>>::new();
    let mut approval_messages = HashMap::new();
    for (index, message) in request.messages.iter().enumerate() {
        match message {
            Message::Tool(result) => messages.entry(&result.call_id).or_default().push(index),
            Message::User(text) if text.starts_with("[Approval update: ") => {
                approval_messages.insert(text.as_str(), index);
            }
            _ => (),
        }
    }
    if messages.is_empty() && approval_messages.is_empty() {
        return;
    }
    let entries = match run.tape.entries().await {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(%error, "Could not read the tape for file images");
            return;
        }
    };
    let mut candidates = Vec::new();
    for entry in entries.iter().rev() {
        let data = match &entry.kind {
            EntryKind::Anchor { .. } => break,
            EntryKind::Event { name, data } if name == EVENT && data["approval_id"].is_null() => {
                data
            }
            EntryKind::Message(Message::User(text)) if entry.meta["source"] == "approval" => {
                if let Some(index) = approval_messages.remove(text.as_str()) {
                    if let Some(images) = entry.meta["file_images"]
                        .as_array()
                        .filter(|images| !images.is_empty())
                    {
                        candidates.extend(
                            images
                                .iter()
                                .rev()
                                .filter_map(|image| candidate(image, Target::User(index))),
                        );
                    } else if let Some(image) =
                        candidate(&entry.meta["file_image"], Target::User(index))
                    {
                        candidates.push(image);
                    }
                }
                continue;
            }
            EntryKind::Message(Message::Assistant(message)) => {
                // Events belong to the most recent use of this call ID in the current turn.
                for call in &message.tool_calls {
                    if let Some(indices) = messages.get_mut(call.id.as_str()) {
                        indices.pop();
                    }
                }
                continue;
            }
            _ => continue,
        };
        let Some(&msg_index) = data["call_id"]
            .as_str()
            .and_then(|id| messages.get(id)?.last())
        else {
            continue;
        };
        if !matches!(&request.messages[msg_index], Message::Tool(result)
            if result.name == Kind::Read.name() && !result.is_error)
        {
            continue;
        }
        if let Some(image) = candidate(data, Target::Tool(msg_index)) {
            candidates.push(image);
        }
    }
    drop(entries);
    if candidates.is_empty() {
        return;
    }
    let dir = config.images_dir.clone();
    let limit = config.max_images;
    match tokio::task::spawn_blocking(move || load(&dir, candidates, limit)).await {
        Ok(images) => {
            for (target, image) in images.into_iter().rev() {
                match target {
                    Target::Tool(index) => {
                        if let Message::Tool(result) = &mut request.messages[index] {
                            result.images.push(image);
                        }
                    }
                    Target::User(index) => {
                        request.user_images.entry(index).or_default().push(image)
                    }
                }
            }
        }
        Err(error) => tracing::debug!(%error, "Could not load file images"),
    }
}

fn safe_file_name(file: &str) -> bool {
    !file.contains(['/', '\\', '\0'])
        && !file.contains("..")
        && matches!(
            Path::new(file).components().next(),
            Some(Component::Normal(_))
        )
}

fn load(dir: &Path, candidates: Vec<Candidate>, limit: usize) -> Vec<(Target, Image)> {
    #[cfg(windows)]
    let directory = cortana_platform::directory_lock_file_readonly(dir);
    #[cfg(unix)]
    let directory = open_directory(dir);
    let Ok(_directory) = directory else {
        return Vec::new();
    };
    candidates
        .into_iter()
        .filter_map(|candidate| match read_cached(&dir.join(&candidate.file), candidate.format) {
            Ok(data) => Some((
                candidate.target,
                Image { mime_type: candidate.format.mime_type.into(), data },
            )),
            Err(error) => {
                tracing::debug!(file = ?candidate.file, %error, "Could not read a cached file image");
                None
            }
        })
        .take(limit)
        .collect()
}

fn read_cached(path: &Path, format: Format) -> io::Result<String> {
    let (file, metadata) = disk::open_regular(path)?;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a valid image of at most 10 MiB.",
        )
    };
    if !(1..=MAX_BYTES as u64).contains(&metadata.len()) {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES
        || Format::detect(&bytes).is_none_or(|found| found.mime_type != format.mime_type)
    {
        return Err(invalid());
    }
    Ok(STANDARD.encode(bytes))
}

#[cfg(windows)]
#[test]
fn load_from_readonly_cache_without_creating_a_lock() {
    let root = std::env::temp_dir().join(format!("cortana-images-ro-{}", std::process::id()));
    let dir = root.join("images");
    fs::create_dir_all(&dir).unwrap();
    let bytes = b"GIF89a_image";
    fs::write(dir.join("cached.gif"), bytes).unwrap();
    let load_one = || {
        load(
            &dir,
            vec![Candidate {
                file: "cached.gif".into(),
                format: Format::detect(bytes).unwrap(),
                target: Target::Tool(0),
            }],
            1,
        )
    };
    let lock = root.join("images.lock");
    fs::write(&lock, "").unwrap();
    let mut permissions = lock.metadata().unwrap().permissions();
    let original = permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&lock, permissions).unwrap();
    assert_eq!(load_one().len(), 1);
    fs::set_permissions(&lock, original).unwrap();
    fs::remove_file(&lock).unwrap();
    let output = std::process::Command::new(
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    )
    .env_remove("PSModulePath")
    .env("CACHE_ROOT", &root)
    .args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        r#"
            $ErrorActionPreference = 'Stop'
            $acl = Get-Acl -LiteralPath $env:CACHE_ROOT
            $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
                [Security.Principal.WindowsIdentity]::GetCurrent().User, 'CreateFiles', 'Deny'))
            Set-Acl -LiteralPath $env:CACHE_ROOT -AclObject $acl"#,
    ])
    .output()
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(load_one().len(), 1);
    assert!(!lock.exists());
    fs::remove_dir_all(root).unwrap();
}
