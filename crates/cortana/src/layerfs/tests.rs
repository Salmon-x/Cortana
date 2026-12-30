//! Unit, stubbed-integration, and real-LayerFS verification tests.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use cortana_claude_code::{
    Approval as ClaudeApproval, Approver as ClaudeApprover, ClaudeCode, ClaudeCodeConfig,
    OwnerWait as ClaudeOwnerWait, Permission as ClaudePermission, Question as ClaudeQuestion,
    SessionInfo as ClaudeSessionInfo,
};
use cortana_codex::{
    Approval as CodexApproval, Approver as CodexApprover, Codex, CodexConfig,
    OwnerWait as CodexOwnerWait, Permission as CodexPermission, Question as CodexQuestion,
    SessionInfo as CodexSessionInfo,
};
use cortana_core::{
    BoxError, Delta, Hook, InMemoryTapeStore, LlmRequest, LlmResponse, Model, RunContext, Tape,
    TapeStore, ToolCall, ToolDecision, ToolResult,
};
use serde_json::{Map, Value, json};

use crate::{
    app::AppSettings,
    claude_prompts::Owners,
    code_agents::{CodeAgentDispatcher, CodeAgentId},
    config::Config,
    desktop,
    policy::{ApprovalMode, LocalPolicy},
    test_support::{Temp, local_policy},
    tool_policy::ToolPolicy,
};

use super::{
    LayerfsConfig, LayerfsManager,
    deliver::{
        ConflictKind, PlannedOp, apply_delivery_ops, create_delivery_backup,
        rollback_pending_delivery,
    },
    stage::{IgnoreMatcher, inspect_manifest_entry, stage_source},
    store::{Ledger, WorkspaceState},
    validate_mount_root,
};

