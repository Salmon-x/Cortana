//! Shared credential filters for model input and learned notes.
use regex::{Captures, Regex};
use std::sync::LazyLock;

use super::paths::invisible;

pub(super) const MASK: &str = "[REDACTED]";

pub(super) fn sensitive(name: &str) -> bool {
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

static PEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)-----BEGIN[ \t]+(?:[a-z0-9-]+[ \t]+)*PRIVATE[ \t]+KEY-----.*?(?:-----END[ \t]+(?:[a-z0-9-]+[ \t]+)*PRIVATE[ \t]+KEY-----|\z)").unwrap()
});
static USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"://[^\s/?#<>"']+@"#).unwrap());
static PARAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([?&#])([^\s?&#=<>"']+)=([^\s&#<>"'，。；、）]*)"#).unwrap());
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

pub(super) fn visible(text: &str) -> String {
    text.chars()
        .filter(|&c| !invisible(c) || matches!(c, '\n' | '\t'))
        .collect()
}

/// Remove credentials before clipping or returning text to a model.
pub(crate) fn redact_secrets(text: &str) -> String {
    let masked = mask(text);
    if masked
        .chars()
        .any(|c| invisible(c) && !matches!(c, '\n' | '\t'))
    {
        let joined = mask(&visible(text));
        if joined != visible(&masked) {
            return joined;
        }
    }
    masked
}

fn mask(text: &str) -> String {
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

/// Recognize raw values directly. Repeated masking and invisible characters
/// alone must never turn an existing placeholder into a credential.
pub(crate) fn contains_secret(text: &str) -> bool {
    let text = visible(text);
    let raw = |s: &str| s.trim_matches(['"', '\'', '。', '.', ',', ';', ')', ' ', '\x60']) != MASK;
    PEM.is_match(&text)
        || USER
            .find_iter(&text)
            .any(|m| m.as_str() != "://[REDACTED]@")
        || PARAM.captures_iter(&text).any(|c| {
            raw(&c[3])
                && url::form_urlencoded::parse(c[2].as_bytes())
                    .next()
                    .is_some_and(|(key, _)| sensitive(&key))
        })
        || CURL.captures_iter(&text).any(|c| raw(&c[0][c[1].len()..]))
        || CREDENTIAL.captures_iter(&text).any(|c| {
            let value = match c.name("name") {
                Some(name) => &c[0][name.as_str().len()..],
                None => c[0].split_once(':').map_or(&c[0], |(_, v)| v),
            };
            raw(value)
        })
}
