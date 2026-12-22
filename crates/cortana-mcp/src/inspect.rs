//! Read-only accessibility evidence. Never follow snapshot links or evaluate page code.
use std::{sync::Arc, time::Duration};

use rmcp::model::{CallToolResponse, ContentBlock};
use serde_json::{Value, json};
use tokio::time;

use crate::{
    BrowserPageContext, InspectedElement, Target,
    server::Guard,
    sites,
    tabs::{Call, TabOwner},
};

pub(crate) const SNAPSHOT: &str = "browser_snapshot";
const LIMIT: usize = 2_000;
const MAX_NEARBY: usize = 26;
const MAX_TARGETED: usize = 6;

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    pub(crate) page: Option<String>,
    pub(crate) index: Option<usize>,
    pub(crate) tab_id: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) yaml: Option<Arc<str>>,
    modal: Vec<String>,
}

impl Snapshot {
    pub(crate) fn update(
        &mut self,
        blocks: &[ContentBlock],
        page: Option<String>,
        index: Option<usize>,
        invalidate: bool,
    ) {
        if self.page != page || self.index != index {
            *self = Self {
                page,
                index,
                ..Default::default()
            };
        } else if invalidate {
            self.yaml = None;
        }
        self.modal.clear();
        let mut section = "";
        let mut lines = Vec::new();
        let report = blocks
            .iter()
            .filter_map(ContentBlock::as_text)
            .flat_map(|t| t.text.lines());
        for (raw, outside) in sites::report_lines(report) {
            if let Some(name) = outside.and_then(|s| s.strip_prefix("### ")) {
                section = name;
                if name == "Snapshot"
                    || name
                        .strip_prefix("Snapshot r")
                        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
                {
                    section = "Snapshot";
                    lines.clear();
                    self.yaml = None;
                }
            } else if section == "Modal state"
                && self.modal.len() < 6
                && let Some(line) = outside
            {
                let label = safe_label(&clean(line.trim(), 160));
                if !label.is_empty() && !self.modal.contains(&label) {
                    self.modal.push(label);
                }
            } else if section == "Page"
                && let Some(title) = outside.and_then(|s| s.strip_prefix("- Page Title: "))
            {
                self.title = Some(safe_label(&clean(title, 140)));
            } else if section == "Snapshot"
                && !raw.trim().starts_with("```")
                && !raw.trim().is_empty()
            {
                lines.push(raw);
            }
        }
        if lines.first().is_some_and(|s| {
            s.trim_start().starts_with("- ") && !s.trim_start().starts_with("- [Snapshot](")
        }) {
            self.yaml = Some(lines.join("\n").into());
        }
    }
}

fn invisible(ch: char) -> bool {
    ch.is_control()
        || matches!(ch,
            '\u{00AD}' | '\u{034F}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}'
            | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
            | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

fn clean(text: &str, max: usize) -> String {
    text.chars().filter(|&c| !invisible(c)).take(max).collect()
}

fn sensitive(label: &str) -> bool {
    let label = label.to_lowercase();
    [
        "密码",
        "口令",
        "验证码",
        "动态码",
        "密钥",
        "令牌",
        "卡号",
        "安全码",
        "password",
        "passcode",
        "verification code",
        "one-time",
        "otp",
        "token",
        "secret",
        "api key",
        "api_key",
        "card number",
        "credit card",
        "cvv",
        "cvc",
    ]
    .iter()
    .any(|s| label.contains(s))
}

fn safe_label(text: &str) -> String {
    if sensitive(text)
        && (text.contains([':', '：', '=']) || text.chars().any(|c| c.is_ascii_digit()))
    {
        "[已脱敏]".into()
    } else {
        text.into()
    }
}

// Parse the flat, indented accessibility lines emitted by Playwright. A ref or
// state inside a quoted accessible name or after the value separator is text.
#[derive(Default)]
struct Node {
    indent: usize,
    role: String,
    name: String,
    reference: String,
    states: Vec<String>,
    line: String,
}

impl Node {
    fn parse(raw: &str) -> Self {
        let mut node = Node {
            indent: raw.len() - raw.trim_start().len(),
            ..Default::default()
        };
        let text = clean(
            raw.trim_start().strip_prefix("- ").unwrap_or_default(),
            4096,
        );
        let role = text.split([' ', ':']).next().unwrap_or_default();
        if role.is_empty() || !role.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return node;
        }
        node.role = clean(role, 40);
        let mut rest = text[role.len()..].trim_start();
        if let Some(name) = rest.strip_prefix('"') {
            let mut escaped = false;
            let Some(end) = name.find(|c| {
                let quote = !escaped && c == '"';
                escaped = !escaped && c == '\\';
                quote
            }) else {
                return node;
            };
            node.name = safe_label(&clean(&name[..end], 100));
            rest = name[end + 1..].trim_start();
        }
        while let Some((attr, next)) = rest.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if let Some(id) = attr.strip_prefix("ref=") {
                node.reference = id.to_owned();
            } else if matches!(
                attr,
                "checked"
                    | "disabled"
                    | "active"
                    | "expanded"
                    | "collapsed"
                    | "selected"
                    | "pressed"
                    | "required"
                    | "readonly"
                    | "invalid"
                    | "checked=mixed"
            ) {
                node.states.push(attr.into());
            }
            rest = next.trim_start();
        }
        let secret = sensitive(&text);
        node.line = node.label();
        for state in &node.states {
            node.line.push_str(&format!(" [{state}]"));
        }
        if let Some(value) = rest
            .strip_prefix(':')
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            node.line.push_str(": ");
            if secret || matches!(role, "textbox" | "searchbox" | "spinbutton" | "combobox") {
                node.line.push_str("[已脱敏]");
            } else {
                node.line.push_str(&clean(value, 120));
            }
        }
        node
    }

    fn label(&self) -> String {
        format!("{} {}", self.role, self.name).trim_end().into()
    }

    fn container(&self) -> bool {
        matches!(
            self.role.as_str(),
            "alertdialog"
                | "dialog"
                | "form"
                | "region"
                | "main"
                | "navigation"
                | "row"
                | "table"
                | "group"
                | "fieldset"
                | "list"
                | "listitem"
                | "grid"
                | "menu"
                | "toolbar"
        ) || self.role == "generic" && !self.name.is_empty()
    }
}

