use std::{
    fmt::Write as _,
    io::{self, BufRead, Read, Write as _},
    path::{Component, Path},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use cap_fs_ext::{
    DirEntryExt, DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt, OpenOptionsSyncExt,
};
use cap_std::fs::{Dir, File, Metadata, OpenOptions};
use cortana_core::{Tool, tool};
use serde::Deserialize;
use serde_json::json;

use crate::{
    INDEX, INDEX_BYTES, INDEX_LINES, KNOWLEDGE_PREFIX, Memory, PROCEDURES_PREFIX, ROOT, SHORT_TERM,
    SKILLS_PREFIX, learn,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteScope {
    ReadOnly,
    ShortTerm,
    LongTerm,
}

impl Memory {
    /// Expose `memory` for viewing notes and writing to `/memories/SHORT-TERM.md`.
    pub fn tool(&self) -> Arc<dyn Tool> {
        self.note_tool(WriteScope::ShortTerm)
    }

    /// Expose `memory` with only the `view` command.
    pub fn read_only_tool(&self) -> Arc<dyn Tool> {
        self.note_tool(WriteScope::ReadOnly)
    }

    pub(super) fn dream_tool(&self) -> Arc<dyn Tool> {
        self.note_tool(WriteScope::LongTerm)
    }

    fn note_tool(&self, scope: WriteScope) -> Arc<dyn Tool> {
        let memory = self.clone();
        tool(
            "memory",
            match scope {
                WriteScope::ReadOnly => {
                    "View notes or directories under /memories. Use view to open linked pages."
                }
                WriteScope::ShortTerm => {
                    "View short-term and long-term notes under /memories (use `view` to open pages linked from MEMORY.md or inspect directories). In conversation mode, record [skill-candidate] lessons, [procedure-candidate] drafts and owner process corrections in SHORT-TERM.md. Outside sleep, write only to /memories/SHORT-TERM.md. Keep entries brief, selective, and labeled by entity/topic (preferences, people, project decisions/why, reusable tool tips, open items). For a procedure draft, include trigger, entity/task/tool keywords, steps and tool priority, verification, failure fallback, and things not to do. Prefer insert or str_replace when updating SHORT-TERM.md to preserve additions from other topics, and use create only when it does not exist."
                }
                WriteScope::LongTerm => {
                    "View notes and edit long-term notes under /memories. During dreaming, organize verified fixed procedures into procedures/<slug>.md when warranted, and do not edit /memories/SHORT-TERM.md. Store general skills in skills/<slug>.md. Preserve knowledge/ and the controlled learning index verbatim. Use str_replace or insert for targeted edits, rename to reorganize pages cleanly, or create to add a file or rewrite a cluttered page cleanly."
                }
            },
            note_schema(scope == WriteScope::ReadOnly),
            move |_, args| {
                let memory = memory.clone();
                async move {
                    let command: Command = serde_json::from_value(args)?;
                    Ok(memory
                        .access(move |dir| command.execute(dir, scope))
                        .await?)
                }
            },
        )
    }

    /// Expose `memory_search` for finding notes by their contents.
    pub fn search_tool(&self) -> Arc<dyn Tool> {
        let memory = self.clone();
        tool(
            "memory_search",
            "Search memory notes by path and body for files containing all query terms, ignoring case. Split terms on whitespace and common list punctuation. Prefer 1-3 distinct keywords (names, aliases, project slugs, tool names, CLI names, MCP names, or error terms) rather than full sentences. Filter by all, procedures, skills (including legacy tools/), short_term, or knowledge. If no exact hit, multi-term queries can return partial procedure and skill matches. Returns prioritized paths and up to three matching lines per note.",
            search_schema(),
            move |_, args| {
                let memory = memory.clone();
                async move {
                    let search: Search = serde_json::from_value(args)?;
                    Ok(memory.access(move |dir| search.execute(dir)).await?)
                }
            },
        )
    }
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SearchCategory {
    #[default]
    All,
    Procedures,
    Skills,
    ShortTerm,
    Knowledge,
}

#[derive(Deserialize)]
pub(super) struct Search {
    query: String,
    limit: Option<usize>,
    #[serde(default)]
    category: SearchCategory,
}

impl Search {
    fn execute(self, root: &Dir) -> io::Result<String> {
        self.matches(
            inventory(root, usize::MAX)?
                .into_iter()
                .filter(|note| !note.is_dir)
                .map(|note| {
                    let (dir, file) = location(root, Path::new(&note.path), false)?;
                    let text = match read_text(&dir, file) {
                        Ok(text) => text,
                        Err(error) if error.kind() == io::ErrorKind::InvalidData => String::new(),
                        Err(error) => return Err(error),
                    };
                    Ok((note.path, text))
                }),
        )
    }

    pub(super) fn matches<P: AsRef<str>, T: AsRef<str>>(
        self,
        notes: impl Iterator<Item = io::Result<(P, T)>>,
    ) -> io::Result<String> {
        const NO_MATCHES: &str = "No matching memory notes.";
        let terms = split_terms(&self.query);
        let limit = self.limit.unwrap_or(10);
        if terms.is_empty() || limit == 0 {
            return Ok(NO_MATCHES.into());
        }

        let mut candidates = Vec::new();
        for item in notes {
            let (path, text) = item?;
            let path = path.as_ref().to_owned();
            if !self.category.includes(&path) {
                continue;
            }
            let text = text.as_ref().to_owned();
            candidates.push(Candidate::new(path, text, &terms));
        }

        let mut exact: Vec<_> = candidates
            .iter()
            .filter(|candidate| candidate.matched_terms == terms.len())
            .cloned()
            .collect();
        if !exact.is_empty() {
            exact.sort_by(Candidate::sort_exact);
            return Ok(render_candidates(&exact, &terms, limit, ""));
        }

        if terms.len() < 2 {
            return Ok(NO_MATCHES.into());
        }
        let minimum_terms = match self.category {
            SearchCategory::Procedures | SearchCategory::Skills => 1,
            SearchCategory::All => 2,
            _ => return Ok(NO_MATCHES.into()),
        };
        let mut closest: Vec<_> = candidates
            .into_iter()
            .filter(|candidate| {
                candidate.matched_terms >= minimum_terms
                    && (candidate.path.starts_with(PROCEDURES_PREFIX)
                        || is_skill_path(&candidate.path))
            })
            .collect();
        if closest.is_empty() {
            return Ok(NO_MATCHES.into());
        }
        closest.sort_by(Candidate::sort_closest);
        Ok(render_candidates(
            &closest,
            &terms,
            limit,
            match self.category {
                SearchCategory::Skills => "[No exact all-term match; closest skill matches:]\n",
                SearchCategory::All
                    if closest
                        .iter()
                        .any(|candidate| is_skill_path(&candidate.path)) =>
                {
                    "[No exact all-term match; closest procedure and skill matches:]\n"
                }
                _ => "[No exact all-term match; closest procedural matches:]\n",
            },
        ))
    }
}

fn split_terms(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|character: char| {
            character.is_whitespace() || matches!(character, ',' | '，' | '、' | ';' | '；')
        })
        .filter(|term| !term.is_empty())
        .map(str::to_owned)
        .collect()
}

impl SearchCategory {
    fn includes(self, path: &str) -> bool {
        match self {
            Self::All => true,
            Self::Procedures => path.starts_with(PROCEDURES_PREFIX),
            Self::Skills => is_skill_path(path),
            Self::ShortTerm => path == SHORT_TERM,
            Self::Knowledge => path.starts_with(KNOWLEDGE_PREFIX),
        }
    }
}

#[derive(Clone)]
struct Candidate {
    path: String,
    text: String,
    tier: u8,
    matched_terms: usize,
    score: i32,
}

impl Candidate {
    fn new(path: String, text: String, terms: &[String]) -> Self {
        let lowercase_path = path.to_lowercase();
        let lines = text
            .lines()
            .map(|line| (line, line.to_lowercase()))
            .collect::<Vec<_>>();
        let mut matched_terms = 0;
        let mut score = 0;
        for term in terms {
            let path_hit = lowercase_path.contains(term);
            let body_hit = lines.iter().any(|(_, line)| line.contains(term));
            if path_hit || body_hit {
                matched_terms += 1;
            }
            if path_hit {
                score += 4;
            }
            for (_, line) in lines.iter().filter(|(_, line)| line.contains(term)) {
                score += if structural_line(line) { 3 } else { 1 };
            }
        }
        for (_, line) in &lines {
            let line_terms = terms.iter().filter(|term| line.contains(*term)).count();
            if line_terms > 1 {
                score += 2;
            }
        }
        let tier = search_tier(&path);
        Self {
            path,
            text,
            tier,
            matched_terms,
            score,
        }
    }

    fn sort_exact(left: &Self, right: &Self) -> std::cmp::Ordering {
        left.tier
            .cmp(&right.tier)
            .then_with(|| right.score.cmp(&left.score))
            .then_with(|| left.path.cmp(&right.path))
    }

    fn sort_closest(left: &Self, right: &Self) -> std::cmp::Ordering {
        left.tier
            .cmp(&right.tier)
            .then_with(|| right.matched_terms.cmp(&left.matched_terms))
            .then_with(|| right.score.cmp(&left.score))
            .then_with(|| left.path.cmp(&right.path))
    }
}

pub(super) fn is_skill_path(path: &str) -> bool {
    path.starts_with(SKILLS_PREFIX) || path.starts_with("tools/")
}

fn search_tier(path: &str) -> u8 {
    match path {
        "procedures/INDEX.md" | "skills/INDEX.md" | "tools/INDEX.md" => 2,
        _ if path.starts_with(PROCEDURES_PREFIX) => 0,
        _ if is_skill_path(path) => 1,
        INDEX => 4,
        _ if path.starts_with(KNOWLEDGE_PREFIX) => 5,
        _ => 3,
    }
}

fn structural_line(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('#')
        || [
            "trigger",
            "触发条件",
            "keywords",
            "关键词",
            "entities",
            "实体",
            "task",
            "任务",
            "goal",
            "目标",
            "steps",
            "步骤",
            "tools",
            "工具",
            "tool priority",
            "工具优先级",
            "verification",
            "验证",
            "fallback",
            "失败兜底",
            "do not",
            "禁止事项",
            "applicability",
            "适用场景",
            "when to use",
            "prerequisites",
            "前提条件",
            "core method",
            "核心方法",
            "method",
            "方法",
            "commands",
            "pitfalls",
            "workarounds",
            "坑点",
            "常见坑",
            "规避",
            "provenance",
            "出处",
        ]
        .iter()
        .any(|field| line.contains(field))
}

fn render_candidates(
    candidates: &[Candidate],
    terms: &[String],
    limit: usize,
    prefix: &str,
) -> String {
    let mut output = String::from(prefix);
    for candidate in candidates.iter().take(limit) {
        let _ = writeln!(output, "{ROOT}/{}", candidate.path);
        let lines = candidate.text.lines().enumerate().filter(|(_, line)| {
            let lowercase = line.to_lowercase();
            terms.iter().any(|term| lowercase.contains(term))
        });
        let mut emitted = 0;
        for (line_number, line) in lines {
            if emitted == 3 {
                break;
            }
            let _ = writeln!(output, "  {}\t{line}", line_number + 1);
            emitted += 1;
        }
        if emitted == 0
            && let Some((line_number, line)) = candidate
                .text
                .lines()
                .enumerate()
                .find(|(_, line)| !line.trim().is_empty())
        {
            let _ = writeln!(output, "  {}\t{line}", line_number + 1);
        }
    }
    output
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub(super) enum Command {
    View {
        path: String,
        view_range: Option<[i64; 2]>,
    },
    Create {
        path: String,
        file_text: String,
    },
    StrReplace {
        path: String,
        old_str: String,
        new_str: String,
    },
    Insert {
        path: String,
        insert_line: usize,
        insert_text: String,
    },
    Delete {
        path: String,
    },
    Rename {
        old_path: String,
        new_path: String,
    },
}

impl Command {
    pub(super) fn write_paths(&self) -> impl Iterator<Item = &str> {
        match self {
            Self::View { .. } => [None, None],
            Self::Create { path, .. }
            | Self::StrReplace { path, .. }
            | Self::Insert { path, .. }
            | Self::Delete { path } => [Some(path.as_str()), None],
            Self::Rename { old_path, new_path } => {
                [Some(old_path.as_str()), Some(new_path.as_str())]
            }
        }
        .into_iter()
        .flatten()
    }

    fn execute(self, root: &Dir, scope: WriteScope) -> io::Result<String> {
        match scope {
            WriteScope::ReadOnly if !matches!(self, Self::View { .. }) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Memory access is read-only.",
                ));
            }
            WriteScope::ReadOnly => (),
            WriteScope::ShortTerm => {
                for path in self.write_paths() {
                    if safe_path(path)? != Path::new(SHORT_TERM) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "Outside sleep, write only to /memories/SHORT-TERM.md.",
                        ));
                    }
                }
            }
            WriteScope::LongTerm => {
                for path in self.write_paths() {
                    let name = safe_path(path)?;
                    // Case-insensitive filesystems can resolve aliases of reserved notes.
                    let top = name
                        .iter()
                        .next()
                        .and_then(|part| part.to_str())
                        .unwrap_or("");
                    if top.eq_ignore_ascii_case("knowledge") {
                        return Err(io::Error::other(
                            "preserve learned knowledge pages during sleep",
                        ));
                    }
                    if [INDEX, SHORT_TERM].iter().any(|reserved| {
                        top.eq_ignore_ascii_case(reserved) && name != Path::new(reserved)
                    }) {
                        return Err(io::Error::other("use the exact reserved memory file path"));
                    }
                    if name == Path::new(INDEX)
                        && matches!(self, Self::Rename { .. } | Self::Delete { .. })
                    {
                        check_index(&optional_text(root, INDEX)?.unwrap_or_default(), "")?;
                    }
                    if name == Path::new(SHORT_TERM) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "During sleep, do not edit /memories/SHORT-TERM.md; it is cleared automatically after consolidation.",
                        ));
                    }
                }
            }
        }
        match self {
            Self::View { path, view_range } => view(root, &path, view_range),
            Self::Create { path, file_text } => {
                let (dir, file) = location(root, safe_path(&path)?, true)?;
                if safe_path(&path)? == Path::new(INDEX) {
                    check_index(&optional_text(root, INDEX)?.unwrap_or_default(), &file_text)?;
                }
                write_file(&dir, file, file_text.as_bytes())?;
                Ok(format!("Wrote {path}"))
            }
            Self::StrReplace {
                path,
                old_str,
                new_str,
            } => edit(root, &path, |text| replace(&text, &old_str, &new_str)),
            Self::Insert {
                path,
                insert_line,
                insert_text,
            } => edit(root, &path, |text| insert(text, insert_line, &insert_text)),
            Self::Delete { path } => {
                let (dir, file) = location(root, safe_path(&path)?, false)?;
                if metadata(&dir, file)?.is_dir() {
                    if scope == WriteScope::ShortTerm {
                        return Err(io::Error::other("expected a memory file"));
                    }
                    dir.remove_dir_all(file)?;
                } else {
                    dir.remove_file(file)?;
                }
                Ok(format!("Deleted {path}"))
            }
            Self::Rename { old_path, new_path } => {
                let (source, old) = location(root, safe_path(&old_path)?, false)?;
                metadata(&source, old)?;
                let (dest, new) = location(root, safe_path(&new_path)?, true)?;
                match dest.symlink_metadata(new) {
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "rename destination already exists",
                        ));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                }
                if safe_path(&new_path)? == Path::new(INDEX) {
                    check_index("", &read_text(&source, old)?)?;
                }
                source.rename(old, &dest, new)?;
                Ok(format!("Renamed {old_path} to {new_path}"))
            }
        }
    }
}

