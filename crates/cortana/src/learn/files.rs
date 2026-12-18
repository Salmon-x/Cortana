use std::{
    fmt::Write as _,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use cortana_core::{BoxError, Tool, tool};
use serde::Deserialize;
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

use super::evidence::EvidenceLedger;
use crate::policy::{LocalPolicy, hidden_path, redact_secrets, same, under};

#[cfg(windows)]
use crate::policy::strip_root;

#[cfg(unix)]
fn strip_root<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    path.strip_prefix(root).ok()
}

// Keep Unix learning roots and the suffix below each root case-sensitive.
fn same_file_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    return same(a, b);
    #[cfg(unix)]
    return a == b;
}

fn resolve_local(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(windows)]
    {
        let resolved = cortana_platform::resolve_local_path_no_network(path)?;
        fs::symlink_metadata(&resolved)?;
        Ok(resolved)
    }
    #[cfg(unix)]
    {
        path.canonicalize()
    }
}

const MAX_FILE: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const MAX_OUTPUT: usize = 32_000;

fn broad(path: &Path, policy: &LocalPolicy) -> bool {
    #[cfg(windows)]
    if path.parent().is_none() || policy.paths.windows_grant_root(path) {
        return true;
    }
    [
        "/",
        "/Users",
        "/System",
        "/Library",
        "/etc",
        "/var",
        "/private",
        "/private/var",
        "/usr",
        "/bin",
        "/sbin",
        "/tmp",
        "/private/tmp",
        "/home",
    ]
    .iter()
    .any(|p| same(path, Path::new(p)))
        || policy.paths.home_roots().any(|p| same(path, p))
}

pub(super) fn workspace(policy: &LocalPolicy) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    #[cfg(unix)]
    let cwd = cwd.canonicalize().ok().filter(|p| p.is_dir())?;
    #[cfg(windows)]
    let cwd = cortana_platform::strip_verbatim_disk(
        &cortana_platform::resolve_local_dir_no_network(&cwd).ok()?,
    );
    (!hidden_path(&cwd) && !broad(&cwd, policy)).then_some(cwd)
}

fn mentioned(messages: &[String], raw: &str) -> bool {
    #[cfg(windows)]
    let normalized = raw
        .strip_prefix(r"\\?\")
        .unwrap_or(raw)
        .replace('\\', "/")
        .to_ascii_lowercase();
    #[cfg(windows)]
    let raw = normalized.as_str();
    let raw = raw.trim_end_matches('/');
    if raw.is_empty() {
        return false;
    }
    let boundary =
        |c: char| !c.is_ascii() || c.is_whitespace() || "'\"\x60<>()[]{},;:!?".contains(c);
    messages.iter().any(|text| {
        #[cfg(windows)]
        let text = text.replace('\\', "/").to_ascii_lowercase();
        text.match_indices(raw).any(|(pos, _)| {
            let suffix = text[pos + raw.len()..].trim_start_matches('/');
            let before = &text[..pos];
            #[cfg(windows)]
            let before = if raw.get(1..3) == Some(":/") {
                before.strip_suffix("//?/").unwrap_or(before)
            } else {
                before
            };
            before.chars().next_back().is_none_or(boundary)
                && (suffix.chars().next().is_none_or(boundary) || suffix == ".")
        })
    })
}

fn excluded(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(n) => n
            .to_str()
            .is_none_or(|s| s.starts_with('.') || matches!(s, "target" | "node_modules")),
        Component::ParentDir => true,
        _ => false,
    })
}

struct Root {
    display: PathBuf,
    canonical: PathBuf,
}

