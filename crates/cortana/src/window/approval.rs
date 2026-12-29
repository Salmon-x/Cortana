use super::*;
use crate::{
    approvals::{DenialKey, TopicScope},
    claude_prompts::{
        ApprovalChoice, ApprovalOptions, Destination, Owners,
        format::{Body, Format},
        html_approval_with, terminal_approval,
    },
};

pub(super) async fn authorize(
    owners: &Owners,
    run: &RunContext,
    w: &Window,
    action: &str,
) -> Result<(), String> {
    if !owners.is_run_authorized(run).await {
        return Err("Authorization revoked.".into());
    }
    let key = DenialKey::Application(w.pid, w.app_name.clone());
    if let Some(reason) = owners.active_denial(run, &key).await {
        return Err(reason);
    }
    if owners.bypass() {
        let _ = run
            .tape
            .event(
                "macos_ui",
                serde_json::json!({
                    "app": w.app_name,
                    "pid": w.pid,
                    "window_id": w.window_id,
                    "action": action,
                    "basis": crate::policy::authorization::BYPASS_BASIS,
                }),
            )
            .await;
        return Ok(());
    }
    if owners
        .app()
        .is_some_and(|app| app.approvals.app_allowed(run, w.pid, &w.app_name))
    {
        return Ok(());
    }
    let (channel, destination) = owners
        .resolve_destination_with_channel(run)
        .await
        .ok_or("Owner unavailable.")?;
    let format = match &destination {
        Destination::Html(_) => Format::Html,
        Destination::Terminal(_) => Format::Plain,
    };
    let mut body = Body::start(format, &crate::subagents::title(run, "后台窗口操作请求"));
    body.line(&format!("应用 {}（PID {}）", w.app_name, w.pid), 500);
    body.line(&format!("窗口 {} · {}", w.window_id, w.title), 600);
    body.line(&format!("操作 {action}"), 180);
    body.line(
        "本话题允许此应用将允许当前话题或任务继续操作该进程的窗口。",
        300,
    );
    let context = owners.prompt_context(run).await;
    let _guard = owners.blocking_approval_guard(run);
    let decision = owners
        .dedup_blocking(run, key.clone(), || async {
            let options = ApprovalOptions::Application;
            match destination {
                Destination::Html(surface) => {
                    html_approval_with(
                        owners,
                        run,
                        surface,
                        &body.text,
                        "回复文字以拒绝。",
                        options,
                        &context,
                        |_| {},
                    )
                    .await
                }
                Destination::Terminal(t) => {
                    terminal_approval(t, body.text, "输入编号或回复文字拒绝。", options).await
                }
            }
            .map_err(|e| e.to_string())
        })
        .await?;
    match &decision {
        ApprovalChoice::Deny(note) => {
            owners.record_denial(run, key, note.as_deref()).await;
            return Err("Owner denied this application.".into());
        }
        ApprovalChoice::Allow | ApprovalChoice::AllowTopic => owners.record_topic_choice(
            run,
            &channel,
            &decision,
            Some(TopicScope::Application(w.pid, w.app_name.clone())),
        ),
        _ => return Err("Invalid application grant.".into()),
    }
    if !owners.is_run_authorized(run).await {
        return Err("Authorization revoked.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cortana_core::{EntryKind, InMemoryTapeStore, Tape};
    use serde_json::{Map, json};

    use super::*;

    fn test_window() -> Window {
        Window {
            window_id: 4242,
            pid: 9001,
            app_name: "SyntheticApp".into(),
            title: "Synthetic Window".into(),
            bounds: [0.0, 0.0, 800.0, 600.0],
        }
    }

    fn test_run() -> RunContext {
        RunContext {
            run_id: "test-macos-ui".into(),
            tape: Tape::new("desktop", Arc::new(InMemoryTapeStore::default())),
            state: Arc::new(Map::new()),
            step: 1,
        }
    }

    #[tokio::test]
    async fn bypass_approves_macos_ui_with_audit_event_and_honors_active_denial() {
        let dir = crate::test_support::Temp::new();
        let w = test_window();
        let run = test_run();
        let (owners, _app) = crate::test_support::bound_owners(&dir.0, true);

        authorize(&owners, &run, &w, "click").await.unwrap();
        let events: Vec<_> = run
            .tape
            .entries()
            .await
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EntryKind::Event { name, data } if name == "macos_ui" => Some(data),
                _ => None,
            })
            .collect();
        assert_eq!(
            events,
            vec![json!({
                "app": "SyntheticApp",
                "pid": 9001,
                "window_id": 4242,
                "action": "click",
                "basis": "bypass",
            })]
        );

        // Active owner denial still blocks under bypass.
        owners
            .record_denial(
                &run,
                DenialKey::Application(w.pid, w.app_name.clone()),
                Some("不要动这个应用"),
            )
            .await;
        let denied = authorize(&owners, &run, &w, "click").await.unwrap_err();
        assert!(denied.contains("不要动这个应用"), "{denied}");

        // With bypass disabled and no connected owner channel, authorize cannot auto-approve.
        let off = Owners::default();
        let run_off = test_run();
        let err = authorize(&off, &run_off, &w, "click").await.unwrap_err();
        assert!(err.contains("Owner unavailable"), "{err}");
    }
}