pub(super) fn safe_path(path: &str) -> io::Result<&Path> {
    if path == ROOT {
        return Ok(Path::new(""));
    }
    let relative = path.strip_prefix("/memories/").unwrap_or(path);
    if relative.split('/').any(|part| {
        part.is_empty()
            || part.starts_with('.')
            || part.contains(['\\', '\0'])
            || (cfg!(windows) && part.contains(':'))
            || !matches!(
                Path::new(part).components().next(),
                Some(Component::Normal(_))
            )
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid memory path",
        ));
    }
    Ok(Path::new(relative))
}

pub(super) fn location<'a>(
    root: &Dir,
    relative: &'a Path,
    create: bool,
) -> io::Result<(Dir, &'a Path)> {
    let name = relative
        .file_name()
        .ok_or_else(|| io::Error::other("operation requires a path below /memories"))?;
    let mut dir = root.try_clone()?;
    for part in relative
        .parent()
        .expect("a file path has a parent")
        .components()
    {
        let part = part.as_os_str();
        dir = match dir.open_dir_nofollow(part) {
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                match dir.create_dir(part) {
                    Ok(()) => (),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
                dir.open_dir_nofollow(part)?
            }
            result => result?,
        };
    }
    Ok((dir, Path::new(name)))
}

fn metadata(dir: &Dir, file: &Path) -> io::Result<Metadata> {
    let info = dir.symlink_metadata(file)?;
    if info.is_file() || info.is_dir() {
        Ok(info)
    } else {
        Err(io::Error::other(
            "memory paths must name regular files or directories",
        ))
    }
}