fn bind(
    raw: &str,
    messages: &[String],
    policy: &LocalPolicy,
    cwd: Option<&Path>,
    use_cwd: bool,
) -> Result<Root, &'static str> {
    let raw = raw.trim_end_matches(std::path::is_separator);
    #[cfg(windows)]
    if !Path::new(raw).is_absolute()
        && matches!(
            Path::new(raw).components().next(),
            Some(Component::Prefix(_) | Component::RootDir)
        )
    {
        return Err("invalid or broad root");
    }
    if raw.is_empty()
        || raw == "~"
        || raw == "$HOME"
        || hidden_path(Path::new(raw))
        || Path::new(raw)
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err("invalid or broad root");
    }
    let display = if raw.starts_with('~') || Path::new(raw).is_absolute() {
        cortana_files::expand(raw, policy.paths.home.as_deref()).map_err(|_| "invalid path")?
    } else {
        cwd.ok_or("no concrete workspace")?.join(raw)
    };
    if broad(&display, policy)
        || display
            .components()
            .any(|part| part == Component::ParentDir)
        || display
            .file_name()
            .is_none_or(|name| name.as_encoded_bytes().starts_with(b"."))
    {
        return Err("protected or broad root");
    }
    let display: PathBuf = display.components().collect();
    let grounded = mentioned(messages, &display.to_string_lossy())
        || policy
            .paths
            .home
            .as_deref()
            .and_then(|p| strip_root(&display, p))
            .is_some_and(|p| mentioned(messages, &format!("~/{}", p.display())))
        || cwd.and_then(|p| strip_root(&display, p)).is_some_and(|p| {
            !p.as_os_str().is_empty()
                && (mentioned(messages, &p.to_string_lossy())
                    || mentioned(messages, &format!("./{}", p.display())))
        });
    if !grounded && !(use_cwd && cwd.is_some_and(|p| under(&display, p))) {
        return Err("not requested in this turn");
    }
    let path = resolve_local(&display).map_err(|_| "path unavailable")?;
    if broad(&path, policy)
        || cwd.is_some_and(|p| under(&display, p) && !under(&path, p))
        || !fs::symlink_metadata(&display).is_ok_and(|m| m.is_file() || m.is_dir())
    {
        return Err("unsafe root or symlink");
    }
    policy.learn_read(&display, &path)?;
    Ok(Root {
        display,
        canonical: path,
    })
}

pub(super) struct Files {
    roots: Vec<Root>,
    policy: LocalPolicy,
    ledger: Arc<EvidenceLedger>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Query {
    path: Option<String>,
    root: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    pattern: Option<String>,
    max_results: Option<usize>,
    query: Option<String>,
    max_matches: Option<usize>,
}

impl Files {
    pub(super) fn new(
        policy: LocalPolicy,
        paths: &[String],
        messages: &[String],
        cwd: Option<&Path>,
        use_cwd: bool,
        ledger: Arc<EvidenceLedger>,
    ) -> Self {
        let mut roots: Vec<Root> = Vec::new();
        let default = use_cwd && paths.is_empty();
        for path in paths
            .iter()
            .map(String::as_str)
            .chain(default.then_some("."))
        {
            match bind(path, messages, &policy, cwd, use_cwd) {
                Ok(root)
                    if !roots
                        .iter()
                        .any(|r| same_file_path(&r.canonical, &root.canonical)) =>
                {
                    roots.push(root)
                }
                Ok(_) => (),
                Err(reason) => ledger.gap(&format!("{path} ({reason})")),
            }
        }
        Self {
            roots,
            policy,
            ledger,
        }
    }

    pub(super) fn display_roots(&self) -> Vec<PathBuf> {
        self.roots.iter().map(|root| root.display.clone()).collect()
    }

    pub(super) fn tools(self: Arc<Self>) -> Vec<Arc<dyn Tool>> {
        if self.roots.is_empty() {
            return Vec::new();
        }
        let root = json!({"type":"string"});
        let number = json!({"type":"integer","minimum":1});
        [
            ("learn_read", "List a directory or read numbered UTF-8 lines (1-based offset, limit up to 300). Only returned file lines may be cited.", json!({"type":"object","required":["path"],"properties":{"path":root,"offset":number,"limit":number}})),
            ("learn_find", "Find paths by optional substring or *.extension under approved roots. Results are leads only.", json!({"type":"object","properties":{"root":root,"pattern":root,"max_results":number}})),
            ("learn_grep", "Search UTF-8 files for literal text. Read matching files before citing.", json!({"type":"object","required":["query"],"properties":{"query":root,"root":root,"max_matches":number}})),
        ].into_iter().map(|(name, description, schema)| {
            let files = self.clone();
            tool(name, description, schema, move |_, args| {
                let files = files.clone();
                async move {
                    let query: Query = serde_json::from_value(args)?;
                    tokio::task::spawn_blocking(move || {
                        let result = files.execute(name, query);
                        if let Err(e) = &result {
                            files.ledger.gap(&format!("{name}: {e}"));
                        }
                        result.map(|s| redact_secrets(&s))
                    }).await?
                }
            })
        }).collect()
    }

    fn root_for<'a>(&self, input: &'a Path) -> Result<(&Root, &'a Path), BoxError> {
        self.roots
            .iter()
            .find_map(|root| {
                let relative = strip_root(input, &root.display)
                    .or_else(|| strip_root(input, &root.canonical))?;
                (!excluded(relative)).then_some((root, relative))
            })
            .ok_or_else(|| "excluded path or outside allowed roots".into())
    }

