use cortana_core::{EntryKind, Message, RunContext, Tape, TapeEntry};
use serde::Serialize;
use serde_json::Value;

use super::{DenialLedger, denials::DenialRecord, input};
use crate::{
    app::strip_interjection_frame, claude_prompts::Owners, policy::owner_context::owner_entries,
};

/// Compare owner evidence, topic boundaries and refusals after each decision.
/// Unrelated progress cannot starve review.
#[derive(Default, PartialEq, Serialize)]
pub(super) struct Context {
    /// Verified conversation messages up to the task receipt, if linked.
    pub(super) owner_messages: Vec<String>,
    is_recurring_task: bool,
    task_origin_unlinked: bool,
    owner_messages_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) owner_goal: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) owner_directives: Vec<String>,
    #[serde(skip)]
    last_owner: u64,
    later_owner_messages: Vec<String>,
    #[serde(skip)]
    /// Refusals from the same topic and the task itself.
    pub(super) denials: Vec<DenialRecord>,
    #[serde(skip)]
    boundary: usize,
    #[serde(skip)]
    task_note: u64,
}

/// Resolve the conversation through the bound app, never through task arguments.
pub(super) fn origin(owners: &Owners, run: &RunContext) -> Option<Tape> {
    if cortana_live::is_task(run) {
        let thread = cortana_live::thread(run);
        (thread != run.tape.name()).then_some(())?;
        Some(owners.app()?.agent.tape(thread))
    } else {
        Some(run.tape.clone())
    }
}

fn topic(entries: &[TapeEntry]) -> &[TapeEntry] {
    let start = entries
        .iter()
        .rposition(|entry| matches!(&entry.kind, EntryKind::Anchor {name, ..} if name != "compact"))
        .map_or(0, |i| i + 1);
    &entries[start..]
}

// A receipt is evidence of creation only. Neither the call nor its result
// supplies any of the words sent to the judge.
fn receipt(entries: &[TapeEntry], id: u64) -> Option<(u64, bool)> {
    let (index, result) = entries.iter().enumerate().rev().find_map(|(i, entry)| {
        let EntryKind::Message(Message::Tool(result)) = &entry.kind else {
            return None;
        };
        (result.name == "task_create"
            && !result.is_error
            && serde_json::from_str::<Value>(&result.content).is_ok_and(|data| data["id"] == id))
        .then_some((i, result))
    })?;
    let receipt_run = entries[index].meta["run_id"].as_str();
    let call = entries[..index].iter().rev().find_map(|entry| {
        let EntryKind::Message(Message::Assistant(message)) = &entry.kind else {
            return None;
        };
        if let (Some(run), Some(created)) = (entry.meta["run_id"].as_str(), receipt_run)
            && run != created
        {
            return None;
        }
        message
            .tool_calls
            .iter()
            .find(|call| call.id == result.call_id)
    })?;
    (!call.id.is_empty() && call.name == "task_create" && call.arguments.is_object()).then_some((
        entries[index].id,
        !call.arguments["every_minutes"].is_null(),
    ))
}

fn after_prompt(entries: &[TapeEntry]) -> usize {
    entries
        .iter()
        .rposition(|entry| {
            matches!(&entry.kind, EntryKind::Message(Message::User(text))
            if strip_interjection_frame(text).unwrap_or(text).starts_with("[MCP prompt]"))
        })
        .map_or(0, |i| i + 1)
}

/// A compact checkpoint never replaces the original evidence on an append-only tape.
pub(super) fn boundary(source: &[TapeEntry]) -> usize {
    let entries = topic(source);
    source.len() - entries.len() + after_prompt(entries)
}

impl Context {
    /// Include verified follow-ups even if the original request is outside the window.
    pub(super) fn has_owner_messages(&self) -> bool {
        !self.owner_messages.is_empty() || !self.later_owner_messages.is_empty()
    }

    /// Reconstruct verified instructions and the evidence needed to detect stale decisions.
    pub(super) async fn read(
        run: &RunContext,
        origin: &Tape,
        ledger: Option<&DenialLedger>,
        home: Option<&std::path::Path>,
    ) -> Option<Self> {
        let source = origin.entries().await.ok()?;
        let reset = boundary(&source);
        let window = &source[reset..];
        let mut windows = vec![(origin, reset, window)];
        let mut context = Self {
            boundary: reset,
            ..Self::default()
        };
        let mut created = None;
        let task_entries;
        if cortana_live::is_task(run) {
            if let Some((id, recurring)) = receipt(window, cortana_live::task_id(run)?) {
                created = Some(id);
                context.is_recurring_task = recurring;
            } else {
                // A subtask's receipt lives on the parent task tape. The
                // scheduler still identifies its original conversation.
                context.task_origin_unlinked = true;
            }
            task_entries = run.tape.entries().await.ok()?;
            let start = boundary(&task_entries);
            windows.push((&run.tape, start, &task_entries[start..]));
        }

        let mut messages = Vec::new();
        let mut last = None;
        for (index, (_, _, entries)) in windows.iter().enumerate() {
            let task = index != 0;
            for (entry, text) in owner_entries(entries, task) {
                if text.trim().is_empty() || text.chars().all(crate::policy::paths::invisible) {
                    continue;
                }
                if task {
                    context.task_note = entry.id;
                } else {
                    context.last_owner = entry.id;
                    // Approval receipts carry the refusal itself. They do
                    // not constitute a new instruction lifting that refusal.
                    if entry.meta["source"].is_null() {
                        last = Some((entry.id, entry.at));
                    }
                }
                let later = task || created.is_some_and(|id| entry.id > id);
                messages.push((entry.at, later, text));
            }
        }
        messages.sort_by_key(|(at, _, _)| *at);
        let mut remaining = 32 * 1024;
        for (_, later, text) in messages.into_iter().rev() {
            if remaining < 8 {
                context.owner_messages_truncated = true;
                break;
            }
            let text = input::owner_text(text);
            context.owner_messages_truncated |= text.len() > remaining;
            let text = input::excerpt(&text, remaining);
            remaining = remaining.saturating_sub(text.len() + 1);
            if later {
                context.later_owner_messages.push(text);
            } else {
                context.owner_messages.push(text);
            }
        }
        context.owner_messages.reverse();
        context.later_owner_messages.reverse();
        // A checkpoint may have carried over text from before an MCP prompt.
        if context.owner_messages_truncated && after_prompt(topic(&source)) == 0 {
            context.pinned(window);
        }
        // Refusals affect permission decisions only, never question freshness.
        if let Some(ledger) = ledger {
            context.denials = ledger.snapshot(&windows, home, last)?;
        }
        Some(context)
    }

    fn pinned(&mut self, entries: &[TapeEntry]) {
        let Some(pinned) = entries.iter().rev().find_map(|entry| match &entry.kind {
            EntryKind::Anchor { name, state } if name == "compact" && state["v"] == 2 => {
                Some(&state["pinned"])
            }
            _ => None,
        }) else {
            return;
        };
        self.owner_goal = pinned["goal"]
            .as_str()
            .map(|s| input::excerpt(&input::owner_text(s), 2048));
        self.owner_directives = pinned["directives"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["text"].as_str())
            .take(16)
            .map(|s| input::excerpt(&input::owner_text(s), 512))
            .collect();
    }
}
