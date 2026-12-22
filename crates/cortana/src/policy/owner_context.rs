use std::collections::{HashMap, VecDeque};

use cortana_core::{BoxError, EntryKind, Message, Tape, TapeEntry, ToolCall, ToolContext};
use cortana_mcp::Target;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::paths::invisible;
use crate::{app::strip_interjection_frame, approvals, attachments, hub::MOVE_IGNORE_FRAME};

pub(crate) const UNKNOWN_CONTROL: &str =
    "未能读取到该目标元素的当前页面信息（页面可能已变化），无法确认具体操作对象";

/// Redact credentials without mistaking a URL path for script source.
pub(crate) fn browser_url_text(text: &str) -> String {
    static SECRET: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(密码|动态码|验证码|令牌|密钥|卡号|安全码|otp|cvv|cvc|token|secret|password|api[_ -]?key)(?:\s*[:：=]\s*|\s+|是)([^\s，。；&]+)").unwrap()
    });
    let text = super::secrets::visible(text);
    let text = super::redact_secrets(&text);
    SECRET
        .replace_all(&text, "$1：[已脱敏]")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Sanitize untrusted card fields before escaping and clipping them for a surface.
pub(crate) fn browser_text(text: &str) -> String {
    let text = browser_url_text(text);
    if [
        "=>",
        "document.",
        "function(",
        "javascript:",
        "{\"",
        "[ref=",
    ]
    .iter()
    .any(|part| text.contains(part))
    {
        return "已隐藏代码或原始参数".into();
    }
    text
}

const ARG_CHARS: usize = 240;
const GROUP_CHARS: usize = 2_400;
const BROWSER_STRING_CHARS: usize = 12_000;
const BROWSER_ARGUMENT_CHARS: usize = 16_000;

/// Owner instructions and recent tool calls without assistant text or tool results.
#[derive(Default, Serialize)]
pub(super) struct OwnerContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    is_background_task: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_goal: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    owner_directives: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    owner_messages: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    later_owner_messages: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    owner_messages_truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recent_actions: Vec<Value>,
}

#[derive(Serialize)]
struct Payload<'a> {
    #[serde(flatten)]
    context: OwnerContext,
    cwd: &'a str,
    command: &'a str,
}

#[derive(Serialize)]
struct BrowserPayload<'a> {
    #[serde(flatten)]
    context: OwnerContext,
    server: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    site: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<&'a str>,
    tool: &'a str,
    untrusted_page_context: Value,
    arguments: Value,
    arguments_truncated: bool,
}

/// The proposed outbound reply and its destination. Excludes incoming message content.
pub(crate) struct LarkReplyTarget<'a> {
    /// Display name of the destination conversation.
    pub chat_name: &'a str,
    /// Lark conversation ID.
    pub chat_id: &'a str,
    /// Conversation type, such as a group or direct chat.
    pub chat_mode: &'a str,
    /// Display name of the original sender.
    pub sender_name: &'a str,
    /// Lark ID of the original sender.
    pub sender_id: &'a str,
    /// Archived message ID without a source prefix.
    pub message_id: &'a str,
    /// Whether the configured identity prefix was requested.
    pub prepend_identity: bool,
    /// Final text to send, including any identity prefix.
    pub reply_text: &'a str,
}

/// Collects the shared context sent to approval judges.
async fn collect(ctx: &ToolContext, task_origin: Option<&Tape>) -> Result<OwnerContext, BoxError> {
    let entries = ctx.run.tape.entries().await?;
    let mut context = OwnerContext {
        is_background_task: cortana_live::is_task(&ctx.run).then_some(true),
        ..Default::default()
    };
    let source;
    let (request, later_request) =
        if let (Some(id), Some(origin)) = (cortana_live::task_id(&ctx.run), task_origin) {
            source = origin.entries().await?;
            task_request(&source, id).unwrap_or_default()
        } else {
            (&[][..], &[][..])
        };
    enrich(&mut context, &entries, &ctx.call.id, request, later_request);
    Ok(context)
}

// Only the ID in the scheduler's receipt links a task to its creator. Never forward
// receipt text, the model's task prompt or instructions from a different turn.
fn task_request(entries: &[TapeEntry], id: u64) -> Option<(&[TapeEntry], &[TapeEntry])> {
    let end = entries.iter().rposition(|entry| {
        matches!(&entry.kind, EntryKind::Message(Message::Tool(result))
            if result.name == "task_create" && !result.is_error
                && serde_json::from_str::<Value>(&result.content).is_ok_and(|data| data["id"] == id))
    })?;
    let run = entries[end].meta["run_id"].as_str()?;
    let start = entries[..end]
        .iter()
        .position(|entry| entry.meta["run_id"] == run)?;
    Some((&entries[start..end], &entries[end + 1..]))
}