struct NoopModel;
#[async_trait::async_trait]
impl Model for NoopModel {
    async fn complete(
        &self,
        _: &LlmRequest,
        _: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<LlmResponse, BoxError> {
        Ok(LlmResponse::default())
    }
}

struct NoopClaudeApprover;
#[async_trait::async_trait]
impl ClaudeApprover for NoopClaudeApprover {
    async fn approve(
        &self,
        _: &cortana_core::ToolContext,
        _: &ClaudeSessionInfo,
        _: &ClaudePermission,
        _: &mut ClaudeOwnerWait,
    ) -> ClaudeApproval {
        ClaudeApproval::Allow
    }
    async fn answer(
        &self,
        _: &cortana_core::ToolContext,
        _: &ClaudeSessionInfo,
        _: &ClaudeQuestion,
        _: &mut ClaudeOwnerWait,
    ) -> Option<String> {
        None
    }
}

struct NoopCodexApprover;
#[async_trait::async_trait]
impl CodexApprover for NoopCodexApprover {
    async fn approve(
        &self,
        _: &cortana_core::ToolContext,
        _: &CodexSessionInfo,
        _: &CodexPermission,
        _: &mut CodexOwnerWait,
    ) -> CodexApproval {
        CodexApproval::Allow
    }
    async fn answer(
        &self,
        _: &cortana_core::ToolContext,
        _: &CodexSessionInfo,
        _: &CodexQuestion,
        _: &mut CodexOwnerWait,
    ) -> Option<String> {
        None
    }
}

fn task_run_context(store: Arc<dyn TapeStore>) -> RunContext {
    let mut state = Map::new();
    state.insert(cortana_live::TASK_ID.into(), json!(1));
    state.insert(cortana_live::ORIGIN.into(), json!("desktop"));
    state.insert(cortana_live::THREAD.into(), json!("desktop"));
    RunContext {
        run_id: "run-layerfs-test".into(),
        tape: Tape::new(cortana_live::task_tape(1), store),
        state: Arc::new(state),
        step: 1,
    }
}

fn make_bypass_manager(root: &Path, command: PathBuf, enabled: bool) -> LayerfsManager {
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let mount_root = root.join("mounts");
    let cfg = LayerfsConfig {
        enabled,
        command,
        root: data_dir.join("layerfs").join("store"),
        mount_root,
    };
    let mut policy: LocalPolicy = local_policy(root);
    policy.bypass = true;
    policy.file_mode = ApprovalMode::Allow;
    let owners = Arc::new(Owners::default().with_bypass(true));
    LayerfsManager::new(cfg, &data_dir, policy, owners)
}

fn make_app_settings(root: &Path, layerfs: Option<LayerfsManager>) -> AppSettings {
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let claude = ClaudeCode::open(
        ClaudeCodeConfig {
            command: "claude".into(),
            args: Vec::new(),
            sessions_path: data_dir.join("claude-code-sessions.json"),
        },
        Arc::new(NoopClaudeApprover),
    )
    .unwrap();
    let codex = Codex::new(
        CodexConfig {
            command: "codex".into(),
            args: Vec::new(),
            sessions_path: data_dir.join("codex-sessions.json"),
        },
        Arc::new(NoopCodexApprover),
    )
    .unwrap();
    AppSettings {
        data_dir: data_dir.clone(),
        context_tokens: 64_000,
        compact_model: Arc::new(NoopModel),
        compact_timeout: std::time::Duration::from_secs(5),
        max_steps: None,
        persona: String::new(),
        live: cortana_live::LiveConfig {
            tasks_path: data_dir.join("tasks.json"),
            offset: cortana_live::UtcOffset::default(),
            idle: std::time::Duration::ZERO,
            retry: cortana_live::TaskRetryPolicy::default(),
        },
        configured_default: Some(CodeAgentId::ClaudeCode),
        claude_code: Some(claude),
        shell_approval: None,
        claude_code_approval: Some(crate::config::ClaudeCodeApproval::Auto),
        codex: Some(codex),
        codex_approval: Some(crate::config::ClaudeCodeApproval::Auto),
        layerfs,
        files: None,
        file_delivery: None,
        shell: None,
        mcp: None,
        skills: cortana_skills::Skills::open(
            cortana_skills::SkillsConfig {
                dir: root.join("skills"),
                records: root.join("skills.json"),
                git: "git".into(),
            },
            Arc::new(NoopModel),
        )
        .unwrap(),
        home: Some(root.to_path_buf()),
        ask: None,
    }
}

#[test]
fn config_defaults_layerfs_off_validates_mount_root_and_roundtrips_settings_edits() {
    let dir = Temp::new();
    let cfg_path = dir.0.join("config.toml");
    let base_toml = "# keep header comment\n\n[model]\nname = \"gpt-5.4\"\n";
    fs::write(&cfg_path, base_toml).unwrap();

    let cfg = Config::parse_at(base_toml, &cfg_path, false).unwrap();
    assert!(!cfg.layerfs.enabled);
    assert_eq!(cfg.layerfs.command, PathBuf::from("layerfs"));

    // Desktop status always includes features.code_agent.layerfs and never leaks command path.
    let status = desktop::status(&cfg_path, &cfg).unwrap();
    let layerfs_feat = &status["features"]["code_agent"]["layerfs"];
    assert_eq!(layerfs_feat["enabled"], json!(false));
    assert!(layerfs_feat.get("command").is_none());
    assert!(layerfs_feat["platform_supported"].is_boolean());

    // Mount root inside data_dir must be rejected.
    let inside = dir.0.join("data/mounts");
    let err = validate_mount_root(
        &inside,
        &dir.0.join("data"),
        &cfg_path,
        &cfg.local_policy.paths,
    )
    .unwrap_err();
    assert!(err.contains("outside data_dir"), "unexpected err: {err}");

    // Explicit enabled config parses cleanly when mount_root is outside data_dir.
    let mount_parent = Temp::new();
    let custom_mount = mount_parent.0.join("ext-mounts");
    let enabled_cfg = Config::parse_at(
        &format!(
            r#"
[model]
name = "gpt-5.4"

[code_agent.layerfs]
enabled = true
command = "/usr/local/bin/layerfs"
mount_root = "{}"
"#,
            custom_mount.display()
        ),
        &cfg_path,
        false,
    )
    .unwrap();
    assert!(enabled_cfg.layerfs.enabled);
    assert_eq!(
        enabled_cfg.layerfs.command,
        PathBuf::from("/usr/local/bin/layerfs")
    );
    assert_eq!(enabled_cfg.layerfs.mount_root, custom_mount);
}

struct AllowFilesApprover;
#[async_trait::async_trait]
impl cortana_files::Approver for AllowFilesApprover {
    async fn authorize(
        &self,
        _: &RunContext,
        _: &cortana_files::ApprovalRequest<'_>,
    ) -> cortana_files::Authorization {
        cortana_files::Authorization::allow("test")
    }
}

#[tokio::test]
async fn file_tool_guard_protects_layerfs_ledger_and_store() {
    let dir = Temp::new();
    let mut settings = make_app_settings(&dir.0, None);
    let data_dir = settings.data_dir.clone();
    settings.files = Some(cortana_files::Files::new(
        cortana_files::FilesConfig {
            home: Some(dir.0.clone()),
            images_dir: data_dir.join("file-images"),
            ..Default::default()
        },
        Arc::new(AllowFilesApprover),
    ));
    fs::create_dir_all(data_dir.join("layerfs/store")).unwrap();
    let ledger = data_dir.join("layerfs-workspaces.json");
    let store_file = data_dir.join("layerfs/store/meta.db");
    fs::write(&ledger, "{}").unwrap();
    fs::write(&store_file, "db").unwrap();

    let policy_hook =
        ToolPolicy::new(&settings, crate::code_agents::CodeAgentPolicy::default()).unwrap();
    let store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let run = task_run_context(store);

    for target in [&ledger, &store_file] {
        let mut call = ToolCall {
            id: "guard-1".into(),
            name: "file_read".into(),
            arguments: json!({"path": target}),
        };
        match policy_hook.before_tool_call(&run, &mut call).await.unwrap() {
            ToolDecision::Deny(msg) => {
                assert!(
                    msg.contains("layerfs_workspace"),
                    "unexpected guard msg: {msg}"
                );
            }
            other => panic!(
                "expected FileToolGuard Deny for {}, got {other:?}",
                target.display()
            ),
        }
    }
}

#[test]
fn gitignore_matcher_handles_dirs_wildcards_and_negation() {
    let mut matcher = IgnoreMatcher::default();
    matcher.add_rules(
        "",
        "\
# comment
target/
*.tmp
!keep.tmp
/root-only.log
sub/*.bin
",
    );
    assert!(matcher.is_ignored("target", true));
    assert!(matcher.is_ignored("target/debug/app", false));
    assert!(matcher.is_ignored("a/b/foo.tmp", false));
    assert!(!matcher.is_ignored("keep.tmp", false));
    assert!(matcher.is_ignored("root-only.log", false));
    assert!(!matcher.is_ignored("nested/root-only.log", false));
    assert!(matcher.is_ignored("sub/cache.bin", false));
    assert!(!matcher.is_ignored("other/cache.bin", false));
}

#[test]
fn stage_source_filters_credentials_gitignore_sockets_and_escaping_symlinks() {
    let dir = Temp::new();
    let repo = dir.0.join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(repo.join("target/debug")).unwrap();
    fs::create_dir_all(repo.join(".git/hooks")).unwrap();
    fs::create_dir_all(repo.join(".claude")).unwrap();
    fs::create_dir_all(repo.join(".codex")).unwrap();

    fs::write(repo.join(".gitignore"), "target/\n*.ignored\n").unwrap();
    fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(repo.join(".env.example"), "API_URL=https://example.com\n").unwrap();
    // Sensitive credentials (must be excluded even if not in .gitignore).
    fs::write(repo.join(".env"), "SECRET=super-secret-token\n").unwrap();
    fs::write(repo.join(".env.local"), "TOKEN=abc\n").unwrap();
    fs::write(repo.join("private.pem"), "-----BEGIN PRIVATE KEY-----\n").unwrap();
    fs::write(repo.join("credentials.json"), "{\"key\":\"x\"}\n").unwrap();
    fs::write(repo.join(".claude/settings.local.json"), "{}\n").unwrap();
    fs::write(repo.join(".codex/config.toml"), "model = \"x\"\n").unwrap();
    // Git hooks & raw config with remote credential must be stripped.
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://user:secret_tok@example.com/r.git\n",
    )
    .unwrap();
    fs::write(repo.join(".git/hooks/pre-commit"), "#!/bin/sh\necho hi\n").unwrap();
    // Ignored artifacts.
    fs::write(repo.join("target/debug/bin"), "huge-build-output").unwrap();
    fs::write(repo.join("notes.ignored"), "skip me").unwrap();

    // Outside file for escaping symlink test.
    let outside = dir.0.join("outside.txt");
    fs::write(&outside, "outside-secret").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::{fs::symlink, net::UnixListener};
        symlink("../outside.txt", repo.join("escape-link")).unwrap();
        symlink("src/main.rs", repo.join("safe-link")).unwrap();
        let _sock = UnixListener::bind(repo.join("daemon.sock")).unwrap();
    }

    let staging = dir.0.join("staging");
    let paths = local_policy(&dir.0).paths;
    let staged = stage_source(&repo, &staging, &paths, &[], false).unwrap();

    assert!(staging.join("src/main.rs").exists());
    assert!(staging.join(".env.example").exists());
    assert!(staged.manifest.contains_key("src/main.rs"));
    assert!(staged.manifest.contains_key(".env.example"));

    // All credentials, git hooks, ignored files, sockets, escaping links MUST be absent.
    for forbidden in [
        ".env",
        ".env.local",
        "private.pem",
        "credentials.json",
        ".claude/settings.local.json",
        ".codex/config.toml",
        ".git/hooks/pre-commit",
        "target/debug/bin",
        "notes.ignored",
        "escape-link",
        "daemon.sock",
    ] {
        assert!(
            !staging.join(forbidden).exists(),
            "sensitive/ignored entry leaked into staging: {forbidden}"
        );
    }

    // Sanitized .git/config must exist with zero remote token.
    let git_cfg = fs::read_to_string(staging.join(".git/config")).unwrap();
    assert!(!git_cfg.contains("secret_tok"));
    assert!(git_cfg.contains("repositoryformatversion = 0"));

    #[cfg(unix)]
    {
        assert!(fs::symlink_metadata(staging.join("safe-link")).is_ok());
        assert!(staged.manifest.contains_key("safe-link"));
    }
}

#[tokio::test]
async fn toggle_off_restores_original_code_agent_flow() {
    let dir = Temp::new();
    let repo = dir.0.join("repo");
    fs::create_dir_all(&repo).unwrap();

    // Even with a nonexistent layerfs binary, disabled LayerFS leaves original flow untouched.
    let manager = make_bypass_manager(&dir.0, dir.0.join("missing/layerfs"), false);
    assert!(!manager.enabled());
    assert!(manager.tools().is_empty());

    let store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let settings = make_app_settings(&dir.0, Some(manager));
    let dispatcher = CodeAgentDispatcher::new(&settings, store.clone(), settings.layerfs.clone());
    assert!(
        !dispatcher
            .tools()
            .iter()
            .any(|t| t.spec().name == "layerfs_workspace")
    );

    let run = task_run_context(store);
    let mut call = ToolCall {
        id: "off-1".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "work", "cwd": repo, "title": "off"}),
    };
    assert_eq!(
        dispatcher.before_tool_call(&run, &mut call).await.unwrap(),
        ToolDecision::Proceed
    );
    assert_eq!(PathBuf::from(call.arguments["cwd"].as_str().unwrap()), repo);
}

#[tokio::test]
async fn missing_layerfs_binary_denies_both_agents_without_silent_fallback() {
    let dir = Temp::new();
    let repo = dir.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("app.txt"), "original").unwrap();

    let manager = make_bypass_manager(&dir.0, dir.0.join("does-not-exist/layerfs"), true);
    let store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let settings = make_app_settings(&dir.0, Some(manager));
    let dispatcher = CodeAgentDispatcher::new(&settings, store.clone(), settings.layerfs.clone());
    assert!(
        dispatcher
            .tools()
            .iter()
            .any(|t| t.spec().name == "layerfs_workspace")
    );

    let run = task_run_context(store.clone());

    // Claude Code call must be denied explicitly and cwd must NOT silently fall back.
    let mut claude_call = ToolCall {
        id: "call-1".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "edit app.txt", "cwd": repo, "title": "test"}),
    };
    match dispatcher
        .before_tool_call(&run, &mut claude_call)
        .await
        .unwrap()
    {
        ToolDecision::Deny(msg) => {
            assert!(
                msg.contains("已阻止直接操作原目录"),
                "expected explicit no-fallback denial, got: {msg}"
            );
        }
        other => panic!("expected Deny for missing layerfs on claude_code, got {other:?}"),
    }

    // Codex call (explicitly requested in owner tape) must also be denied explicitly.
    let codex_store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let codex_run = task_run_context(codex_store);
    codex_run
        .tape
        .append(
            cortana_core::EntryKind::Message(cortana_core::Message::User("请用 Codex 修复".into())),
            Value::Null,
        )
        .await
        .unwrap();
    let mut codex_call = ToolCall {
        id: "call-2".into(),
        name: "codex".into(),
        arguments: json!({"prompt": "edit app.txt", "cwd": repo, "title": "test"}),
    };
    match dispatcher
        .before_tool_call(&codex_run, &mut codex_call)
        .await
        .unwrap()
    {
        ToolDecision::Deny(msg) => {
            assert!(
                msg.contains("已阻止直接操作原目录"),
                "expected explicit no-fallback denial for codex, got {msg}"
            );
        }
        other => panic!("expected Deny for missing layerfs on codex, got {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stubbed_cli_verifies_both_agents_routing_resume_and_unbound_denial() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Temp::new();
    let repo = dir.0.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("hello.txt"), "hi\n").unwrap();

    // Minimal deterministic stub layerfs binary for offline routing/resume/checkpoint unit test.
    let stub = dir.0.join("fake-layerfs.sh");
    fs::write(
        &stub,
        r#"#!/bin/sh
set -eu
for arg in "$@"; do
  case "$arg" in
    --version) echo "layerfs 2.0.1"; exit 0 ;;
  esac
done
while [ $# -gt 0 ]; do
  case "$1" in
    --json|--detail) shift ;;
    --caller) shift 2 ;;
    *) break ;;
  esac
done
sub1="${1:-}"; sub2="${2:-}"
case "$sub1:$sub2" in
  home:init) echo '{"home":"/tmp/stub"}' ;;
  store:create) echo '{"ok":true}' ;;
  project:init) echo '{"commit":"c-init"}' ;;
  branch:fork) echo '{"commit":"c-fork"}' ;;
  branch:get) echo '{"commit":"c-head"}' ;;
  workspace:mount)
    mount_path=""
    ws_name="ws"
    prev=""
    for a in "$@"; do
      if [ "$prev" = "--path" ]; then mount_path="$a"; fi
      if [ "$prev" = "--name" ]; then ws_name="$a"; fi
      prev="$a"
    done
    mkdir -p "$mount_path"
    echo "hi" > "$mount_path/hello.txt"
    printf '{"workspace":"host:%s","path":"%s","branch":"b","commit":"c-init"}\n' "$ws_name" "$mount_path"
    ;;
  workspace:doctor) echo '{"workspace":"host:ws","status":"ok"}' ;;
  workspace:status) echo '{"changes":[{"path":"/hello.txt","change":"modified","type":"file"}],"changes_count":null,"state":"ready","branch_moved":false,"commit":"c-init","branch_head":"c-init"}' ;;
  workspace:commit) echo '{"commit":"c-auto-1","unchanged":false}' ;;
  workspace:unmount|branch:remove|project:delete) echo '{"ok":true}' ;;
  *) echo '{"ok":true}' ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();

    let manager = make_bypass_manager(&dir.0, stub, true);
    let store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let settings = make_app_settings(&dir.0, Some(manager.clone()));
    let dispatcher = CodeAgentDispatcher::new(&settings, store.clone(), Some(manager.clone()));

    let run = task_run_context(store);

    // 1. Claude Code new session rewrites cwd from source repo to isolated mount path.
    let mut cc_call = ToolCall {
        id: "stub-cc-1".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "edit", "cwd": repo, "title": "stub-cc"}),
    };
    assert_eq!(
        dispatcher
            .before_tool_call(&run, &mut cc_call)
            .await
            .unwrap(),
        ToolDecision::Proceed
    );
    let cc_mount = PathBuf::from(cc_call.arguments["cwd"].as_str().unwrap());
    assert_ne!(cc_mount, repo);
    assert!(cc_mount.starts_with(dir.0.join("mounts")));

    // after_tool_call binds session + runs durability auto-checkpoint commit.
    dispatcher
        .after_tool_call(
            &run,
            &cc_call,
            &ToolResult {
                call_id: "stub-cc-1".into(),
                name: "claude_code".into(),
                content: json!({"session": "cc-stub-1", "cwd": cc_mount}).to_string(),
                is_error: false,
                images: Vec::new(),
            },
        )
        .await
        .unwrap();

    let ledger = Ledger::load(&dir.0.join("data/layerfs-workspaces.json")).unwrap();
    let ws = ledger
        .find_workspace_for_session(CodeAgentId::ClaudeCode, "cc-stub-1")
        .unwrap();
    assert_eq!(ws.last_commit, "c-auto-1");
    assert!(ws.snapshots.iter().any(|s| s.auto));

    // 2. Resume bound Claude Code session succeeds.
    let mut cc_resume = ToolCall {
        id: "stub-cc-2".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "continue", "session": "cc-stub-1"}),
    };
    assert_eq!(
        dispatcher
            .before_tool_call(&run, &mut cc_resume)
            .await
            .unwrap(),
        ToolDecision::Proceed
    );

    // 3. Codex new session also rewrites cwd into its own isolated mount path.
    let codex_store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let codex_run = task_run_context(codex_store);
    codex_run
        .tape
        .append(
            cortana_core::EntryKind::Message(cortana_core::Message::User("用 Codex 试试".into())),
            Value::Null,
        )
        .await
        .unwrap();
    let mut cx_call = ToolCall {
        id: "stub-cx-1".into(),
        name: "codex".into(),
        arguments: json!({"prompt": "edit", "cwd": repo, "title": "stub-cx"}),
    };
    assert_eq!(
        dispatcher
            .before_tool_call(&codex_run, &mut cx_call)
            .await
            .unwrap(),
        ToolDecision::Proceed
    );
    let cx_mount = PathBuf::from(cx_call.arguments["cwd"].as_str().unwrap());
    assert_ne!(cx_mount, repo);
    assert_ne!(cx_mount, cc_mount);

    // 4. Unbound pre-LayerFS session is strictly refused.
    let mut legacy = ToolCall {
        id: "stub-legacy".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "continue old", "session": "pre-layerfs-99"}),
    };
    match dispatcher
        .before_tool_call(&run, &mut legacy)
        .await
        .unwrap()
    {
        ToolDecision::Deny(msg) => assert!(msg.contains("未绑定任何受管 LayerFS 工作区"), "{msg}"),
        other => panic!("expected Deny for unbound session, got {other:?}"),
    }
}

#[test]
fn delivery_backup_and_rollback_restore_source_on_failure() {
    let dir = Temp::new();
    let source = dir.0.join("source");
    let export = dir.0.join("export");
    let backup = dir.0.join("backup");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&export).unwrap();

    fs::write(source.join("a.txt"), "before-a").unwrap();
    fs::write(source.join("b.txt"), "before-b").unwrap();
    fs::write(export.join("a.txt"), "after-a").unwrap();
    fs::write(export.join("c.txt"), "new-c").unwrap();

    let a_before = inspect_manifest_entry(&source.join("a.txt")).unwrap();
    let b_before = inspect_manifest_entry(&source.join("b.txt")).unwrap();
    let a_after = inspect_manifest_entry(&export.join("a.txt"))
        .unwrap()
        .unwrap();
    let c_after = inspect_manifest_entry(&export.join("c.txt"))
        .unwrap()
        .unwrap();

    // Simulate a TOCTOU conflict on `b.txt` modified concurrently after plan.
    let ops = vec![
        PlannedOp::Write {
            rel_path: "a.txt".into(),
            change: "modified".into(),
            exported_path: export.join("a.txt"),
            expected_source: a_before,
            workspace_entry: a_after,
        },
        PlannedOp::Write {
            rel_path: "c.txt".into(),
            change: "added".into(),
            exported_path: export.join("c.txt"),
            expected_source: None,
            workspace_entry: c_after,
        },
        PlannedOp::Delete {
            rel_path: "b.txt".into(),
            expected_source: b_before,
        },
    ];

    let pending =
        create_delivery_backup("tx-1", "ws-1", &source, "commit-1", &backup, &ops).unwrap();
    fs::write(source.join("b.txt"), "concurrent-edit-by-someone-else").unwrap();

    let paths = local_policy(&dir.0).paths;
    let err = apply_delivery_ops(&source, &ops, &paths, &pending).unwrap_err();
    assert!(
        err.to_string().contains("并发改动"),
        "unexpected err: {err}"
    );

    // `a.txt` rolled back to `before-a`, `c.txt` removed, `b.txt` preserved.
    assert_eq!(
        fs::read_to_string(source.join("a.txt")).unwrap(),
        "before-a"
    );
    assert!(!source.join("c.txt").exists());
    assert!(source.join("b.txt").exists());

    // Explicit `rollback_pending_delivery` after simulated mid-delivery crash.
    let backup2 = dir.0.join("backup2");
    fs::write(source.join("a.txt"), "before-a").unwrap();
    let ops2 = vec![PlannedOp::Write {
        rel_path: "a.txt".into(),
        change: "modified".into(),
        exported_path: export.join("a.txt"),
        expected_source: inspect_manifest_entry(&source.join("a.txt")).unwrap(),
        workspace_entry: inspect_manifest_entry(&export.join("a.txt"))
            .unwrap()
            .unwrap(),
    }];
    let pending2 =
        create_delivery_backup("tx-2", "ws-1", &source, "commit-2", &backup2, &ops2).unwrap();
    fs::write(source.join("a.txt"), "half-written-before-crash").unwrap();
    rollback_pending_delivery(&pending2).unwrap();
    assert_eq!(
        fs::read_to_string(source.join("a.txt")).unwrap(),
        "before-a"
    );
    assert!(!backup2.exists());
}

/// Real LayerFS v2.0.1 end-to-end verification against a synthetic project.
///
/// Runs when `CORTANA_REAL_LAYERFS_BIN` points to an official `layerfs` binary.
/// Covers: filtered import, prepared baseline CoW reuse, parallel isolation,
/// stage snapshots & rollback (including untracked files), crash/unmount recovery,
/// both Claude Code & Codex routing/resume/unbound-denial, conflict detection,
/// safe delivery, and complete cleanup/reclamation.
#[tokio::test]
async fn real_layerfs_end_to_end_synthetic_project() {
    let Ok(bin) = std::env::var("CORTANA_REAL_LAYERFS_BIN") else {
        return;
    };
    let bin = PathBuf::from(bin);
    assert!(
        bin.is_file(),
        "CORTANA_REAL_LAYERFS_BIN not found: {}",
        bin.display()
    );

    let dir = Temp::new();
    // Ensure any layerfs-daemon spawned for this isolated temp root is terminated when the test exits.
    struct DaemonCleanup(PathBuf);
    impl Drop for DaemonCleanup {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                let pattern = self.0.join("data/layerfs/store");
                let _ = std::process::Command::new("pkill")
                    .args(["-f", &pattern.to_string_lossy()])
                    .status();
            }
        }
    }
    let _daemon_cleanup = DaemonCleanup(dir.0.clone());
    let source = dir.0.join("synth-repo");
    fs::create_dir_all(source.join("src")).unwrap();
    fs::create_dir_all(source.join("target")).unwrap();
    fs::create_dir_all(source.join(".git/hooks")).unwrap();

    fs::write(source.join(".gitignore"), "target/\ndeps-cache/\n*.tmp\n").unwrap();
    fs::write(
        source.join("src/lib.rs"),
        "pub fn version() -> &'static str { \"v0\" }\n",
    )
    .unwrap();
    fs::write(source.join("src/shared.txt"), "base-shared\n").unwrap();
    fs::write(source.join(".env"), "API_SECRET=must-not-be-imported\n").unwrap();
    fs::write(source.join(".env.example"), "API_SECRET=replace-me\n").unwrap();
    fs::write(source.join("target/stale.bin"), "stale-host-build").unwrap();
    fs::write(source.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        source.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://tok@host/x.git\n",
    )
    .unwrap();
    fs::write(source.join(".git/hooks/pre-push"), "#!/bin/sh\nexit 1\n").unwrap();

    let manager = make_bypass_manager(&dir.0, bin.clone(), true);
    let store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let run = task_run_context(store.clone());

    // 1. Verify availability probe sees real LayerFS 2.0.1.
    let avail = manager.refresh_availability().await;
    assert!(
        avail.available,
        "real layerfs should be available: {avail:?}"
    );
    assert_eq!(avail.version.as_deref(), Some("2.0.1"));

    // 2. Filtered import & baseline workspace creation.
    let created = manager
        .create_workspace(&source, Some("baseline-prep"), true, false, false)
        .await
        .unwrap();
    let project_id = created["project_id"].as_str().unwrap().to_owned();
    let base_ws = created["workspace_id"].as_str().unwrap().to_owned();
    let base_mount = PathBuf::from(created["mount_path"].as_str().unwrap());

    assert!(base_mount.join("src/lib.rs").exists());
    assert!(base_mount.join(".env.example").exists());
    assert!(
        !base_mount.join(".env").exists(),
        ".env must NOT be imported"
    );
    assert!(
        !base_mount.join("target/stale.bin").exists(),
        ".gitignore target/ must NOT be imported"
    );
    assert!(
        !base_mount.join(".git/hooks/pre-push").exists(),
        ".git/hooks must NOT be imported"
    );

    // 3. Prepare shared dependency/build cache inside baseline workspace & commit baseline.
    fs::create_dir_all(base_mount.join("deps-cache")).unwrap();
    fs::write(
        base_mount.join("deps-cache/prebuilt.rlib"),
        "warm-build-cache-46gb-saved",
    )
    .unwrap();
    let baseline = manager
        .commit_baseline(&base_ws, Some("warm deps and rust build cache"))
        .await
        .unwrap();
    assert!(baseline["baseline_commit"].as_str().is_some());

    // 4. Fork two parallel workspaces from prepared baseline (approach-a & approach-b).
    let ws_a = manager
        .fork_workspace(Some(&project_id), None, Some("approach-a"), None)
        .await
        .unwrap();
    let ws_b = manager
        .fork_workspace(Some(&project_id), None, Some("approach-b"), None)
        .await
        .unwrap();
    let ws_a_id = ws_a["workspace_id"].as_str().unwrap().to_owned();
    let mount_a = PathBuf::from(ws_a["mount_path"].as_str().unwrap());
    let mount_b = PathBuf::from(ws_b["mount_path"].as_str().unwrap());

    // Both parallel workspaces inherit the prepared build cache immediately via CoW.
    assert_eq!(
        fs::read_to_string(mount_a.join("deps-cache/prebuilt.rlib")).unwrap(),
        "warm-build-cache-46gb-saved"
    );
    assert_eq!(
        fs::read_to_string(mount_b.join("deps-cache/prebuilt.rlib")).unwrap(),
        "warm-build-cache-46gb-saved"
    );

    // Parallel isolated writes do not cross-contaminate each other or source_root.
    fs::write(
        mount_a.join("src/lib.rs"),
        "pub fn version() -> &'static str { \"v1-approach-a\" }\n",
    )
    .unwrap();
    fs::write(mount_a.join("src/feature_a.rs"), "pub const A: u32 = 1;\n").unwrap();
    fs::write(
        mount_b.join("src/lib.rs"),
        "pub fn version() -> &'static str { \"v1-approach-b\" }\n",
    )
    .unwrap();
    fs::write(mount_b.join("src/feature_b.rs"), "pub const B: u32 = 2;\n").unwrap();
    assert!(!mount_a.join("src/feature_b.rs").exists());
    assert!(!mount_b.join("src/feature_a.rs").exists());
    assert_eq!(
        fs::read_to_string(source.join("src/lib.rs")).unwrap(),
        "pub fn version() -> &'static str { \"v0\" }\n"
    );

    // 5. Stage snapshot & rollback including untracked files in approach-a.
    let snap1 = manager
        .snapshot_workspace(&ws_a_id, Some("stage 1 clean feature a"), false)
        .await
        .unwrap();
    let snap1_id = snap1["snapshot_id"].as_str().unwrap().to_owned();

    fs::write(
        mount_a.join("src/lib.rs"),
        "pub fn version() -> &'static str { \"v2-broken\" }\n",
    )
    .unwrap();
    fs::write(mount_a.join("untracked_experiment.txt"), "wrong-turn").unwrap();
    let _snap2 = manager
        .snapshot_workspace(&ws_a_id, Some("stage 2 broken experiment"), false)
        .await
        .unwrap();
    fs::write(mount_a.join("dirty_uncommitted.txt"), "dirty-untracked").unwrap();

    // Restore back to snap1: both committed stage-2 untracked file AND dirty untracked file vanish!
    let restored = manager
        .restore_workspace(&ws_a_id, Some(&snap1_id))
        .await
        .unwrap();
    assert_eq!(
        PathBuf::from(restored["mount_path"].as_str().unwrap()),
        mount_a
    );
    assert_eq!(
        fs::read_to_string(mount_a.join("src/lib.rs")).unwrap(),
        "pub fn version() -> &'static str { \"v1-approach-a\" }\n"
    );
    assert!(mount_a.join("src/feature_a.rs").exists());
    assert!(!mount_a.join("untracked_experiment.txt").exists());
    assert!(!mount_a.join("dirty_uncommitted.txt").exists());

    // 6. Both Code Agents routing, auto-provision, session binding & resume, and crash recovery.
    let settings = make_app_settings(&dir.0, Some(manager.clone()));
    let dispatcher = CodeAgentDispatcher::new(&settings, store.clone(), Some(manager.clone()));

    let mut cc_call = ToolCall {
        id: "cc-1".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "work in a", "cwd": mount_a, "title": "approach-a"}),
    };
    assert_eq!(
        dispatcher
            .before_tool_call(&run, &mut cc_call)
            .await
            .unwrap(),
        ToolDecision::Proceed
    );
    dispatcher
        .after_tool_call(
            &run,
            &cc_call,
            &ToolResult {
                call_id: "cc-1".into(),
                name: "claude_code".into(),
                content: json!({"session": "cc-sess-1", "cwd": mount_a}).to_string(),
                is_error: false,
                images: Vec::new(),
            },
        )
        .await
        .unwrap();

    let codex_store: Arc<dyn TapeStore> = Arc::new(InMemoryTapeStore::default());
    let codex_run = task_run_context(codex_store);
    codex_run
        .tape
        .append(
            cortana_core::EntryKind::Message(cortana_core::Message::User("请用 Codex 处理".into())),
            Value::Null,
        )
        .await
        .unwrap();
    let mut cx_call = ToolCall {
        id: "cx-1".into(),
        name: "codex".into(),
        arguments: json!({"prompt": "work in source", "cwd": source, "title": "codex-auto"}),
    };
    assert_eq!(
        dispatcher
            .before_tool_call(&codex_run, &mut cx_call)
            .await
            .unwrap(),
        ToolDecision::Proceed
    );
    let rewritten_cwd = PathBuf::from(cx_call.arguments["cwd"].as_str().unwrap());
    assert_ne!(
        rewritten_cwd, source,
        "Codex must NOT run directly in source_root"
    );
    assert_eq!(
        fs::read_to_string(rewritten_cwd.join("deps-cache/prebuilt.rlib")).unwrap(),
        "warm-build-cache-46gb-saved"
    );
    dispatcher
        .after_tool_call(
            &codex_run,
            &cx_call,
            &ToolResult {
                call_id: "cx-1".into(),
                name: "codex".into(),
                content: json!({"session": "cx-sess-1", "cwd": rewritten_cwd}).to_string(),
                is_error: false,
                images: Vec::new(),
            },
        )
        .await
        .unwrap();

    // Simulate abnormal unmount/crash of ws_a, then resume `cc-sess-1` -> auto-recovers mount at exact same mount_a!
    let ws_a_handle = {
        let ledger = Ledger::load(&dir.0.join("data/layerfs-workspaces.json")).unwrap();
        ledger
            .find_workspace(&ws_a_id)
            .unwrap()
            .layerfs_workspace
            .clone()
    };
    let cli = super::cli::LayerfsCli::new(&LayerfsConfig {
        enabled: true,
        command: bin.clone(),
        root: dir.0.join("data/layerfs/store"),
        mount_root: dir.0.join("mounts"),
    });
    cli.workspace_unmount(&ws_a_handle, true, true)
        .await
        .unwrap();

    let mut cc_resume = ToolCall {
        id: "cc-2".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "continue", "session": "cc-sess-1"}),
    };
    assert_eq!(
        dispatcher
            .before_tool_call(&run, &mut cc_resume)
            .await
            .unwrap(),
        ToolDecision::Proceed
    );
    assert_eq!(
        fs::read_to_string(mount_a.join("src/lib.rs")).unwrap(),
        "pub fn version() -> &'static str { \"v1-approach-a\" }\n"
    );

    // Pre-LayerFS unbound session must be denied (zero silent fallback).
    let mut unbound = ToolCall {
        id: "cc-old".into(),
        name: "claude_code".into(),
        arguments: json!({"prompt": "continue old", "session": "legacy-pre-layerfs"}),
    };
    match dispatcher
        .before_tool_call(&run, &mut unbound)
        .await
        .unwrap()
    {
        ToolDecision::Deny(msg) => assert!(msg.contains("未绑定任何受管 LayerFS 工作区"), "{msg}"),
        other => panic!("expected Deny for unbound session, got {other:?}"),
    }

    // 7. Conflict detection: edit `src/shared.txt` in BOTH source_root and ws_a -> deliver must abort cleanly!
    fs::write(mount_a.join("src/shared.txt"), "workspace-a-edit\n").unwrap();
    fs::write(source.join("src/shared.txt"), "someone-elses-edit\n").unwrap();
    let conflict_res = manager
        .deliver_workspace(&run, &ws_a_id, false, None, false, Some("attempt deliver"))
        .await
        .unwrap();
    assert_eq!(conflict_res["status"], json!("conflict"));
    assert_eq!(
        conflict_res["conflicts"][0]["kind"],
        json!(ConflictKind::SourceModified)
    );
    assert_eq!(
        fs::read_to_string(source.join("src/lib.rs")).unwrap(),
        "pub fn version() -> &'static str { \"v0\" }\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("src/shared.txt")).unwrap(),
        "someone-elses-edit\n"
    );

    // 8. Selective safe delivery of non-conflicting files from ws_a + security exclusion of `.env`.
    fs::write(mount_a.join(".env"), "LEAK=should-never-overwrite-source\n").unwrap();
    let delivered = manager
        .deliver_workspace(
            &run,
            &ws_a_id,
            false,
            Some(&[
                "src/lib.rs".into(),
                "src/feature_a.rs".into(),
                ".env".into(),
            ]),
            false,
            Some("deliver winning approach-a"),
        )
        .await
        .unwrap();
    assert_eq!(delivered["status"], json!("delivered"), "{delivered}");
    assert_eq!(
        fs::read_to_string(source.join("src/lib.rs")).unwrap(),
        "pub fn version() -> &'static str { \"v1-approach-a\" }\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("src/feature_a.rs")).unwrap(),
        "pub const A: u32 = 1;\n"
    );
    assert_eq!(
        fs::read_to_string(source.join(".env")).unwrap(),
        "API_SECRET=must-not-be-imported\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("src/shared.txt")).unwrap(),
        "someone-elses-edit\n"
    );
    assert!(!source.join("deps-cache").exists());

    // 9. Reclaim non-selected sibling workspaces first, then clean up winning workspace + delete project.
    let reclaim_others = manager
        .cleanup(None, Some(&project_id), Some(&ws_a_id), true, false)
        .await
        .unwrap();
    assert!(reclaim_others["unmounted"].as_array().unwrap().len() >= 2);

    let reclaim_all = manager
        .cleanup(None, Some(&project_id), None, true, true)
        .await
        .unwrap();
    assert_eq!(
        reclaim_all["deleted_projects"],
        json!([project_id]),
        "{reclaim_all}"
    );
    let final_ledger = Ledger::load(&dir.0.join("data/layerfs-workspaces.json")).unwrap();
    assert!(final_ledger.projects.is_empty());
    assert!(
        final_ledger
            .workspaces
            .iter()
            .all(|w| w.state == WorkspaceState::Archived)
    );
}