pub(super) fn open_file(dir: &Dir, file: &Path) -> io::Result<File> {
    if !metadata(dir, file)?.is_file() {
        return Err(io::Error::other("expected a memory file"));
    }
    let file = dir.open_with(
        file,
        OpenOptions::new()
            .read(true)
            .follow(FollowSymlinks::No)
            .nonblock(true),
    )?;
    let info = file.metadata()?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(io::Error::other(
            "memory files must be regular files without hard links",
        ));
    }
    Ok(file)
}

pub(super) fn optional_file(dir: &Dir, file: &str) -> io::Result<Option<File>> {
    match open_file(dir, Path::new(file)) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn read_text(dir: &Dir, file: &Path) -> io::Result<String> {
    let mut text = String::new();
    open_file(dir, file)?.read_to_string(&mut text)?;
    Ok(text)
}

pub(super) fn optional_text(dir: &Dir, file: &str) -> io::Result<Option<String>> {
    let Some(mut file) = optional_file(dir, file)? else {
        return Ok(None);
    };
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(Some(text))
}

pub(super) fn write_file(dir: &Dir, name: &Path, bytes: &[u8]) -> io::Result<()> {
    match metadata(dir, name) {
        Ok(info) if !info.is_file() => return Err(io::Error::other("expected a memory file")),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => (),
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = format!(".write-{}-{id}", std::process::id());
        match dir.open_with(&temp, OpenOptions::new().write(true).create_new(true)) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        dir.rename(&temp, dir, name)
    })();
    if result.is_err() {
        let _ = dir.remove_file(&temp);
    }
    result
}

