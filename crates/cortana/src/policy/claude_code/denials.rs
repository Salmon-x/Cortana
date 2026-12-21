use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use cortana_core::{EntryKind, Tape, TapeEntry};
use cortana_files::{expand, resolve};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Category, ClaudeRequest, context, input};
use crate::policy::{paths::lexical, under};

const EVENT: &str = "claude_code_denial";

// Legacy refusals predate automated review. Preserve their binding effect.
fn default_by_owner() -> bool {
    true
}

/// The only denial fields sent to the reviewer.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) struct Summary {
    tool: String,
    category: Category,
    summary: String,
    note: Option<String>,
    #[serde(default = "default_by_owner")]
    by_owner: bool,
    #[serde(default)]
    newer_owner_message: bool,
}

/// The tape additionally keeps local matching data for retries through aliases.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) struct DenialRecord {
    #[serde(flatten)]
    /// Redacted evidence for the reviewer.
    pub(super) display: Summary,
    #[serde(default)]
    command_hash: Option<String>,
    paths: Vec<PathBuf>,
}

impl DenialRecord {
    /// Capture both path forms and only a safe description of the operation.
    pub(super) fn new(action: &ClaudeRequest<'_>, by_owner: bool, note: Option<&str>) -> Self {
        let targets = &action.targets;
        let request = action.request;
        let tool = input::reason(&request.tool).unwrap_or_else(|| "other".into());
        let summary = match action.category {
            _ if action.hard.is_some() => None,
            Category::Shell => request.input["command"]
                .as_str()
                .and_then(cortana_claude_code::summarize_shell_command),
            Category::Network => request.input["url"]
                .as_str()
                .and_then(cortana_claude_code::origin_only_url),
            _ => None,
        };
        Self {
            display: Summary {
                summary: summary
                    .as_deref()
                    .and_then(input::reason)
                    .unwrap_or_else(|| tool.clone()),
                tool,
                category: action.category,
                note: note.and_then(input::reason),
                by_owner,
                newer_owner_message: false,
            },
            command_hash: (action.category == Category::Shell)
                .then(|| request.input["command"].as_str())
                .flatten()
                .map(cortana_shell::normalized_command_hash),
            paths: targets
                .items
                .iter()
                .flat_map(|t| t.paths())
                .map(PathBuf::from)
                .collect(),
        }
    }

    fn audit(name: &str, data: &Value, home: Option<&Path>) -> Option<Self> {
        use Category::*;
        let denied = data["basis"] == "denied" && data["cancelled"] != true;
        let mut paths = Vec::new();
        let (category, tool) = match name {
            "file" if denied => {
                let action = data["action"].as_str()?;
                let category = match action {
                    "read" => ReadLocal,
                    "write" | "edit" => WriteLocal,
                    _ => return None,
                };
                if let Some(path) = data["path"].as_str().and_then(|s| expand(s, home).ok()) {
                    paths.push(lexical(&path));
                    if let Ok(resolved) = resolve(&path) {
                        paths.push(resolved);
                    }
                }
                (category, format!("file_{action}"))
            }
            "shell" if denied => (Shell, "shell".into()),
            "mcp_call" if data["approval"] == "denied" => {
                let category = if data["site"].is_string() {
                    Network
                } else {
                    Other
                };
                let server = data["server"].as_str().unwrap_or_default();
                let tool = data["tool"].as_str().unwrap_or_default();
                (
                    category,
                    input::reason(&format!("{server}/{tool}")).unwrap_or_else(|| "mcp_call".into()),
                )
            }
            _ => return None,
        };
        Some(Self {
            display: Summary {
                summary: tool.clone(),
                tool,
                category,
                note: None,
                by_owner: true,
                newer_owner_message: false,
            },
            command_hash: data["command_hash"].as_str().map(str::to_owned),
            paths,
        })
    }

    /// Match actual target paths across tools. Without a target, only the
    /// same capability is relevant. Plans are expected to be revised.
    pub(super) fn overlaps(&self, action: &ClaudeRequest<'_>) -> bool {
        if action.request.tool == "ExitPlanMode" || self.display.tool == "ExitPlanMode" {
            return false;
        }
        if self.display.category == Category::Shell
            && let Some(hash) = &self.command_hash
        {
            let current = action.request.input["command"]
                .as_str()
                .map(cortana_shell::normalized_command_hash);
            if current.as_deref() == Some(hash) {
                return true;
            }
            if self.paths.is_empty() {
                return false;
            }
        }
        if self.paths.is_empty() {
            return self.display.category == action.category
                && (action.category != Category::Other
                    || self.display.tool == action.request.tool);
        }
        action
            .targets
            .items
            .iter()
            .flat_map(|t| t.paths())
            .any(|path| {
                self.paths
                    .iter()
                    .any(|denied| under(path, denied) || under(denied, path))
            })
    }

