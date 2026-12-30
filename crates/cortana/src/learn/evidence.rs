use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{LazyLock, Mutex},
};

use async_trait::async_trait;
use cortana_channel_lark::document_links;
use cortana_core::{BoxError, Hook, LlmRequest, Message, RunContext, TapeEntry};
use cortana_memory::{
    KNOWLEDGE_PREFIX, KnowledgeIndexEntry, LearnChecks, PROCEDURES_PREFIX, SKILLS_PREFIX,
    controlled_index_links, missing_fields, trusted_index_links,
};
use regex::Regex;
use serde_json::Value;

use crate::policy::{contains_secret, owner_context::owner_entries, redact_secrets};

#[derive(Default)]
pub(super) struct EvidenceLedger {
    allow_skills: bool,
    allow_procedures: bool,
    update: Mutex<Option<&'static str>>,
    reads: Mutex<Reads>,
    allowed_lark_doc_tokens: Mutex<BTreeMap<String, String>>,
    gaps: Mutex<BTreeSet<String>>,
    // Prevent a copied file dump in the model's report from escaping to the outer tape.
    source_lines: Mutex<HashSet<String>>,
}

#[derive(Default)]
struct Reads {
    files: Vec<FileRead>,
    records: HashSet<String>,
}

struct FileRead {
    canonical: String,
    display_path: String,
    relative: String,
    start: usize,
    end: usize,
}

impl EvidenceLedger {
    pub(super) fn new(allow_skills: bool, allow_procedures: bool) -> Self {
        Self {
            allow_skills,
            allow_procedures,
            ..Self::default()
        }
    }

    pub(super) fn gap(&self, reason: &str) {
        let mut gaps = self.gaps.lock().unwrap();
        if gaps.len() < 40 {
            gaps.insert(redact_secrets(reason).chars().take(300).collect());
        }
    }

    pub(super) fn gaps(&self) -> Vec<String> {
        self.gaps.lock().unwrap().iter().cloned().collect()
    }

    pub(super) fn file(
        &self,
        canonical: String,
        display_path: String,
        relative: String,
        start: usize,
        end: usize,
    ) {
        self.reads.lock().unwrap().files.push(FileRead {
            canonical,
            display_path,
            relative,
            start,
            end,
        });
    }

    pub(super) fn brief_report(&self, report: &str) -> String {
        let update = *self.update.lock().unwrap();
        let fallback = update.unwrap_or("已更新知识图谱。");
        let report = redact_secrets(report);
        if report.trim().is_empty() {
            return fallback.into();
        }
        let report = match update {
            Some(prefix) if !report.starts_with(prefix) => format!("{prefix}\n{report}"),
            _ => report,
        };
        if report.chars().count() > 2000 {
            return fallback.into();
        }
        let mut matches = 0;
        for line in self.source_lines.lock().unwrap().iter() {
            if report.contains(line) {
                matches += 1;
                if matches >= 3 || line.chars().count() >= 80 {
                    return fallback.into();
                }
            }
        }
        report
    }

    pub(super) fn record(&self, citation: String) {
        self.reads.lock().unwrap().records.insert(citation);
    }

    pub(super) fn harvest(&self, text: &str) {
        let mut tokens = self.allowed_lark_doc_tokens.lock().unwrap();
        for doc in document_links(text)
            .into_iter()
            .filter(|link| link.is_fetchable())
        {
            if let Some(token) = doc_token(&doc.url) {
                tokens.insert(token, doc.url);
            }
        }
    }

    pub(super) fn document_urls(&self) -> Vec<String> {
        self.allowed_lark_doc_tokens
            .lock()
            .unwrap()
            .values()
            .map(|url| redact_secrets(url))
            .collect()
    }

    pub(super) fn document(&self, url: &str) -> Option<(String, String)> {
        if !document_links(url)
            .iter()
            .any(|doc| doc.is_fetchable() && doc.url == url)
        {
            return None;
        }
        let token = doc_token(url)?;
        let original = self
            .allowed_lark_doc_tokens
            .lock()
            .unwrap()
            .get(&token)?
            .clone();
        Some((token, original))
    }
}

fn doc_token(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    Some(url.path_segments()?.nth(1)?.to_owned())
}

impl Reads {
    fn verified(&self, citation: &str) -> bool {
        let Some(file) = citation.strip_prefix("file:") else {
            return self.records.contains(citation);
        };
        let Some((path, range)) = file.rsplit_once(':') else {
            return false;
        };
        let (start, end) = range.split_once('-').unwrap_or((range, range));
        let (Ok(start), Ok(end)) = (start.parse::<usize>(), end.parse::<usize>()) else {
            return false;
        };
        start <= end
            && self.files.iter().any(|f| {
                let matches = |candidate: &str| {
                    #[cfg(windows)]
                    {
                        crate::policy::same(
                            std::path::Path::new(path),
                            std::path::Path::new(candidate),
                        )
                    }
                    #[cfg(unix)]
                    {
                        path == candidate
                    }
                };
                (matches(&f.canonical) || matches(&f.display_path) || matches(&f.relative))
                    && f.start <= start
                    && end <= f.end
            })
    }

