use pulldown_cmark::{Event, Parser, Tag};

use crate::{PROCEDURES_PREFIX, notes::is_skill_path, parse_markdown_heading};

const SKILL: &[&str] = &["Keywords", "Applicability", "Core Method", "Verification"];
const PROCEDURE: &[&str] = &[
    "Keywords",
    "Trigger",
    "Goal",
    "Steps",
    "Verification",
    "Fallback",
    "Do Not",
];

// Match a heading or a label at the start of a line, never a mention in prose.
fn field(line: &str, skill: bool) -> Option<&'static str> {
    let line = line.trim();
    let heading = parse_markdown_heading(line);
    let label = heading
        .unwrap_or(line)
        .trim_start_matches(['-', '*', '+', '_', ' ']);
    let name = match label.split_once([':', '：']) {
        Some((name, _)) => name,
        None if heading.is_some() => label,
        None => return None,
    };
    let name = name
        .split(['(', '（'])
        .next()?
        .trim_matches(['*', '_', ' ', '#'])
        .to_ascii_lowercase();
    let normalized = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match_field(&normalized, skill)
}

fn match_field(name: &str, skill: bool) -> Option<&'static str> {
    if let Some(exact) = match_single_field(name, skill) {
        return Some(exact);
    }
    for separator in [" & ", " / ", " and ", " + ", "&", "/", "与", "及", "和"] {
        if let Some((left, right)) = name.split_once(separator) {
            let left = left.trim();
            let right = right.trim();
            if let Some(hit) = match_single_field(left, skill) {
                if right.chars().count() <= 24 {
                    return Some(hit);
                }
            } else if let Some(hit) = match_single_field(right, skill)
                && left.chars().count() <= 24
            {
                return Some(hit);
            }
        }
    }
    None
}

fn match_single_field(name: &str, skill: bool) -> Option<&'static str> {
    Some(match name {
        "keywords" | "关键词" | "检索关键词" => "Keywords",
        "applicability" | "适用场景" | "适用范围" | "when to use" => "Applicability",
        "步骤" if skill => "Core Method",
        "core method" | "核心方法" | "method" | "方法" | "commands" | "常用命令" => {
            "Core Method"
        }
        "trigger" | "触发条件" | "触发场景" => "Trigger",
        "goal" | "目标" | "预期目标" => "Goal",
        "steps" | "步骤" | "执行步骤" | "tool priority" | "工具优先级" => "Steps",
        "verification" | "verification checks" | "验证" | "验证方式" | "验证方法" | "验收" => {
            "Verification"
        }
        "fallback" | "兜底" | "失败兜底" | "降级兜底" => "Fallback",
        "do not" | "禁止" | "禁止事项" | "注意事项" => "Do Not",
        _ => return None,
    })
}

// A copied example inside a code block does not supply a page's own fields.
fn prose(text: &str) -> impl Iterator<Item = &str> {
    let blocks = Parser::new(text)
        .into_offset_iter()
        .filter_map(|(event, span)| {
            matches!(event, Event::Start(Tag::CodeBlock(_))).then_some(span)
        });
    let mut start = 0;
    blocks
        .chain(std::iter::once(text.len()..text.len()))
        .flat_map(move |block| {
            let lines = text[start..block.start].lines();
            start = block.end;
            lines
        })
}

pub(super) fn keywords(text: &str) -> Option<String> {
    let mut lines = prose(text);
    let label = lines.find(|line| field(line, false) == Some("Keywords"))?;
    let empty_value = label
        .split_once([':', '：'])
        .is_none_or(|(_, rest)| rest.trim().is_empty());
    if empty_value
        && let Some(value) = lines.find(|line| !line.trim().is_empty())
        && parse_markdown_heading(value.trim()).is_none()
    {
        return Some(format!("{}: {value}", label.trim_end_matches([':', '：'])));
    }
    Some(label.to_owned())
}

/// Required fields absent from a skill or procedure page. Category indexes are exempt.
pub fn missing_fields(path: &str, text: &str) -> Vec<&'static str> {
    let required = if path.ends_with("/INDEX.md") {
        return Vec::new();
    } else if path.starts_with(PROCEDURES_PREFIX) {
        PROCEDURE
    } else if is_skill_path(path) {
        SKILL
    } else {
        return Vec::new();
    };
    let mut missing = required.to_vec();
    let skill = is_skill_path(path);
    for name in prose(text).filter_map(|line| field(line, skill)) {
        missing.retain(|&item| item != name);
        if missing.is_empty() {
            break;
        }
    }
    missing
}