    /// Only an explicit owner refusal can override a positive review.
    pub(super) fn binding(&self) -> bool {
        self.display.by_owner && !self.display.newer_owner_message
    }
}

struct TapeDenials {
    name: String,
    boundary: Option<usize>,
    records: VecDeque<(u64, DenialRecord)>,
}

/// Bounded process-local fallback for failed tape writes.
#[derive(Default)]
pub(crate) struct DenialLedger(Mutex<VecDeque<TapeDenials>>);

impl DenialLedger {
    /// Append a refusal to the conversation, with an in-process fallback.
    pub(super) async fn record(&self, tape: &Tape, record: DenialRecord) {
        if let Ok(data) = serde_json::to_value(&record)
            && tape.event(EVENT, data).await.is_ok()
        {
            return;
        }
        let boundary = tape
            .entries()
            .await
            .ok()
            .map(|entries| context::boundary(&entries));
        self.remember(tape.name(), boundary, record);
    }

    /// Retain a bounded fallback if the tape write fails.
    pub(super) fn remember(&self, tape: &str, boundary: Option<usize>, record: DenialRecord) {
        let mut tapes = self.0.lock().unwrap();
        let mut item = tapes
            .iter()
            .position(|item| item.name == tape)
            .and_then(|index| tapes.remove(index))
            .unwrap_or_else(|| TapeDenials {
                name: tape.to_owned(),
                boundary,
                records: VecDeque::new(),
            });
        if let Some(boundary) = boundary
            && item
                .boundary
                .replace(boundary)
                .is_some_and(|old| old != boundary)
        {
            item.records.clear();
        }
        if item.records.len() == 32 {
            item.records.pop_front();
        }
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        item.records.push_back((at, record));
        if tapes.len() == 64 {
            tapes.pop_front();
        }
        tapes.push_back(item);
    }

    /// Return unsaved denials from the same conversation boundary.
    pub(super) fn fallback(&self, tape: &str, boundary: usize) -> Vec<(u64, DenialRecord)> {
        let mut tapes = self.0.lock().unwrap();
        let Some(index) = tapes.iter().position(|item| item.name == tape) else {
            return vec![];
        };
        let mut item = tapes.remove(index).unwrap();
        let active = if *item.boundary.get_or_insert(boundary) == boundary {
            item.records.iter().cloned().collect()
        } else {
            vec![]
        };
        tapes.push_back(item);
        active
    }

    /// Merge both tapes chronologically. Keep the latest occurrence of each refusal.
    pub(super) fn snapshot(
        &self,
        windows: &[(&Tape, usize, &[TapeEntry])],
        home: Option<&Path>,
        last_owner: Option<(u64, u64)>,
    ) -> Option<Vec<DenialRecord>> {
        let mut records = Vec::new();
        for (index, &(tape, boundary, entries)) in windows.iter().enumerate() {
            for entry in entries {
                let EntryKind::Event { name, data } = &entry.kind else {
                    continue;
                };
                let mut record = if name == EVENT {
                    // An unreadable explicit refusal must never turn into a grant.
                    let mut record: DenialRecord = serde_json::from_value(data.clone()).ok()?;
                    let display = &mut record.display;
                    display.tool = input::reason(&display.tool)?;
                    display.summary = input::reason(&display.summary)?;
                    display.note = display.note.as_deref().and_then(input::reason);
                    record
                } else if let Some(record) = DenialRecord::audit(name, data, home) {
                    record
                } else {
                    continue;
                };
                // IDs establish exact ordering within the origin. On
                // another tape an equal timestamp cannot establish a lift.
                record.display.newer_owner_message = last_owner.is_some_and(|(id, at)| {
                    if index == 0 {
                        id > entry.id
                    } else {
                        at > entry.at
                    }
                });
                records.push((entry.at, record));
            }
            for (at, mut record) in self.fallback(tape.name(), boundary) {
                record.display.newer_owner_message = last_owner.is_some_and(|(_, last)| last > at);
                records.push((at, record));
            }
        }
        records.sort_by_key(|(at, _)| *at);
        let mut seen = HashSet::new();
        let mut active: Vec<_> = records
            .iter()
            .rev()
            .map(|(_, d)| d)
            .filter(|d| seen.insert(*d))
            .cloned()
            .collect();
        active.reverse();
        Some(active)
    }
}