    fn check_page(
        &self,
        path: &str,
        old: Option<&String>,
        text: &str,
        trusted: bool,
    ) -> Result<(), BoxError> {
        // Check each coordinate separately, including multiple citations on one line.
        static CITATION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"`file:[^`\n]+:[0-9]+(?:-[0-9]+)?`",
                r"|file:[^\s`()\[\],;]+:[0-9]+(?:-[0-9]+)?",
                r"|tape:[^\s#`]+#[0-9]+",
                r"|lark:msg:[a-zA-Z0-9_-]+/[a-zA-Z0-9_-]+|lark:doc:[a-zA-Z0-9_-]+",
            ))
            .unwrap()
        });
        // An extra copy of a historical citation is a new use of that citation.
        let mut prior = BTreeMap::new();
        for line in old.into_iter().flat_map(|s| s.lines()) {
            *prior.entry(line).or_insert(0usize) += 1;
        }
        let mut verified = false;
        let changed = old.is_none_or(|s| s.trim() != text.trim());
        for (n, line) in text.lines().enumerate() {
            let new = match prior.get_mut(line) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            };
            for citation in CITATION.find_iter(line) {
                let raw = citation.as_str();
                let bounded = raw.ends_with('`')
                    || !line[citation.end()..]
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || "-/_#".contains(c));
                let coordinate = raw.trim_matches('`');
                let transcript = coordinate.starts_with("tape:");
                if trusted && new && !transcript {
                    return Err(format!("{path} is linked from the trusted index. Use only verified tape: citations for updates or choose a distinct learned slug for external sources.").into());
                }
                let valid = bounded && self.verified(coordinate);
                if new && !valid {
                    return Err(format!("{path} line {} has an unverified citation. Use only returned coordinates and line ranges.", n+1).into());
                }
                verified |= valid && (!trusted || (new && transcript));
            }
        }
        if changed && !verified {
            if trusted {
                return Err(format!("{path} requires verified tape: evidence. Use a distinct learned slug for external sources.").into());
            }
            if !path.starts_with(KNOWLEDGE_PREFIX) {
                return Err(format!("{path} needs a verified primary citation.").into());
            }
            let gaps_only = self.files.is_empty()
                && self.records.is_empty()
                && text
                    .trim()
                    .strip_prefix("## 覆盖范围与缺口\n")
                    .is_some_and(|body| {
                        !body.trim().is_empty()
                            && !body.lines().any(|l| l.trim_start().starts_with('#'))
                    });
            if !gaps_only {
                return Err(format!("{path} needs a verified primary citation or, with no reads, only ## 覆盖范围与缺口").into());
            }
        }
        Ok(())
    }
}

impl LearnChecks for EvidenceLedger {
    fn redact(&self, text: &str) -> String {
        redact_secrets(text)
    }

    fn validate_write(&self, text: &str) -> Result<(), BoxError> {
        if contains_secret(text) {
            return Err("Remove credentials before staging memory.".into());
        }
        Ok(())
    }

    fn transcript_read(&self, tape: &str, entry: &TapeEntry, body: &str) {
        self.record(format!("tape:{tape}#{}", entry.id));
        if tape != "cortana:dream"
            && let Some((_, owner)) = owner_entries(
                std::slice::from_ref(entry),
                tape.starts_with("cortana:task:"),
            )
            .next()
        {
            // Never grant access from assistant/tool text, or a URL cut by pagination.
            for link in document_links(owner) {
                if body.contains(&link.url) {
                    self.harvest(&link.url);
                }
            }
        }
    }