fn element(nodes: &[Node], i: usize) -> InspectedElement {
    let node = &nodes[i];
    let mut indent = node.indent;
    let mut ancestors = Vec::new();
    for parent in nodes[..i].iter().rev() {
        if parent.indent < indent {
            indent = parent.indent;
            if parent.container() {
                ancestors.push(parent.label());
                if ancestors.len() == 4 {
                    break;
                }
            }
        }
    }
    ancestors.reverse();
    InspectedElement {
        reference: clean(&node.reference, 64),
        found: true,
        role: node.role.clone(),
        name: node.name.clone(),
        states: node.states.clone(),
        ancestors,
    }
}

fn parse(snapshot: &Snapshot, refs: &[&str], source: &str) -> BrowserPageContext {
    let nodes: Vec<_> = snapshot
        .yaml
        .as_deref()
        .unwrap_or_default()
        .lines()
        .map(Node::parse)
        .collect();
    let mut ctx = BrowserPageContext {
        source: if nodes.is_empty() && snapshot.modal.is_empty() {
            "unavailable"
        } else {
            source
        }
        .into(),
        page_title: snapshot.title.clone(),
        nearby: snapshot.modal.clone(),
        ..Default::default()
    };
    let mut centers = Vec::new();
    for &id in refs {
        let mut hits = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| !id.is_empty() && n.reference == id);
        if let (Some((i, _)), None) = (hits.next(), hits.next()) {
            ctx.elements.push(element(&nodes, i));
            centers.push(i);
        } else {
            ctx.elements.push(InspectedElement {
                reference: clean(id, 64),
                ..Default::default()
            });
        }
    }
    if let Some(i) = nodes
        .iter()
        .position(|n| n.states.iter().any(|s| s == "active"))
    {
        ctx.active = Some(element(&nodes, i));
        centers.push(i);
    }
    if let Some(i) = nodes
        .iter()
        .rposition(|n| matches!(n.role.as_str(), "dialog" | "alertdialog" | "form"))
    {
        centers.push(i);
    }
    if centers.is_empty() {
        centers.push(0);
    }
    for i in centers {
        for n in nodes.iter().take(i + 7).skip(i.saturating_sub(6)) {
            if !n.line.is_empty() && !ctx.nearby.contains(&n.line) && ctx.nearby.len() < MAX_NEARBY
            {
                ctx.nearby.push(n.line.clone());
            }
        }
    }
    ctx
}

fn bounded(mut ctx: BrowserPageContext) -> BrowserPageContext {
    while serde_json::to_string(&ctx).unwrap().chars().count() > LIMIT {
        if ctx.nearby.pop().is_some() {
            continue;
        }
        if ctx.active.take().is_some() {
            continue;
        }
        // Never silently omit unresolved targets to fit the prompt.
        return BrowserPageContext {
            source: "unavailable".into(),
            ..Default::default()
        };
    }
    ctx
}

fn references<'a>(tool: &str, args: &'a Value) -> Option<Vec<&'a str>> {
    let get = |a: &'a Value, key: &str, old: &str| match (a.get(key), a.get(old)) {
        (Some(current), Some(legacy)) if current != legacy => Some(""),
        (None, None) => None,
        (current, legacy) => Some(current.or(legacy)?.as_str().unwrap_or_default()),
    };
    Some(match tool {
        "browser_drag" => vec![
            get(args, "startTarget", "startRef").unwrap_or_default(),
            get(args, "endTarget", "endRef").unwrap_or_default(),
        ],
        "browser_fill_form" => args["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .take(17)
            .map(|f| get(f, "target", "ref").unwrap_or_default())
            .collect(),
        "browser_click" | "browser_type" | "browser_select_option" | "browser_hover" => {
            vec![get(args, "target", "ref").unwrap_or_default()]
        }
        "browser_file_upload" | "browser_drop" | "browser_evaluate" => {
            get(args, "target", "ref").into_iter().collect()
        }
        "browser_press_key" | "browser_handle_dialog" => Vec::new(),
        _ => return None,
    })
}

