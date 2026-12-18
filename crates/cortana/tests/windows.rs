//! Offline coverage for the Windows file and PowerShell adapters.
#![cfg(windows)]
use async_trait::async_trait;
use cortana_core::{InMemoryTapeStore, RunContext, Tape, Tool, ToolCall, ToolContext, ToolError};
use cortana_files::{self as files, Files, FilesConfig};
use cortana_shell::{self as shell, Shell, ShellConfig};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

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
    let acl = powershell(
        &path,
        r#"
        $ErrorActionPreference = 'Stop'
        $acl = Get-Acl -LiteralPath $env:CORTANA_TEST_PATH
        $acl.SetAccessRuleProtection($true, $true)
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
            [Security.Principal.SecurityIdentifier]::new('S-1-5-32-545'), 'Read', 'Allow'))
        Set-Acl -LiteralPath $env:CORTANA_TEST_PATH -AclObject $acl
        (Get-Acl -LiteralPath $env:CORTANA_TEST_PATH).Sddl"#,
    );
    assert!(acl.contains(";;;BU)"));
    invoke(get("file_write"), json!({"path":path,"content":"新内容"}))
        .await
        .unwrap();
    assert_eq!(
        powershell(&path, "(Get-Acl -LiteralPath $env:CORTANA_TEST_PATH).Sddl"),
        acl
    );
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
    assert!(cortana_platform::read_regular(&path).is_ok());
}

fn powershell(path: &Path, script: &str) -> String {
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = Command::new(exe)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .env_remove("PSModulePath")
        .env("CORTANA_TEST_PATH", path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn private_directories_protect_new_contents_and_preserve_existing_acls() {
    let dir = Fixture::new("permissions");
    let sddl = |path: &Path| powershell(path, "(Get-Acl -LiteralPath $env:CORTANA_TEST_PATH).Sddl");
    let before = sddl(&dir.0);
    assert!(!before.is_empty());
    cortana_platform::private_dir(&dir.0).unwrap();
    assert_eq!(sddl(&dir.0), before);

    let parent = dir.0.join("private");
    let nested = parent.join("nested");
    cortana_platform::private_dir(&nested).unwrap();
    assert_eq!(sddl(&dir.0), before);
    let child = nested.join("inherited");
    fs::write(&child, "data").unwrap();
    let protected = nested.join("protected");
    let handle = cortana_platform::create_private(&protected).unwrap();
    assert!(fs::File::open(&protected).is_err());
    drop(handle);
    let nul = Path::new("bad\0file");
    assert_eq!(
        cortana_platform::create_private(nul).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    for (temp, target) in [(nul, protected.as_path()), (protected.as_path(), nul)] {
        assert_eq!(
            cortana_platform::replace_document(temp, target)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    let has_user_full_control = |path: &Path| {
        powershell(
            path,
            concat!(
                "$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value; ",
                "$acl = Get-Acl -LiteralPath $env:CORTANA_TEST_PATH; ",
                "$full = [Security.AccessControl.FileSystemRights]::FullControl; ",
                "$rules = $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]); ",
                "[bool]($rules | Where-Object { ",
                "$_.AccessControlType -eq 'Allow' -and ",
                "($_.FileSystemRights -band $full) -eq $full -and ",
                "$_.IdentityReference.Value -eq $sid ",
                "})"
            ),
        ) == "True"
    };
    for path in [&parent, &nested, &protected, &child] {
        let acl = sddl(path);
        // Protection is local to the descriptor. Only the access entries propagate.
        if path != &child {
            assert!(acl.contains("D:P"), "{path:?}: {acl}");
        }
        assert!(has_user_full_control(path), "{path:?}: {acl}");
        for allowed in ["OW", "SY", "BA"] {
            assert!(
                acl.contains(&format!(";FA;;;{allowed})")),
                "{path:?}: {acl}"
            );
        }
        for broad in ["WD", "BU", "AU"] {
            assert!(!acl.contains(&format!(";;;{broad})")), "{path:?}: {acl}");
        }
    }
    assert_eq!(
        cortana_platform::private_dir(&child).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
}

#[test]
fn directory_lock_rejects_junctions() {
    let dir = Fixture::new("junction");
    let actual = dir.0.join("actual");
    fs::create_dir(&actual).unwrap();
    let lock = cortana_platform::directory_lock_file(&actual.join("")).unwrap();
    assert!(dir.0.join("actual.lock").is_file());
    assert!(!actual.join(".lock").exists());
    for invalid in [r"C:\", ".", ".."] {
        assert_eq!(
            cortana_platform::directory_lock_file(Path::new(invalid))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    lock.try_lock().unwrap();
    let output = Command::new("cmd.exe")
        .current_dir(&dir.0)
        .args(["/d", "/c", "mklink", "/J", "alias", "actual"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        cortana_platform::directory_lock_file(&dir.0.join("alias"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(!dir.0.join("alias.lock").exists());
}

#[test]
fn reads_a_compact_os_file() {
    let dir = Fixture::new("compact");
    let path = dir.0.join("sample.txt");
    let contents = "CompactOS 测试\r\n".repeat(8192);
    fs::write(&path, &contents).unwrap();
    let output = Command::new("compact.exe")
        .args(["/c", "/exe:xpress4k"])
        .arg(&path)
        .output()
        .unwrap();
    if !output.status.success() {
        let format = powershell(
            &path,
            "[IO.DriveInfo]::new([IO.Path]::GetPathRoot($env:CORTANA_TEST_PATH)).DriveFormat",
        );
        if matches!(format.as_str(), "FAT" | "FAT32" | "exFAT" | "ReFS") {
            eprintln!("CompactOS unavailable on {format}");
            return;
        }
        panic!("compact failed on {format}: {output:?}");
    }
    let file = cortana_platform::read_regular(&path).unwrap();
    assert_eq!(io::read_to_string(file).unwrap(), contents);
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

#[tokio::test]
async fn jobs_release_leader_and_worker_handles_on_kill_drop_and_timeout() {
    use tokio::{
        process::Command,
        time::{sleep, timeout},
    };
    for mode in ["kill", "drop", "timeout"] {
        let dir = Fixture::new(mode);
        let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut command = Command::new(exe);
        command.current_dir(&dir.0).args(["-NoProfile", "-NonInteractive", "-Command", r#"
            $leader = [IO.File]::Open('leader', 'Create', 'ReadWrite', 'None')
            $child = "`$f = [IO.File]::Open('worker', 'Create', 'ReadWrite', 'None'); [IO.File]::WriteAllText('ready', 'ready'); Start-Sleep -Seconds 30"
            $p = Start-Process "$PSHOME\powershell.exe" -WindowStyle Hidden -ArgumentList '-NoProfile','-NonInteractive','-Command',$child -PassThru
            $p.WaitForExit()
        "#]);
        let mut job = cortana_platform::job(command).spawn().unwrap();
        timeout(Duration::from_secs(12), async {
            while !dir.0.join("ready").exists() {
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let held = [dir.0.join("leader"), dir.0.join("worker")];
        assert!(
            held.iter()
                .all(|path| path.exists() && fs::File::open(path).is_err())
        );
        match mode {
            "kill" => {
                job.start_kill().unwrap();
                timeout(Duration::from_secs(5), job.wait())
                    .await
                    .unwrap()
                    .unwrap();
            }
            "timeout" => assert!(
                timeout(Duration::from_millis(25), job.wait())
                    .await
                    .is_err()
            ),
            _ => {}
        }
        drop(job);
        timeout(Duration::from_secs(5), async {
            while held.iter().any(|path| fs::File::open(path).is_err()) {
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }
}
