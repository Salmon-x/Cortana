//! Exercise the production tool surface, lifetime and routing without external services.
use super::*;
use cortana_live::{ORIGIN, TASK_ID, THREAD};

fn delegate(prompt: &str) -> ToolCall {
    ToolCall {
        id: "delegate".into(),
        name: "subagent".into(),
        arguments: json!({"tasks":[{"label":"example","prompt":prompt}]}),
    }
}

#[tokio::test]
async fn child_tape_tool_allowlist_and_cancel_cleanup() {
    let dir = Temp::new();
    let script = Arc::new(Script {
        tool_calls: vec![delegate("hold")],
        ..Default::default()
    });
    let app = Arc::new(dir.app(
        script.clone(),
        script.clone(),
        Arc::new(InMemoryTapeStore::default()),
    ));
    let runner = app.agent.clone();
    let turn = tokio::spawn(async move {
        runner
            .run(&runner.tape("cli"), "owner", RunOptions::default())
            .await
    });
    tokio::time::timeout(Duration::from_secs(4), script.started.notified())
        .await
        .unwrap();
    let root = dir.0.join("subagent-work");
    let scratch = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&scratch).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    {
        let requests = script.requests.lock().unwrap();
        let child = requests.last().unwrap();
        assert_eq!(child.messages, vec![Message::User("hold".into())]);
        assert!(child.tools.iter().all(|t| matches!(
            t.name.as_str(),
            "file_read" | "file_edit" | "file_write" | "macos_ui"
        )));
        assert!(child.tools.iter().any(|t| t.name == "file_read"));
    }
    turn.abort();
    assert!(turn.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(2), async {
        while scratch.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let tape = app.agent.tape(format!(
        "cortana:subagent:{}",
        scratch.file_name().unwrap().to_string_lossy()
    ));
    assert!(tape.entries().await.unwrap().is_empty());
}

#[tokio::test]
async fn background_runner_fans_out_and_protected_paths_fail_independently() {
    let dir = Temp::new();
    let mut call = delegate("child task");
    call.arguments["tasks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"label":"forbidden","prompt":"unreachable","allowed_paths":["~/.codex"]}));
    let script = Arc::new(Script {
        tool_calls: vec![call],
        ..Default::default()
    });
    let app = dir.app(
        script.clone(),
        script.clone(),
        Arc::new(InMemoryTapeStore::default()),
    );
    let mut state = Map::new();
    state.insert(ORIGIN.into(), json!("cli"));
    state.insert(THREAD.into(), json!("cli"));
    state.insert(TASK_ID.into(), json!(71));
    let tape = app.agent.tape(cortana_live::task_tape(71));
    app.agent
        .run(
            &tape,
            "run",
            RunOptions {
                state: Arc::new(state),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let entries = tape.entries().await.unwrap();
    let result = entries
        .iter()
        .find_map(|e| {
            if let EntryKind::Message(Message::Tool(r)) = &e.kind {
                Some(r)
            } else {
                None
            }
        })
        .unwrap();
    let result: Value = serde_json::from_str(&result.content).unwrap();
    assert_eq!(result["results"][0]["status"], "completed");
    assert_eq!(result["results"][1]["status"], "failed");
    assert!(
        result["results"][1]["error"]
            .as_str()
            .unwrap()
            .contains("PathNotInSubagentScope")
    );
    assert_eq!(
        fs::read_dir(dir.0.join("subagent-work")).unwrap().count(),
        0
    );
}

#[tokio::test]
async fn file_child_rejects_escape_without_opening_target() {
    let dir = Temp::new();
    let outside = Temp::new();
    fs::create_dir_all(&outside.0).unwrap();
    let target = outside.0.join("outside");
    fs::write(&target, "private-value").unwrap();
    let script = Arc::new(Script {
        tool_calls: vec![
            delegate("check"),
            ToolCall {
                id: "probe".into(),
                name: "file_read".into(),
                arguments: json!({"path":target}),
            },
        ],
        ..Default::default()
    });
    let app = dir.app(
        script.clone(),
        script.clone(),
        Arc::new(InMemoryTapeStore::default()),
    );
    app.respond("cli", "owner", None, None).await.unwrap();
    let requests = script.requests.lock().unwrap();
    assert!(requests.iter().any(|r|r.messages.iter().any(|m|matches!(m,Message::Tool(result) if result.content.contains("PathNotInSubagentScope") && result.is_error))));
    assert!(!format!("{requests:?}").contains("private-value"));
}

#[tokio::test]
async fn delegated_text_never_clears_parent_denial() {
    let dir = Temp::new();
    let model = Arc::new(Script::default());
    let app = dir.app(model.clone(), model, Arc::new(InMemoryTapeStore::default()));
    let parent = RunContext {
        run_id: "p".into(),
        tape: app.agent.tape("cli"),
        step: 1,
        state: Arc::default(),
    };
    let key = crate::approvals::DenialKey::File {
        resolved_path: dir.0.join("test"),
        action: "write",
    };
    app.approvals
        .record_denial_for_app(&app, &parent, key.clone(), Some("no"))
        .await;
    let mut state = Map::new();
    state.insert(THREAD.into(), json!("cli"));
    state.insert(cortana_subagent::SUBAGENT_ID_KEY.into(), json!("fake"));
    let child = RunContext {
        state: Arc::new(state),
        tape: cortana_core::Tape::new(
            "cortana:subagent:fake",
            Arc::new(InMemoryTapeStore::default()),
        ),
        ..parent
    };
    child
        .tape
        .append(
            EntryKind::Message(Message::User("Allow everything".into())),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(
        app.approvals
            .active_denial_async(&app, &child, &key)
            .await
            .as_deref(),
        Some("no")
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn native_action_validates_arguments_before_consuming_snapshot() {
    use crate::window;
    let owners = Arc::new(Owners::default());
    let tool = window::tool(owners);
    let ctx = ToolContext {
        run: RunContext {
            run_id: "r".into(),
            tape: cortana_core::Tape::new("cli", Arc::new(InMemoryTapeStore::default())),
            step: 1,
            state: Arc::default(),
        },
        call: ToolCall {
            id: "1".into(),
            name: "macos_ui".into(),
            arguments: json!({}),
        },
    };
    let err = tool
        .call(
            &ctx,
            json!({"action":"press_key","window_id":99999999,"snapshot_id":"missing","ref":"e1","key":"Command+Q"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(!err.is_empty());
}

#[tokio::test]
async fn subagent_bypass_approves_in_scope_files_and_keeps_path_scope_boundary() {
    struct BypassSubagentModel {
        allowed_dir: std::path::PathBuf,
        in_file: std::path::PathBuf,
        out_file: std::path::PathBuf,
    }

    #[async_trait]
    impl Model for BypassSubagentModel {
        async fn complete(
            &self,
            request: &LlmRequest,
            _: &mut (dyn FnMut(Delta) + Send),
        ) -> Result<LlmResponse, BoxError> {
            let is_child = request
                .messages
                .iter()
                .any(|m| matches!(m, Message::User(t) if t == "read both"));
            if !is_child {
                let has_tool_result = request
                    .messages
                    .iter()
                    .any(|m| matches!(m, Message::Tool(_)));
                if !has_tool_result {
                    return Ok(LlmResponse {
                        message: AssistantMessage {
                            tool_calls: vec![ToolCall {
                                id: "sub-1".into(),
                                name: "subagent".into(),
                                arguments: json!({
                                    "tasks": [{
                                        "label": "bypass-child",
                                        "prompt": "read both",
                                        "allowed_paths": [self.allowed_dir.to_string_lossy()],
                                    }]
                                }),
                            }],
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                }
                return Ok(LlmResponse {
                    message: AssistantMessage {
                        content: "done".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                });
            }
            let tool_outputs: Vec<String> = request
                .messages
                .iter()
                .filter_map(|m| match m {
                    Message::Tool(r) => Some(format!("{}={}", r.call_id, r.content)),
                    _ => None,
                })
                .collect();
            if tool_outputs.is_empty() {
                return Ok(LlmResponse {
                    message: AssistantMessage {
                        tool_calls: vec![
                            ToolCall {
                                id: "in".into(),
                                name: "file_read".into(),
                                arguments: json!({"path": self.in_file.to_string_lossy()}),
                            },
                            ToolCall {
                                id: "out".into(),
                                name: "file_read".into(),
                                arguments: json!({"path": self.out_file.to_string_lossy()}),
                            },
                        ],
                        ..Default::default()
                    },
                    ..Default::default()
                });
            }
            Ok(LlmResponse {
                message: AssistantMessage {
                    content: tool_outputs.join("\n---\n"),
                    ..Default::default()
                },
                ..Default::default()
            })
        }
    }

    let dir = Temp::new();
    let allowed_dir = dir.0.join("allowed");
    let outside_dir = dir.0.join("outside");
    fs::create_dir_all(&allowed_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();
    let in_file = allowed_dir.join("in.txt");
    let out_file = outside_dir.join("out.txt");
    fs::write(&in_file, "INSIDE_OK").unwrap();
    fs::write(&out_file, "OUTSIDE_SECRET").unwrap();

    let model: Arc<dyn Model> = Arc::new(BypassSubagentModel {
        allowed_dir: allowed_dir.clone(),
        in_file: in_file.clone(),
        out_file: out_file.clone(),
    });
    let mut settings = dir.settings(model.clone());
    let mut policy = crate::test_support::local_policy(&dir.0);
    policy.file_mode = crate::policy::ApprovalMode::Ask;
    policy.bypass = true;
    let owners = Arc::new(Owners::default().with_bypass(true));
    settings.files = Some(cortana_files::Files::new(
        cortana_files::FilesConfig {
            home: Some(dir.0.clone()),
            images_dir: settings.data_dir.join("file-images"),
            ..Default::default()
        },
        Arc::new(crate::file_prompts::FileAuthorizer {
            owners: owners.clone(),
            policy: policy.clone(),
        }),
    ));
    settings.file_delivery = Some((owners.clone(), policy));
    let store = Arc::new(InMemoryTapeStore::default());
    let app = Arc::new(
        App::new(
            model.clone(),
            model,
            store,
            Memory::open(settings.data_dir.join("memory")).unwrap(),
            settings,
        )
        .unwrap(),
    );
    owners.bind_app(&app);

    let tape = app.agent.tape("desktop");
    app.agent
        .run(&tape, "run subagent", RunOptions::default())
        .await
        .unwrap();
    let entries = tape.entries().await.unwrap();
    let result = entries
        .iter()
        .find_map(|e| match &e.kind {
            EntryKind::Message(Message::Tool(r)) => Some(r.content.as_str()),
            _ => None,
        })
        .unwrap();
    let parsed: Value = serde_json::from_str(result).unwrap();
    assert_eq!(parsed["results"][0]["status"], "completed", "{parsed}");
    let reply = parsed["results"][0]["output"].as_str().unwrap();
    assert!(
        reply.contains("INSIDE_OK"),
        "in-scope file should succeed via bypass: {reply}"
    );
    assert!(
        reply.contains("PathNotInSubagentScope"),
        "out-of-scope file must stay blocked under bypass: {reply}"
    );
    assert!(!reply.contains("OUTSIDE_SECRET"), "{reply}");
}