    fn checked(&self, input: &Path) -> Result<PathBuf, BoxError> {
        if hidden_path(input) {
            return Err("hidden characters in path".into());
        }
        let (root, relative) = self.root_for(input)?;
        let path = resolve_local(input)?;
        // Permit aliases of the approved root, never redirects below it.
        if !strip_root(&path, &root.canonical)
            .is_some_and(|suffix| same_file_path(suffix, relative))
        {
            return Err("symlink or path outside allowed roots".into());
        }
        self.policy.learn_read(input, &path)?;
        Ok(path)
    }

    fn resolve(&self, raw: &str) -> Result<PathBuf, BoxError> {
        let path = Path::new(raw);
        if path.is_absolute() {
            return self.checked(path);
        }
        let [root] = self.roots.as_slice() else {
            return Err("use an absolute path with multiple roots".into());
        };
        self.checked(&root.display.join(path))
    }

    fn text(&self, path: &Path) -> Result<String, BoxError> {
        let info = fs::symlink_metadata(path)?;
        #[cfg(unix)]
        if info.nlink() != 1 {
            return Err("not a small regular file".into());
        }
        if !info.is_file() || info.len() > MAX_FILE {
            return Err("not a small regular file".into());
        }
        let file = cortana_platform::read_regular(path)?;
        self.checked(path)?;
        #[cfg(unix)]
        let changed = {
            let opened = file.metadata()?;
            (opened.dev(), opened.ino()) != (info.dev(), info.ino())
        };
        #[cfg(windows)]
        let changed = cortana_platform::single_link_identity(&file)?
            != cortana_platform::single_link_identity(&cortana_platform::read_regular(path)?)?;
        if changed {
            return Err("file changed while opening".into());
        }
        let mut text = String::new();
        file.take(MAX_FILE + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_FILE || text.contains('\0') {
            return Err("binary or oversized file".into());
        }
        let safe = redact_secrets(&text);
        if safe.lines().count() != text.lines().count() {
            return Err("multiline credential omitted".into());
        }
        Ok(safe)
    }

    fn read(&self, path: &Path, query: Query) -> Result<String, BoxError> {
        let start = query.offset.unwrap_or(1).max(1);
        let limit = query.limit.unwrap_or(120).clamp(1, 300);
        let text = self.text(path)?;
        let (root, suffix) = self.root_for(path)?;
        let (display, relative) = if suffix.as_os_str().is_empty() {
            (
                root.display.clone(),
                path.file_name().map(Path::new).unwrap_or(path),
            )
        } else {
            (root.display.join(suffix), suffix)
        };
        let header = if self.roots.len() == 1 {
            relative
        } else {
            &display
        };
        let mut out = format!("{}\n", header.display());
        let mut count = 0;
        for line in text.lines().skip(start - 1).take(limit) {
            if out.len() + line.len() + 24 > MAX_OUTPUT {
                self.ledger.gap("file read reached output limit");
                break;
            }
            let _ = writeln!(out, "L{}: {line}", start + count);
            count += 1;
        }
        if count > 0 {
            self.ledger.file(
                path.display().to_string(),
                display.display().to_string(),
                relative.display().to_string(),
                start,
                start + count - 1,
            );
        }
        Ok(out)
    }

    fn execute(&self, name: &str, query: Query) -> Result<String, BoxError> {
        let listing = name == "learn_read";
        let mut pending = if listing {
            let raw = query.path.as_deref().ok_or("missing path")?;
            let path = self.resolve(raw).inspect_err(|_| {
                self.ledger
                    .gap(&format!("{raw} (unavailable or protected)"))
            })?;
            if !path.is_dir() {
                return self.read(&path, query);
            }
            vec![(path, 0)]
        } else if let Some(raw) = &query.root {
            vec![(self.resolve(raw)?, 0)]
        } else {
            self.roots
                .iter()
                .map(|r| (r.canonical.clone(), 0))
                .collect()
        };
        let grep = name == "learn_grep";
        let needle = query.query.as_deref().unwrap_or("");
        if grep && needle.is_empty() {
            return Err("missing search text".into());
        }
        let max = if listing {
            query.limit
        } else if grep {
            query.max_matches
        } else {
            query.max_results
        };
        let max = max.unwrap_or(80).clamp(1, 200);
        let pattern = query.pattern.as_deref().unwrap_or("").trim_matches('*');
        let mut skip = if listing {
            query.offset.unwrap_or(1).saturating_sub(1)
        } else {
            0
        };
        let mut hits = Vec::new();
        let mut remaining = MAX_ENTRIES;
        let mut bytes = 0;
        while let Some((path, depth)) = pending.pop() {
            if hits.len() >= max || bytes >= 8 * MAX_FILE {
                self.ledger.gap("discovery limit reached");
                break;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                self.ledger
                    .gap(&format!("{} (unavailable)", path.display()));
                continue;
            };
            if meta.is_symlink() || self.checked(&path).is_err() {
                self.ledger.gap(&format!(
                    "{} (protected, excluded or symlink)",
                    path.display()
                ));
                continue;
            }
            if meta.is_dir() && (!listing || depth == 0) {
                if depth >= 12 || remaining == 0 {
                    self.ledger.gap("directory depth or entry limit reached");
                    continue;
                }
                let mut children = Vec::new();
                for child in fs::read_dir(&path)?.take(remaining) {
                    remaining -= 1;
                    children.push((child?.path(), depth + 1));
                }
                children.sort_unstable_by(|a, b| b.cmp(a));
                pending.extend(children);
            }
            if grep && meta.is_file() {
                bytes += meta.len().min(MAX_FILE);
                let Ok(text) = self.text(&path) else {
                    self.ledger
                        .gap(&format!("{} (binary, large or unreadable)", path.display()));
                    continue;
                };
                for (i, line) in text
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| l.contains(needle))
                    .take(max - hits.len())
                {
                    hits.push(format!(
                        "{}:L{}: {}",
                        path.display(),
                        i + 1,
                        line.chars().take(320).collect::<String>()
                    ));
                }
            } else if !grep
                && (depth > 0 || meta.is_file())
                && path.to_string_lossy().contains(pattern)
            {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                hits.push(path.display().to_string());
            }
        }
        let mut result = hits.join("\n");
        if result.len() > MAX_OUTPUT || remaining == 0 {
            self.ledger.gap("discovery limit reached");
            result.truncate(result.floor_char_boundary(MAX_OUTPUT));
        }
        Ok(result)
    }
}

