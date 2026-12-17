//! Offline coverage for the Windows file and PowerShell adapters.
#![cfg(windows)]
use async_trait::async_trait;
use cortana_core::{InMemoryTapeStore, RunContext, Tape, Tool, ToolCall, ToolContext, ToolError};
use cortana_files::{self as files, Files, FilesConfig};
use cortana_shell::{self as shell, Shell, ShellConfig};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("Cortana 验证 {name} {}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        // Preserve the original test failure if a cancelled child is still shutting down.
        if let Err(error) = fs::remove_dir_all(&self.0)
            && !std::thread::panicking()
        {
            panic!("test directory cleanup failed: {error}");
        }
    }
}
struct Owner;
#[async_trait]
impl files::Approver for Owner {
    async fn authorize(
        &self,
        _: &RunContext,
        _: &files::ApprovalRequest<'_>,
    ) -> files::Authorization {
        files::Authorization::allow("fixture")
    }
}
#[async_trait]
impl shell::Approver for Owner {
    async fn authorize(
        &self,
        _: &ToolContext,
        _: &shell::ApprovalRequest<'_>,
    ) -> shell::Authorization {
        shell::Authorization::Allow {
            basis: "fixture",
            auto: None,
        }
    }
}
async fn invoke(tool: &dyn Tool, arguments: Value) -> Result<String, ToolError> {
    let ctx = ToolContext {
        run: RunContext {
            run_id: "windows".into(),
            tape: Tape::new("windows", Arc::new(InMemoryTapeStore::default())),
            state: Arc::default(),
            step: 1,
        },
        call: ToolCall {
            id: "test".into(),
            name: tool.spec().name,
            arguments: arguments.clone(),
        },
    };
    tool.call(&ctx, arguments).await
}

#[tokio::test]
async fn read_write_edit_and_reject_special_paths() {
    let dir = Fixture::new("files");
    let files = Files::new(
        FilesConfig {
            home: Some(dir.0.clone()),
            images_dir: dir.0.join("file-images"),
            ..Default::default()
        },
        Arc::new(Owner),
    );
    let tools = files.tools();
    let get = |name: &str| {
        tools
            .iter()
            .find(|t| t.spec().name == name)
            .unwrap()
            .as_ref()
    };
    let path = dir.0.join("子目录").join("笔记 中文.md");
    invoke(
        get("file_write"),
        json!({"path":path,"content":"你好\r\n原文"}),
    )
    .await
    .unwrap();
    invoke(
        get("file_edit"),
        json!({"path":path,"old_text":"原文","new_text":"新内容"}),
    )
    .await
    .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "你好\r\n新内容");
    let text = invoke(get("file_read"), json!({"path":r"~\子目录\笔记 中文.md"}))
        .await
        .unwrap();
    assert!(text.contains("新内容"), "{text}");
    for bad in [
        r"\\example\share\data",
        r"C:\NUL",
        r"C:\test:stream",
        r"\\.\COM1",
    ] {
        assert!(files::expand(bad, None).is_err());
    }
}

#[tokio::test]
async fn powershell_unicode_exit_and_timeout() {
    let dir = Fixture::new("shell");
    let env = ["SystemRoot", "PATH", "USERPROFILE", "TEMP", "TMP"]
        .into_iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect();
    let shell = Shell::new(
        ShellConfig {
            home: dir.0.clone(),
            env,
            timeout: Duration::from_secs(8),
        },
        Arc::new(Owner),
    )
    .tool();
    let out = invoke(
        &*shell,
        json!({"command":"Write-Output '中文测试'; exit 7"}),
    )
    .await
    .unwrap();
    assert!(out.contains("exit code: 7\nstdout:\n中文测试"), "{out}");
    let out = invoke(
        &*shell,
        json!({"command":"Start-Sleep -Seconds 30","timeout_seconds":1}),
    )
    .await
    .unwrap_err();
    assert!(out.to_string().contains("timed out"), "{out}");
}

#[test]
fn learns_only_from_single_link_files() {
    let dir = Fixture::new("hard-link");
    let path = dir.0.join("file");
    fs::write(&path, "data").unwrap();
    let opened = cortana_platform::read_regular(&path).unwrap();
    let id = cortana_platform::single_link_identity(&opened).unwrap();
    let again = cortana_platform::read_regular(&path).unwrap();
    assert_eq!(id, cortana_platform::single_link_identity(&again).unwrap());
    fs::hard_link(&path, dir.0.join("alias")).unwrap();
    assert!(cortana_platform::single_link_identity(&opened).is_err());
}

#[tokio::test]
async fn cancelling_powershell_releases_its_descendants_file_handles() {
    let dir = Fixture::new("job");
    let shell = Shell::new(
        ShellConfig {
            home: dir.0.clone(),
            env: ["SystemRoot", "PATH", "USERPROFILE", "TEMP", "TMP"]
                .into_iter()
                .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
                .collect(),
            timeout: Duration::from_secs(30),
        },
        Arc::new(Owner),
    )
    .tool();
    // A separate child owns an exclusive handle. The marker appears only after
    // opening it so cancellation cannot race process creation.
    let command = r#"
$child = "`$f = [IO.File]::Open('held', 'Create', 'ReadWrite', 'None'); [IO.File]::WriteAllText('ready', 'ready'); Start-Sleep -Seconds 20"
$p = Start-Process -FilePath "$PSHOME\powershell.exe" -WindowStyle Hidden -ArgumentList '-NoProfile','-NonInteractive','-Command',$child -PassThru
$p.WaitForExit()
"#;
    let mut running = Box::pin(invoke(&*shell, json!({"command":command})));
    let held = dir.0.join("held");
    let ready = dir.0.join("ready");
    tokio::select! {
        result=&mut running=>panic!("child exited before cancellation: {result:?}"),
        result=tokio::time::timeout(Duration::from_secs(10),async {
            while !ready.exists() {tokio::time::sleep(Duration::from_millis(25)).await;}
        })=>result.unwrap(),
    }
    assert!(held.exists() && fs::File::open(&held).is_err());
    drop(running);
    tokio::time::timeout(Duration::from_secs(5), async {
        while fs::File::open(&held).is_err() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
}