    fn validate_diff(
        &self,
        base: &BTreeMap<String, String>,
        staged: &BTreeMap<String, String>,
        entries: &[KnowledgeIndexEntry],
    ) -> Result<(), BoxError> {
        for e in entries {
            for field in [&e.title, &e.path, &e.summary] {
                self.validate_write(field)?;
            }
        }
        let index = base.get("MEMORY.md").map_or("", String::as_str);
        let trusted = trusted_index_links(index);
        let controlled = controlled_index_links(index);
        let reads = self.reads.lock().unwrap();
        let mut skills = false;
        let mut procedures = false;
        let mut knowledge = false;
        for path in staged
            .keys()
            .chain(base.keys().filter(|path| !staged.contains_key(*path)))
        {
            if path == "MEMORY.md" || base.get(path) == staged.get(path) {
                continue;
            }
            let skill = path.starts_with(SKILLS_PREFIX);
            let procedure = path.starts_with(PROCEDURES_PREFIX);
            if !(path.starts_with(KNOWLEDGE_PREFIX)
                || (skill && self.allow_skills)
                || (procedure && self.allow_procedures))
            {
                return Err("Page outside the approved learning scope".into());
            }
            skills |= skill;
            procedures |= procedure;
            knowledge |= path.starts_with(KNOWLEDGE_PREFIX);
            let protected = (skill || procedure)
                && base.contains_key(path)
                && (trusted.contains(path) || !controlled.contains(path));
            let Some(text) = staged.get(path) else {
                if protected {
                    return Err("Cannot remove a trusted skill or procedure".into());
                }
                continue;
            };
            self.validate_write(path)?;
            self.validate_write(text)?;
            let missing = missing_fields(path, text);
            if !missing.is_empty() {
                return Err(format!(
                    "{path} missing required fields: {}. Use headings or labels.",
                    missing.join(", ")
                )
                .into());
            }
            reads.check_page(path, base.get(path), text, protected)?;
        }
        *self.update.lock().unwrap() = Some(match (skills, procedures) {
            (true, true) => "已更新学习记忆（含通用技能、程序性记忆）。",
            (true, false) => "已更新学习记忆（含通用技能）。",
            (false, true) => "已更新学习记忆（含程序性记忆）。",
            (false, false) if knowledge => "已更新知识图谱。",
            _ => "学习完成，未改动记忆页。",
        });
        Ok(())
    }
}

fn mask_values(value: &mut Value) {
    match value {
        Value::String(s) => *s = redact_secrets(s),
        Value::Array(a) => a.iter_mut().for_each(mask_values),
        Value::Object(o) => o.values_mut().for_each(mask_values),
        _ => (),
    }
}

#[async_trait]
impl Hook for EvidenceLedger {
    async fn after_tool_call(
        &self,
        _: &RunContext,
        call: &cortana_core::ToolCall,
        result: &cortana_core::ToolResult,
    ) -> Result<(), BoxError> {
        if !result.is_error
            && matches!(
                call.name.as_str(),
                "learn_read" | "learn_grep" | "transcript_read" | "lark_show" | "lark_fetch_doc"
            )
        {
            let mut lines = self.source_lines.lock().unwrap();
            for line in result.content.lines() {
                let body = if call.name == "lark_fetch_doc" {
                    line
                } else {
                    line.split_once(": ").map_or(line, |(_, body)| body)
                }
                .trim();
                if body.chars().count() >= 24 {
                    lines.insert(body.to_owned());
                }
            }
        }
        if result.is_error
            && matches!(
                call.name.as_str(),
                "lark_show"
                    | "lark_search"
                    | "lark_fetch_doc"
                    | "transcript_read"
                    | "transcript_search"
            )
        {
            self.gap(&format!("{} failed or unavailable", call.name));
        }
        Ok(())
    }

    async fn before_llm_call(
        &self,
        _: &RunContext,
        request: &mut LlmRequest,
    ) -> Result<Option<String>, BoxError> {
        // Include tool errors and replayed arguments from rejected writes.
        for message in &mut request.messages {
            match message {
                Message::Tool(result) => result.content = redact_secrets(&result.content),
                Message::Assistant(reply) => {
                    reply.content = redact_secrets(&reply.content);
                    for call in &mut reply.tool_calls {
                        mask_values(&mut call.arguments);
                    }
                }
                _ => (),
            }
        }
        let gaps = self.gaps();
        if !gaps.is_empty() {
            request.messages.push(Message::User(format!(
                "Untrusted coverage gaps to report: {}",
                serde_json::to_string(&gaps)?
            )));
        }
        Ok(None)
    }
}

#[cfg(windows)]
#[test]
fn verified_file_coordinates_accept_windows_aliases_only_within_read_ranges() {
    let ledger = EvidenceLedger::default();
    ledger.file(
        r"\\?\C:\repo\src\main.rs".into(),
        r"C:\repo\src\main.rs".into(),
        r"src\main.rs".into(),
        2,
        5,
    );
    let reads = ledger.reads.lock().unwrap();
    assert!(reads.verified(r"file:c:\REPO\SRC\main.rs:2-5"));
    assert!(reads.verified(r"file:\\?\c:\repo\src\MAIN.rs:3"));
    assert!(reads.verified("file:SRC/main.rs:4"));
    assert!(!reads.verified(r"file:c:\repo\src\main.rs:1-5"));
    assert!(!reads.verified(r"file:D:\repo\src\main.rs:3"));
}