pub(super) async fn payload(
    ctx: &ToolContext,
    cwd: &str,
    command: &str,
) -> Result<String, BoxError> {
    Ok(serde_json::to_string(&Payload {
        context: collect(ctx, None).await?,
        cwd,
        command,
    })?)
}

/// Describes the pending browser action and its conversation for the risk judge.
pub(super) async fn browser_payload(
    ctx: &ToolContext,
    server: &str,
    target: &Target<'_>,
    task_origin: Option<&Tape>,
) -> Result<String, BoxError> {
    let context = collect(ctx, task_origin).await?;
    let mut arguments_truncated = false;
    let mut arguments = clean_browser_arguments(target.arguments, &mut arguments_truncated);
    let serialized = arguments.to_string();
    if serialized.chars().nth(BROWSER_ARGUMENT_CHARS).is_some() {
        // A string preview keeps the outer JSON valid when the arguments exceed the budget.
        arguments = Value::String(visible_excerpt(&serialized, BROWSER_STRING_CHARS));
        arguments_truncated = true;
    }
    Ok(serde_json::to_string(&BrowserPayload {
        context,
        server,
        site: target.site,
        page: target.page,
        tool: target.name,
        untrusted_page_context: page_evidence(target),
        arguments,
        arguments_truncated,
    })?)
}

// Keep page evidence out of OwnerContext, including the shared Shell and Lark payloads.
pub(super) fn page_evidence(target: &Target<'_>) -> Value {
    let unavailable = || json!({"source":"unavailable"});
    let Some(context) = target.page_context else {
        return unavailable();
    };
    let Ok(data) = serde_json::to_value(context) else {
        return unavailable();
    };
    let data = clean_browser_arguments(&data, &mut false);
    if data.to_string().chars().nth(2_000).is_some() {
        return unavailable();
    }
    data
}

/// Builds a blind review request only when the replay contains real owner instructions.
pub(super) async fn lark_reply_payload(
    ctx: &ToolContext,
    target: &LarkReplyTarget<'_>,
) -> Result<Option<String>, BoxError> {
    let entries = ctx.run.tape.entries().await?;
    let mut context = OwnerContext::default();
    let history = history_before_call(&mut context, &entries, &ctx.call.id);
    let mut messages = VecDeque::new();
    for (entry, text) in owner_entries(history, false) {
        let (text, shortened) = bounded_excerpt(text, 600);
        if text.is_empty() {
            continue;
        }
        let current = entry.meta["run_id"].as_str() == Some(ctx.run.run_id.as_str());
        let chars = text.chars().count();
        let previous = messages.len();
        push_recent(&mut messages, (current, text), chars, 8);
        context.owner_messages_truncated |= shortened || messages.len() <= previous;
    }
    if messages.is_empty() {
        return Ok(None);
    }
    let mut earlier = Vec::new();
    let mut current_turn = Vec::new();
    for ((current, text), _) in messages {
        if current {
            current_turn.push(text);
        } else {
            earlier.push(text);
        }
    }

    // Never authorize a preview that could hide part of the recipient or the outbound text.
    let mut destination = Map::new();
    for (key, value) in [
        ("chat_name", target.chat_name),
        ("chat_id", target.chat_id),
        ("chat_mode", target.chat_mode),
        ("sender_name", target.sender_name),
        ("sender_id", target.sender_id),
        ("message_id", target.message_id),
    ] {
        if value.chars().nth(ARG_CHARS).is_some() {
            return Ok(None);
        }
        destination.insert(key.into(), Value::String(visible_excerpt(value, ARG_CHARS)));
    }
    let (reply_text, shortened) = bounded_excerpt(target.reply_text, 12_000);
    if shortened || reply_text.is_empty() {
        return Ok(None);
    }
    let mut payload = serde_json::to_value(context)?;
    payload["earlier_owner_messages"] = json!(earlier);
    payload["current_turn_owner_messages"] = json!(current_turn);
    payload["target"] = Value::Object(destination);
    payload["prepend_identity"] = json!(target.prepend_identity);
    payload["reply_text"] = Value::String(reply_text);
    Ok(Some(payload.to_string()))
}