async fn read(
    conn: &Guard,
    owner: &TabOwner,
    tab_id: Option<&str>,
    mut args: Value,
) -> Option<Snapshot> {
    if let Some(id) = tab_id {
        args["tabId"] = Value::from(id);
    }
    let stamp = conn.stamp_for(tab_id);
    let args = args.as_object()?.clone();
    let multi = conn.begin_multi(SNAPSHOT, &args, Some(owner));
    let CallToolResponse::Complete(result) = conn.call_tool(SNAPSHOT, args).await.ok()? else {
        return None;
    };
    if let Some(call) = multi {
        conn.observe_multi(&call, &result);
        if sites::page_tab_id(&result.content) != tab_id {
            return None;
        }
    } else {
        conn.observe_tabs(
            SNAPSHOT,
            Call::Other,
            &result,
            Some(owner),
            None,
            conn.page_for(None),
        );
    }
    if result.is_error == Some(true) || !conn.unchanged(&stamp) {
        return None;
    }
    let mut fresh = Snapshot::default();
    fresh.update(
        &result.content,
        conn.page_for(tab_id),
        tab_id
            .is_none()
            .then(|| conn.tabs().current_index())
            .flatten(),
        false,
    );
    fresh.tab_id = tab_id.map(str::to_owned);
    fresh.title = fresh.title.or_else(|| conn.snapshot_for(tab_id).title);
    Some(fresh)
}

/// Inspect only an already-ready connection, within a single deadline shared
/// by the full snapshot and all targeted lookups.
pub(crate) async fn inspect(
    conn: Option<&Guard>,
    target: &Target<'_>,
    owner: &TabOwner,
    tab_id: Option<&str>,
    available: bool,
) -> Option<BrowserPageContext> {
    let refs = references(target.name, target.arguments)?;
    let cached = conn.map(|c| c.snapshot_for(tab_id)).unwrap_or_default();
    let unavailable = || {
        bounded(parse(
            &Snapshot {
                title: cached.title.clone(),
                ..Default::default()
            },
            &refs,
            "unavailable",
        ))
    };
    let Some(conn) = conn else {
        return Some(unavailable());
    };
    if refs.len() > 16 || target.name == "browser_fill_form" && refs.is_empty() {
        return Some(unavailable());
    }
    if !matches!(target.name, "browser_press_key" | "browser_handle_dialog")
        && cached.page.is_some()
        && cached.tab_id.as_deref() == tab_id
        && cached.page == conn.page_for(tab_id)
        && (tab_id.is_some() || cached.index == conn.tabs().current_index())
        && cached.yaml.is_some()
    {
        let ctx = parse(&cached, &refs, "cache");
        if !ctx.unverified() {
            return Some(bounded(ctx));
        }
    }
    if !available
        || conn.page_for(tab_id).is_none()
        || tab_id.is_none() && conn.tabs().is_known_empty()
    {
        return Some(unavailable());
    }
    let inspect = async {
        let full = read(conn, owner, tab_id, json!({})).await?;
        let mut ctx = parse(&full, &refs, "snapshot");
        // A native dialog alone cannot establish the page behind it.
        if full.yaml.is_none() && target.name != "browser_handle_dialog" {
            ctx.source = "unavailable".into();
        }
        let stamp = conn.stamp_for(tab_id);
        let mut attempted = Vec::new();
        for (i, &id) in refs.iter().enumerate() {
            if attempted.len() == MAX_TARGETED {
                break;
            }
            if id.is_empty() || ctx.elements[i].found || attempted.contains(&id) {
                continue;
            }
            attempted.push(id);
            let Some(targeted) = read(conn, owner, tab_id, json!({"target":id, "depth":3})).await
            else {
                if !conn.unchanged(&stamp) {
                    return None;
                }
                continue;
            };
            let part = parse(&targeted, &refs, "targeted");
            if !part.elements.iter().any(|e| e.found) {
                continue;
            }
            for (old, new) in ctx.elements.iter_mut().zip(part.elements) {
                if !old.found && new.found {
                    *old = new;
                }
            }
            ctx.source = part.source;
            for line in part.nearby {
                if ctx.nearby.len() == MAX_NEARBY {
                    break;
                }
                if !ctx.nearby.contains(&line) {
                    ctx.nearby.push(line);
                }
            }
            ctx.active = ctx.active.or(part.active);
            ctx.page_title = ctx.page_title.or(part.page_title);
        }
        Some(bounded(ctx))
    };
    Some(
        time::timeout(Duration::from_secs(5), inspect)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(unavailable),
    )
}

#[cfg(test)]
#[path = "inspect_tests.rs"]
mod tests;
