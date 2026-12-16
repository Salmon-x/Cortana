//! Prepare model input without changing the arguments sent back to Claude Code.
use std::sync::LazyLock;

use cortana_claude_code::Permission;
use regex::{Captures, Regex};
use serde_json::{Value, json};

use super::Category;
use crate::policy::{judge::sanitize_review_reason, paths::invisible};

const MASK: &str = "[REDACTED]";
const PREVIEW: usize = 12 * 1024;

fn sensitive(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "token"
            | "api_key"
            | "apikey"
            | "key"
            | "secret"
            | "password"
            | "passwd"
            | "auth"
            | "sig"
            | "signature"
            | "access_token"
            | "refresh_token"
            | "client_secret"
            | "session"
            | "cookie"
            | "authorization"
            | "x-api-key"
    )
}

/// Redact before excerpting so that a cut cannot expose the tail of a secret.
/// Keep the original spelling and order of ordinary query parameters.
pub(super) fn redact(text: &str) -> String {
    static PEM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)-----BEGIN[ \t]+(?:[a-z0-9-]+[ \t]+)*PRIVATE[ \t]+KEY-----.*?(?:-----END[ \t]+(?:[a-z0-9-]+[ \t]+)*PRIVATE[ \t]+KEY-----|\z)").unwrap()
    });
    static USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"://[^\s/?#<>"']+@"#).unwrap());
    static PARAM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"([?&#])([^\s?&#=<>"']+)=([^\s&#<>"'，。；、）]*)"#).unwrap()
    });
    static CURL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?im)(\bcurl\b[^\n]*?[ \t](?:-[a-z]*u[ \t]*|--user(?:=|[ \t]+)))(?:"[^"\n]*"|'[^'\n]*'|[^\s，。；、）]+)"#,
        ).unwrap()
    });
    static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?imx)
        (?-u:\b)(?:cookie["']?[\x20\t]*:|authorization["']?[\x20\t]*[:=][\x20\t]*digest\b)[^\n]*
        | (?-u:\b)(?:sk-|ghp_|gho_|github_pat_|glpat-|xoxb-|xoxp-|AKIA|AIza)[a-z0-9_-]+
        | (?P<name>
            (?-u:\b)(?:[a-z0-9_]+_)?(?:api[_-]?key|x-api-key|token|secret|password|passwd|authorization|cookie)
            ["']?[\x20\t]*[:=][\x20\t]*(?:(?:bearer|basic|token)[\x20\t]+)?
            | (?-u:\b)bearer[\x20\t]+
        ) (?:"[^"\n]*"|'[^'\n]*'|[^\s&\#,，。；、）]+)
    "#).unwrap()
    });
    let text = PEM.replace_all(text, MASK);
    let text = USER.replace_all(&text, "://[REDACTED]@");
    let text = PARAM.replace_all(&text, |c: &Captures<'_>| {
        let key = url::form_urlencoded::parse(c[2].as_bytes()).next();
        if key.is_some_and(|(key, _)| sensitive(&key)) {
            format!("{}{}={MASK}", &c[1], &c[2])
        } else {
            c[0].to_owned()
        }
    });
    let text = CURL.replace_all(&text, "$1[REDACTED]");
    CREDENTIAL
        .replace_all(&text, "$name[REDACTED]")
        .into_owned()
}

/// Join invisible splits in owner evidence before masking credentials.
pub(super) fn owner_text(text: &str) -> String {
    redact(
        &text
            .chars()
            .filter(|&c| !invisible(c) || matches!(c, '\n' | '\t'))
            .collect::<String>(),
    )
}

/// Sanitize a single line before persisting it or returning it to the child.
pub(super) fn reason(text: &str) -> Option<String> {
    sanitize_review_reason(&owner_text(text))
}

/// Bound a UTF-8 string by bytes, preserving both ends.
pub(super) fn excerpt(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    const GAP: &str = "\n…\n";
    let half = limit.saturating_sub(GAP.len()) / 2;
    let head = &text[..text.floor_char_boundary(half)];
    let tail = &text[text.ceil_char_boundary(text.len() - half)..];
    format!("{head}{GAP}{tail}")
}

/// Mask structured fields before serializing nested inputs and path summaries.
pub(super) fn redacted(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(redact(s)),
        Value::Array(items) => Value::Array(items.iter().map(redacted).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| {
                    let value = if sensitive(key) {
                        json!(MASK)
                    } else {
                        redacted(value)
                    };
                    (redact(key), value)
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

fn bounded(value: Value, limit: usize) -> (Value, bool) {
    let text = value.to_string();
    if text.len() <= limit {
        (value, false)
    } else {
        (
            json!({"preview":excerpt(&text, limit),"bytes":text.len()}),
            true,
        )
    }
}

/// Keep file names and change sizes visible even for very large source edits.
fn write(raw: &Value) -> (Value, bool) {
    let mut bytes = 0;
    let mut lines = 0;
    let edits = raw["edits"]
        .as_array()
        .map_or(std::slice::from_ref(raw), Vec::as_slice);
    for edit in edits {
        for key in ["content", "old_string", "new_string", "new_source"] {
            if let Some(text) = edit[key].as_str() {
                bytes += text.len();
                lines += text.lines().count();
            }
        }
    }
    let (mut value, truncated) = bounded(redacted(raw), PREVIEW);
    if truncated {
        for key in ["file_path", "notebook_path", "path"] {
            if let Some(path) = raw.get(key) {
                value[key] = redacted(path);
            }
        }
    }
    value["bytes"] = json!(bytes);
    value["lines"] = json!(lines);
    (value, truncated)
}

/// Return a redacted preview and whether any of the operation was omitted.
pub(super) fn preview(request: &Permission) -> (Value, bool) {
    let args = &request.input;
    match request.tool.as_str() {
        "Bash" => {
            let command = redact(args["command"].as_str().unwrap_or_default());
            let limit = 16 * 1024;
            (
                json!({"command":excerpt(&command, limit)}),
                command.len() > limit,
            )
        }
        "ExitPlanMode" => {
            let plan = redact(args["plan"].as_str().unwrap_or_default());
            let limit = 24 * 1024;
            let mut input = json!({"plan":excerpt(&plan, limit)});
            let mut truncated = plan.len() > limit;
            if let Some(prompts) = args.get("allowedPrompts") {
                let (summary, shortened) = bounded(redacted(prompts), 4096);
                input["allowedPrompts"] = summary;
                truncated |= shortened;
            }
            (input, truncated)
        }
        _ if Category::of(&request.tool) == Category::WriteLocal => write(args),
        _ => bounded(redacted(args), PREVIEW),
    }
}