fn view(root: &Dir, input: &str, range: Option<[i64; 2]>) -> io::Result<String> {
    let path = safe_path(input)?;
    if path.as_os_str().is_empty() {
        return Ok(tree(ROOT, &inventory(root, 2)?));
    }
    let (dir, file) = location(root, path, false)?;
    if metadata(&dir, file)?.is_dir() {
        let dir = dir.open_dir_nofollow(file)?;
        return Ok(tree(input, &inventory(&dir, 2)?));
    }
    let reader = io::BufReader::new(open_file(&dir, file)?);
    numbered(reader, range)
}

pub(super) fn numbered(reader: impl BufRead, range: Option<[i64; 2]>) -> io::Result<String> {
    let [start, end] = range.unwrap_or([1, -1]);
    if start < 1 || (end != -1 && end < start) {
        return Err(io::Error::other(
            "view_range requires 1 <= start <= end, or end = -1",
        ));
    }
    let mut output = String::new();
    for (i, line) in reader.lines().enumerate() {
        let number = i as i64 + 1;
        let line = line?;
        if number >= start {
            let _ = writeln!(output, "{number}\t{line}");
        }
        if number == end {
            break;
        }
    }
    Ok(output)
}

fn check_index(old: &str, new: &str) -> io::Result<()> {
    learn::protect_index(old, new)?;
    let lines = new.lines().count();
    if (lines > INDEX_LINES && lines >= old.lines().count())
        || (new.len() > INDEX_BYTES && new.len() >= old.len())
    {
        return Err(io::Error::other(format!(
            "MEMORY.md would have {lines}/{INDEX_LINES} lines and {}/{INDEX_BYTES} bytes. Move details to linked pages or category indexes. Each over-budget dimension must strictly decrease.",
            new.len()
        )));
    }
    Ok(())
}

