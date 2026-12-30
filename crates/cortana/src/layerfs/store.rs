//! Persistent crash-safe ledger for Cortana-managed LayerFS projects and workspaces.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{code_agents::CodeAgentId, policy::same};

use super::cli::LayerfsError;

const LEDGER_VERSION: u32 = 1;

/// Entry kind recorded in a project's imported source manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EntryKind {
    File,
    Symlink,
}

/// Digest and metadata of one working-tree path imported from `source_root`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ManifestEntry {
    pub(crate) kind: EntryKind,
    /// Hex SHA-256 of regular file contents, or of the symlink target string.
    pub(crate) sha256: String,
    /// POSIX file mode bits (e.g. `0o755`), when applicable.
    pub(crate) mode: u32,
}

/// One LayerFS project imported from a local source directory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ProjectRecord {
    /// Short Cortana project identifier (e.g., `"proj-1"`).
    pub(crate) id: String,
    /// LayerFS project reference (`"<store>/<name>"`).
    pub(crate) layerfs_project: String,
    /// Canonicalized original source directory on this machine.
    pub(crate) source_root: PathBuf,
    /// Unix milliseconds when imported.
    pub(crate) created_at: u64,
    /// Initial commit created by `layerfs project init` (clean source import).
    pub(crate) base_commit: String,
    /// Optional prepared baseline branch containing warmed dependencies / build caches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) baseline_branch: Option<String>,
    /// Commit hash of the prepared baseline, when created via `baseline_commit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) baseline_commit: Option<String>,
    /// Optional human-readable note for the prepared baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) baseline_note: Option<String>,
    /// Working-tree file manifest at import time (excluding `.git/**`), used for conflict checks.
    #[serde(default)]
    pub(crate) base_manifest: BTreeMap<String, ManifestEntry>,
    /// Whether `.gitignore`-matched files were included when staging this import.
    #[serde(default)]
    pub(crate) include_ignored: bool,
    /// Marked true once `source_root` has drifted (after delivery or external edits) so new sessions
    /// import a fresh baseline without disturbing existing workspaces on this older project.
    #[serde(default)]
    pub(crate) superseded: bool,
    /// Count of files excluded during filtered staging.
    #[serde(default)]
    pub(crate) excluded_count: usize,
}

/// Lifecycle state of one Cortana-managed LayerFS workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkspaceState {
    Active,
    Delivered,
    Archived,
}

/// One recorded stage snapshot (explicit or auto-checkpoint) in a workspace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SnapshotRecord {
    pub(crate) id: String,
    pub(crate) commit: String,
    pub(crate) branch: String,
    pub(crate) message: String,
    pub(crate) auto: bool,
    pub(crate) created_at: u64,
}

/// Binding between a Code Agent session and a managed LayerFS workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SessionBinding {
    pub(crate) agent: CodeAgentId,
    pub(crate) session_id: String,
    pub(crate) bound_at: u64,
}

/// One file operation recorded in a crash-recoverable delivery journal.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DeliveryBackupItem {
    /// Relative path under `source_root`.
    pub(crate) rel_path: String,
    /// Whether the path existed in `source_root` before delivery started.
    pub(crate) existed_before: bool,
    /// Backup path inside `<data_dir>/layerfs/delivery-backups/<tx_id>/` when `existed_before`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) backup_path: Option<PathBuf>,
    /// Original symlink target if the overwritten file was a symlink.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) symlink_target: Option<PathBuf>,
    /// Original POSIX mode when `existed_before` and regular file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mode: Option<u32>,
    /// Live manifest fingerprint of `source_root/<rel_path>` immediately before delivery ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expected_before: Option<ManifestEntry>,
    /// Manifest fingerprint of the payload delivery planned to write (`None` for Delete).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) written_entry: Option<ManifestEntry>,
    /// Whether this delivery operation deletes `rel_path` from `source_root`.
    #[serde(default)]
    pub(crate) was_delete: bool,
}

/// Active delivery transaction persisted before touching `source_root` so crashes roll back safely.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PendingDelivery {
    pub(crate) tx_id: String,
    pub(crate) workspace_id: String,
    pub(crate) source_root: PathBuf,
    pub(crate) delivery_commit: String,
    pub(crate) backup_dir: PathBuf,
    pub(crate) items: Vec<DeliveryBackupItem>,
    pub(crate) started_at: u64,
}

/// One Cortana-managed LayerFS workspace mounted on this host.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct WorkspaceRecord {
    /// Short Cortana workspace identifier (e.g., `"ws-1"`).
    pub(crate) id: String,
    /// Owning project ID in [`Ledger::projects`].
    pub(crate) project_id: String,
    /// Short workspace name passed to `--name` (LayerFS handle is `"host:<name>"`).
    pub(crate) mount_name: String,
    /// Full LayerFS workspace handle (`"host:<name>"`).
    pub(crate) layerfs_workspace: String,
    /// Current mounted branch name in LayerFS.
    pub(crate) branch: String,
    /// Host mount directory passed to Code Agents as `cwd`.
    pub(crate) mount_path: PathBuf,
    /// Commit hash this workspace forked from (clean import or prepared baseline).
    pub(crate) base_commit: String,
    /// Latest known committed hash on this workspace's branch.
    pub(crate) last_commit: String,
    /// Optional label / purpose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    pub(crate) state: WorkspaceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delivered_commit: Option<String>,
    pub(crate) created_at: u64,
    pub(crate) updated_at: u64,
    #[serde(default)]
    pub(crate) snapshots: Vec<SnapshotRecord>,
    #[serde(default)]
    pub(crate) sessions: Vec<SessionBinding>,
}