fn clean_browser_arguments(value: &Value, truncated: &mut bool) -> Value {
    match value {
        Value::String(text) => Value::String(browser_excerpt(text, truncated)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| clean_browser_arguments(item, truncated))
                .collect(),
        ),
        Value::Object(fields) => {
            let mut cleaned = Map::new();
            for (key, value) in fields {
                let key = browser_excerpt(key, truncated);
                let value = clean_browser_arguments(value, truncated);
                *truncated |= cleaned.insert(key, value).is_some();
            }
            Value::Object(cleaned)
        }
        value => value.clone(),
    }
}

fn browser_excerpt(text: &str, truncated: &mut bool) -> String {
    let (excerpt, shortened) = bounded_excerpt(text, BROWSER_STRING_CHARS);
    *truncated |= shortened;
    excerpt
}

fn owner_messages(entries: &[TapeEntry], task: bool) -> impl Iterator<Item = &str> {
    owner_entries(entries, task).map(|(_, text)| text)
}

/// Only source-verified owner text, retaining entry IDs for freshness checks.
pub(crate) fn owner_entries(
    entries: &[TapeEntry],
    task: bool,
) -> impl Iterator<Item = (&TapeEntry, &str)> {
    // A rendered server prompt starts a new request and cannot inherit earlier authority.
    let start = entries.iter().rposition(|entry| {
        matches!(&entry.kind, EntryKind::Message(Message::User(text)) if text.starts_with("[MCP prompt]"))
    }).map_or(0, |index| index + 1);
    let entries = &entries[start..];
    // Captions preserve clarifications after an attachment without trusting filenames.
    let captions: HashMap<_, _> = entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::Event { name, data } if name == attachments::EVENT => {
                Some((data["user_entry_id"].as_u64()?, data["caption"].as_str()?))
            }
            _ => None,
        })
        .collect();
    entries.iter().filter_map(move |entry| {
        let EntryKind::Message(Message::User(text)) = &entry.kind else {
            return None;
        };
        match entry.meta["source"].as_str() {
            Some(approvals::SOURCE) => return Some((entry, entry.meta["owner_note"].as_str()?)),
            // Scheduled task inputs and restart frames also use the User role.
            Some(_) => return None,
            None if task => return None,
            None => (),
        }
        let text = strip_interjection_frame(text).unwrap_or(text);
        if text == MOVE_IGNORE_FRAME {
            return None;
        }
        if text.contains("[Attached files]") {
            return Some((entry, *captions.get(&entry.id)?));
        }
        Some((entry, text))
    })
}

fn enrich(
    context: &mut OwnerContext,
    entries: &[TapeEntry],
    current_call_id: &str,
    task_request: &[TapeEntry],
    later_request: &[TapeEntry],
) {
    let history = history_before_call(context, entries, current_call_id);
    let mut recent_later = VecDeque::new();
    for text in owner_messages(later_request, false) {
        let (text, truncated) = bounded_excerpt(text, 600);
        if !text.is_empty() {
            let chars = text.chars().count();
            push_recent(&mut recent_later, (text, truncated), chars, 8);
        }
    }
    for ((text, truncated), _) in recent_later {
        context.later_owner_messages.push(text);
        context.owner_messages_truncated |= truncated;
    }
    let messages = owner_messages(task_request, false).chain(owner_messages(
        history,
        context.is_background_task.is_some(),
    ));
    let mut recent_messages = VecDeque::new();
    for text in messages {
        let (text, truncated) = bounded_excerpt(text, 600);
        if !text.is_empty() {
            let chars = text.chars().count();
            push_recent(&mut recent_messages, (text, truncated), chars, 8);
        }
    }
    for ((text, truncated), _) in recent_messages {
        context.owner_messages.push(text);
        context.owner_messages_truncated |= truncated;
    }
}

fn history_before_call<'a>(
    context: &mut OwnerContext,
    entries: &'a [TapeEntry],
    current_call_id: &str,
) -> &'a [TapeEntry] {
    let replay = replay_window(context, entries);
    // Providers can reuse call IDs in later steps. The current call is in the latest batch.
    let current_batch = replay.iter().rposition(|entry| {
        matches!(&entry.kind, EntryKind::Message(Message::Assistant(message))
            if message.tool_calls.iter().any(|call| call.id == current_call_id))
    });
    let mut recent_actions = VecDeque::new();
    'entries: for (index, entry) in replay.iter().enumerate() {
        let EntryKind::Message(Message::Assistant(message)) = &entry.kind else {
            continue;
        };
        for call in &message.tool_calls {
            if current_batch == Some(index) && call.id == current_call_id {
                break 'entries;
            }
            let mut arguments = compact_arguments(call);
            let tool = visible_excerpt(&call.name, ARG_CHARS);
            let mut summary = json!({"tool": tool, "arguments": arguments});
            if current_batch == Some(index) {
                summary["concurrent"] = json!(true);
            }
            let mut chars = summary.to_string().chars().count();
            if chars + 2 > GROUP_CHARS {
                arguments = summary["arguments"].take();
                let preview = visible_excerpt(&arguments.to_string(), ARG_CHARS);
                summary["arguments"] = json!({"preview": preview, "truncated": true});
                chars = summary.to_string().chars().count();
            }
            // Each action consumes a separator in the serialized array.
            push_recent(&mut recent_actions, summary, chars + 1, 12);
        }
    }
    context.recent_actions = recent_actions
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    &replay[..current_batch.unwrap_or(replay.len())]
}