fn edit(
    root: &Dir,
    path: &str,
    change: impl FnOnce(String) -> io::Result<String>,
) -> io::Result<String> {
    let (dir, file) = location(root, safe_path(path)?, false)?;
    let text = change(read_text(&dir, file)?)?;
    if safe_path(path)? == Path::new(INDEX) {
        check_index(&optional_text(root, INDEX)?.unwrap_or_default(), &text)?;
    }
    write_file(&dir, file, text.as_bytes())?;
    Ok(format!("Updated {path}"))
}

pub(super) fn insert(mut text: String, line: usize, addition: &str) -> io::Result<String> {
    let mut lines = text.split_inclusive('\n');
    let offset: usize = lines.by_ref().take(line).map(str::len).sum();
    if offset == text.len() && line > text.lines().count() {
        return Err(io::Error::other("insert_line is past the end of the file"));
    }
    if addition.is_empty() {
        return Ok(text);
    }
    let needs_separator = offset > 0 && !text[..offset].ends_with('\n');
    let ends_with_newline =
        !addition.ends_with('\n') && (offset < text.len() || text.ends_with('\n'));
    let separator = if needs_separator { "\n" } else { "" };
    let ending = if ends_with_newline { "\n" } else { "" };
    text.insert_str(offset, &format!("{separator}{addition}{ending}"));
    Ok(text)
}