/// Top-level persisted LayerFS workspace ledger.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Ledger {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    #[serde(default = "default_seq")]
    pub(crate) next_seq: u64,
    #[serde(default)]
    pub(crate) projects: Vec<ProjectRecord>,
    #[serde(default)]
    pub(crate) workspaces: Vec<WorkspaceRecord>,
    #[serde(default)]
    pub(crate) pending_deliveries: Vec<PendingDelivery>,
}

fn default_version() -> u32 {
    LEDGER_VERSION
}

fn default_seq() -> u64 {
    1
}

impl Default for Ledger {
    fn default() -> Self {
        Self {
            version: LEDGER_VERSION,
            next_seq: 1,
            projects: Vec::new(),
            workspaces: Vec::new(),
            pending_deliveries: Vec::new(),
        }
    }
}

impl Ledger {
    /// Load the ledger from disk, returning an empty ledger when absent.
    pub(crate) fn load(path: &Path) -> Result<Self, LayerfsError> {
        match fs::read_to_string(path) {
            Ok(text) if text.trim().is_empty() => Ok(Self::default()),
            Ok(text) => serde_json::from_str(&text)
                .map_err(|err| LayerfsError::Parse(format!("layerfs 账本损坏 ({err})"))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(LayerfsError::Io(err)),
        }
    }

    /// Persist atomically via a sibling temp file and rename.
    pub(crate) fn save(&self, path: &Path) -> Result<(), LayerfsError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_vec_pretty(self)
            .map_err(|err| LayerfsError::Parse(format!("序列化 layerfs 账本失败 ({err})")))?;
        let tmp = path.with_extension(format!("json.tmp-{}-{}", std::process::id(), now_ms()));
        {
            let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
            file.write_all(&encoded)?;
            file.sync_all()?;
        }
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(LayerfsError::Io(err));
        }
        Ok(())
    }

    /// Allocate a monotonic sequence number so IDs and LayerFS branch names never collide.
    pub(crate) fn next_id(&mut self) -> u64 {
        let id = self.next_seq.max(1);
        self.next_seq = id + 1;
        id
    }

    /// Find the most recent non-superseded project imported from `source_root`.
    pub(crate) fn find_active_project_by_source(
        &self,
        source_root: &Path,
    ) -> Option<&ProjectRecord> {
        self.projects
            .iter()
            .rev()
            .find(|proj| !proj.superseded && same(&proj.source_root, source_root))
    }

    /// Find a project by ID or full LayerFS project name.
    pub(crate) fn find_project(&self, id: &str) -> Option<&ProjectRecord> {
        self.projects
            .iter()
            .find(|p| p.id == id || p.layerfs_project == id)
    }

    /// Find a project mutably by ID or full LayerFS project name.
    pub(crate) fn find_project_mut(&mut self, id: &str) -> Option<&mut ProjectRecord> {
        self.projects
            .iter_mut()
            .find(|p| p.id == id || p.layerfs_project == id)
    }

    /// Find a workspace by Cortana ID, mount name, or LayerFS handle (`host:<name>`).
    pub(crate) fn find_workspace(&self, id: &str) -> Option<&WorkspaceRecord> {
        self.workspaces
            .iter()
            .find(|w| w.id == id || w.mount_name == id || w.layerfs_workspace == id)
    }

    /// Find a workspace mutably by ID, mount name, or LayerFS handle.
    pub(crate) fn find_workspace_mut(&mut self, id: &str) -> Option<&mut WorkspaceRecord> {
        self.workspaces
            .iter_mut()
            .find(|w| w.id == id || w.mount_name == id || w.layerfs_workspace == id)
    }

    /// Find a workspace whose `mount_path` contains or equals `cwd`.
    pub(crate) fn find_workspace_by_path(&self, cwd: &Path) -> Option<&WorkspaceRecord> {
        self.workspaces
            .iter()
            .rev()
            .find(|w| crate::policy::under(cwd, &w.mount_path))
    }

    /// Find the workspace explicitly bound to `(agent, session_id)`.
    pub(crate) fn find_workspace_for_session(
        &self,
        agent: CodeAgentId,
        session_id: &str,
    ) -> Option<&WorkspaceRecord> {
        self.workspaces.iter().rev().find(|w| {
            w.sessions
                .iter()
                .any(|s| s.agent == agent && s.session_id == session_id)
        })
    }

    /// Bind `(agent, session_id)` to a workspace if not already present.
    pub(crate) fn bind_session(
        &mut self,
        workspace_id: &str,
        agent: CodeAgentId,
        session_id: &str,
    ) -> bool {
        let Some(ws) = self.find_workspace_mut(workspace_id) else {
            return false;
        };
        if ws
            .sessions
            .iter()
            .any(|s| s.agent == agent && s.session_id == session_id)
        {
            return false;
        }
        let now = now_ms();
        ws.sessions.push(SessionBinding {
            agent,
            session_id: session_id.to_owned(),
            bound_at: now,
        });
        ws.updated_at = now;
        true
    }
}

/// Current Unix timestamp in milliseconds.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