fn replay_window<'a>(context: &mut OwnerContext, entries: &'a [TapeEntry]) -> &'a [TapeEntry] {
    let anchor = |entry: &TapeEntry| matches!(entry.kind, EntryKind::Anchor { .. });
    let Some(index) = entries.iter().rposition(anchor) else {
        return entries;
    };
    let EntryKind::Anchor { name, state } = &entries[index].kind else {
        unreachable!();
    };
    if name == "compact" && state["v"] == 2 {
        // Task checkpoints summarize model-written instructions.
        let pinned = if context.is_background_task.is_some() {
            &Value::Null
        } else {
            &state["pinned"]
        };
        if let Some(goal) = pinned["goal"].as_str() {
            let goal = visible_excerpt(goal, 600);
            if !goal.is_empty() {
                context.owner_goal = Some(goal);
            }
        }
        context.owner_directives = pinned["directives"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry["text"].as_str())
            .map(|text| visible_excerpt(text, 300))
            .filter(|text| !text.is_empty())
            .take(8)
            .collect();
        if let Some(id) = state["coverage"]["tail_from_id"].as_u64() {
            let start = entries[..index]
                .iter()
                .rposition(anchor)
                .map_or(0, |i| i + 1);
            let offset = entries[start..index].partition_point(|entry| entry.id < id);
            return &entries[start + offset..];
        }
    }
    &entries[index + 1..]
}

fn push_recent<T>(items: &mut VecDeque<(T, usize)>, item: T, chars: usize, max: usize) {
    if chars >= GROUP_CHARS {
        return;
    }
    let mut total = chars + items.iter().map(|(_, chars)| chars).sum::<usize>();
    while items.len() >= max || total >= GROUP_CHARS {
        if let Some((_, chars)) = items.pop_front() {
            total -= chars;
        }
    }
    items.push_back((item, chars));
}

fn compact_arguments(call: &ToolCall) -> Value {
    let args = &call.arguments;
    match call.name.as_str() {
        "file_write" => json!({
            "path": compact_value(&args["path"], &mut 1),
            "content_bytes": args["content"].as_str().map(str::len),
        }),
        "file_edit" => Value::Object(
            ["path", "old_text", "new_text", "replace_all"]
                .into_iter()
                .filter_map(|key| Some((key.into(), compact_value(args.get(key)?, &mut 1))))
                .collect(),
        ),
        _ => compact_value(args, &mut 64),
    }
}

fn compact_value(value: &Value, remaining: &mut usize) -> Value {
    *remaining -= 1;
    match value {
        Value::String(text) => json!(visible_excerpt(text, ARG_CHARS)),
        Value::Array(items) => {
            let mut compact = Vec::new();
            for item in items.iter().take(12) {
                if *remaining == 0 {
                    break;
                }
                compact.push(compact_value(item, remaining));
            }
            Value::Array(compact)
        }
        Value::Object(fields) => {
            let mut compact = Map::new();
            for (key, value) in fields.iter().take(12) {
                if *remaining == 0 {
                    break;
                }
                compact.insert(
                    visible_excerpt(key, ARG_CHARS),
                    compact_value(value, remaining),
                );
            }
            Value::Object(compact)
        }
        value => value.clone(),
    }
}

pub(super) fn visible_excerpt(text: &str, max: usize) -> String {
    bounded_excerpt(text, max).0
}

fn bounded_excerpt(text: &str, max: usize) -> (String, bool) {
    let mut chars = text
        .chars()
        .filter(|&ch| !invisible(ch) || matches!(ch, '\n' | '\t'))
        .skip_while(|ch| ch.is_whitespace());
    let excerpt = chars.by_ref().take(max).collect::<String>();
    (excerpt.trim_end().to_owned(), chars.next().is_some())
}

#[cfg(test)]
#[path = "judge_context_tests.rs"]
mod tests;