pub(super) struct Note {
    pub path: String,
    pub bytes: u64,
    pub is_dir: bool,
}

pub(super) fn inventory(root: &Dir, depth: usize) -> io::Result<Vec<Note>> {
    fn walk(dir: &Dir, prefix: &str, depth: usize, notes: &mut Vec<Note>) -> io::Result<()> {
        if depth == 0 {
            return Ok(());
        }
        let mut entries = dir.entries()?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if safe_path(&name).is_err() {
                continue;
            }
            let info = entry.full_metadata()?;
            let path = format!("{prefix}{name}");
            if !(info.is_dir() || info.is_file() && info.nlink() == 1) {
                continue;
            }
            notes.push(Note {
                path: path.clone(),
                bytes: info.len(),
                is_dir: info.is_dir(),
            });
            if info.is_dir() && depth > 1 {
                walk(
                    &dir.open_dir_nofollow(&name)?,
                    &format!("{path}/"),
                    depth - 1,
                    notes,
                )?;
            }
        }
        Ok(())
    }
    let mut notes = Vec::new();
    walk(root, "", depth, &mut notes)?;
    Ok(notes)
}

pub(super) fn tree(root: &str, notes: &[Note]) -> String {
    let mut output = format!("{root}\n");
    for note in notes {
        let name = note.path.rsplit('/').next().expect("nonempty note path");
        let indent = (note.path.matches('/').count() + 1) * 2;
        let slash = if note.is_dir { "/" } else { "" };
        let _ = writeln!(output, "{:indent$}{name}{slash} ({} bytes)", "", note.bytes);
    }
    output
}

pub(super) fn replace(text: &str, old_str: &str, new_str: &str) -> io::Result<String> {
    let count = if old_str.is_empty() {
        text.chars().count() + 1
    } else {
        text.as_bytes()
            .windows(old_str.len())
            .filter(|part| *part == old_str.as_bytes())
            .count()
    };
    if count != 1 {
        return Err(io::Error::other(format!(
            "old_str matched {count} times; expected exactly one match"
        )));
    }
    Ok(text.replacen(old_str, new_str, 1))
}

pub(super) fn note_schema(read_only: bool) -> serde_json::Value {
    if read_only {
        json!({
            "type": "object", "required": ["command", "path"], "properties": {
                "command": {"enum": ["view"]},
                "path": {"type": "string"},
                "view_range": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2,
                    "description": "Inclusive first and last line (1-based), or -1 for the last line"}
            }
        })
    } else {
        json!({
            "type": "object",
            "required": ["command"],
            "properties": {
                "command": {"enum": ["view", "create", "str_replace", "insert", "delete", "rename"]},
                "path": {"type": "string", "description": "Path for all commands except rename"},
                "view_range": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2,
                    "description": "Inclusive first and last line (1-based), or -1 for the last line"},
                "file_text": {"type": "string", "description": "Text for create"},
                "old_str": {"type": "string", "description": "Text to replace, appearing exactly once"},
                "new_str": {"type": "string", "description": "Replacement text for str_replace"},
                "insert_line": {"type": "integer", "minimum": 0, "description": "Insert after this line (0 for top)"},
                "insert_text": {"type": "string", "description": "Text for insert"},
                "old_path": {"type": "string", "description": "Source for rename"},
                "new_path": {"type": "string", "description": "Destination for rename"}
            }
        })
    }
}

pub(super) fn search_schema() -> serde_json::Value {
    json!({
        "type": "object", "required": ["query"], "properties": {
            "query": {"type": "string", "description": "1-3 distinct entity, task, tool, CLI, MCP, alias, project, or error keywords. Terms may be separated by whitespace, comma, Chinese comma, enumeration comma, semicolon, or Chinese semicolon. Matching checks both note paths and note bodies."},
            "limit": {"type": "integer", "minimum": 0, "default": 10},
            "category": {"type": "string", "enum": ["all", "procedures", "skills", "short_term", "knowledge"], "default": "all", "description": "Filter notes by category. Procedures are verified fixed-process manuals, skills includes general skills and legacy tools/ notes, short_term is the unverified conversation scratchpad, and knowledge is external factual reference."}
        }
    })
}