#[cfg(windows)]
#[test]
fn drive_aliases_share_a_learning_root_but_redirects_below_it_are_blocked() {
    use crate::test_support::{Temp, local_policy};
    let temp = Temp::new();
    let home = cortana_platform::strip_verbatim_disk(&temp.0.canonicalize().unwrap());
    let repo = home.join("Repo");
    let src = repo.join("src");
    fs::create_dir_all(&src).unwrap();
    let file = src.join("main.rs");
    fs::write(&file, "fn main() {}").unwrap();
    let canonical = repo.canonicalize().unwrap();
    let alias = repo.display().to_string().to_ascii_uppercase();
    let policy = local_policy(&home);
    assert!(bind(r"C:\", &[], &policy, Some(&repo), true).is_err());
    assert!(broad(&home.join("Documents"), &policy));
    let roots = [format!(r"{alias}\"), canonical.display().to_string()];
    for (raw, message) in [
        (&roots[0], canonical.display().to_string()),
        (&roots[1], repo.display().to_string()),
        (&roots[1], r"~\REPO".to_owned()),
        (&roots[1], "repo".to_owned()),
    ] {
        assert!(
            bind(
                raw,
                &[format!("learn {message}")],
                &policy,
                Some(&home),
                false
            )
            .is_ok(),
            "{raw} from {message}"
        );
    }
    let files = Files::new(
        policy,
        &roots,
        &[format!("learn {}", repo.display())],
        Some(&home),
        false,
        Arc::default(),
    );
    assert_eq!(files.roots.len(), 1);
    for path in [
        file.clone(),
        Path::new(&alias).join(r"SRC\MAIN.RS"),
        file.canonicalize().unwrap(),
    ] {
        assert!(same(&files.checked(&path).unwrap(), &file));
        let result = files
            .execute(
                "learn_read",
                Query {
                    path: Some(path.display().to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(result.contains("fn main()"));
    }
    let output = std::process::Command::new("cmd.exe")
        .current_dir(&repo)
        .args(["/d", "/c", "mklink", "/J", "alias", "src"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(files.checked(&repo.join(r"alias\main.rs")).is_err());
    assert!(files.checked(&repo.join("missing.rs")).is_err());
}
