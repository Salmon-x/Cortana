//! Shared authorization helpers for denial persistence and canonical request keys.

use cortana_core::RunContext;
use cortana_files::{ApprovalRequest as FileApprovalRequest, FileAction};
use serde_json::Value;

use crate::{approvals::DenialKey, claude_prompts::Owners};

/// Audit basis recorded whenever an authorization request is auto-approved by global `bypass = true`.
pub(crate) const BYPASS_BASIS: &str = "bypass";

/// The source of an authorization that can avoid an owner prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthSource {
    /// Explicit top-level global bypass switch (`bypass = true`).
    Bypass,
    /// A configured allow rule or global allow mode.
    GlobalConfig,
    /// A resource created and owned by the assistant.
    AssistantOwnedResource,
    /// A grant limited to the current task or topic.
    CurrentTaskScope,
    /// An explicit trusted owner standing grant.
    OwnerStandingGrant,
    /// A low-risk operation screened by Cortana.
    CortanaScreenedRoutine,
}

impl AuthSource {
    /// Return the audit basis for this authorization source.
    pub(crate) const fn basis(self) -> &'static str {
        let _all_sources = [
            Self::Bypass,
            Self::GlobalConfig,
            Self::AssistantOwnedResource,
            Self::CurrentTaskScope,
            Self::OwnerStandingGrant,
            Self::CortanaScreenedRoutine,
        ];
        match self {
            Self::Bypass => BYPASS_BASIS,
            Self::GlobalConfig => "allow_all",
            Self::AssistantOwnedResource => "browser_tab",
            Self::CurrentTaskScope => "owner_topic",
            Self::OwnerStandingGrant => "owner_standing",
            Self::CortanaScreenedRoutine => "routine",
        }
    }
}

/// The stable result returned when a denied request is retried without new owner instructions.
pub(crate) fn denial_message(note: Option<&str>) -> String {
    let mut message = String::from(
        "主人已拒绝同一操作。请停止重试，不要通过修改参数或切换页面重新请求，等待主人给出新的指示。",
    );
    if let Some(note) = note.map(str::trim).filter(|note| !note.is_empty()) {
        message.push_str(" 主人备注：");
        message.push_str(note);
    }
    message
}

/// Canonical JSON used for stable request identities across argument key reorderings.
pub(crate) fn canonical_json(value: &Value) -> String {
    fn sort(value: &Value) -> Value {
        match value {
            Value::Object(fields) => {
                let mut fields = fields.iter().collect::<Vec<_>>();
                fields.sort_unstable_by_key(|(key, _)| *key);
                Value::Object(
                    fields
                        .into_iter()
                        .map(|(key, value)| (key.clone(), sort(value)))
                        .collect(),
                )
            }
            Value::Array(values) => Value::Array(values.iter().map(sort).collect()),
            value => value.clone(),
        }
    }
    sort(value).to_string()
}

/// Check the shared denial ledger before an approval surface is opened.
pub(crate) async fn active_denial(
    owners: &Owners,
    run: &RunContext,
    key: &DenialKey,
) -> Option<String> {
    let app = owners.app()?;
    app.approvals
        .active_denial_async(&app, run, key)
        .await
        .map(|note| denial_message(Some(&note)))
}

/// Record an owner refusal for both deferred and blocking approval paths.
pub(crate) async fn record_denial(
    owners: &Owners,
    run: &RunContext,
    key: DenialKey,
    note: Option<&str>,
) {
    if let Some(app) = owners.app() {
        app.approvals
            .record_denial_for_app(&app, run, key, note)
            .await;
    }
}

/// Build the file denial key for an already-resolved file approval request.
pub(crate) fn file_key(request: &FileApprovalRequest<'_>) -> DenialKey {
    DenialKey::File {
        resolved_path: request.resolved_path.to_owned(),
        action: match request.action {
            FileAction::Read { .. } => "read",
            FileAction::Write { .. } => "write",
            FileAction::Edit { .. } => "edit",
        },
    }
}
