# LayerFS Optional Workspace Backend — Design

## 1. Problem & Goal

Running multiple parallel Code Agent explorations (Claude Code / Codex) on large repositories duplicates dependencies and build caches on disk (for example, 7 Rust `target/` trees previously occupied 46.1 GB locally).

This design integrates [LayerFS](https://github.com/Ephemeral-AI-Lab/layerfs) (`v2.0.1` CLI verified on macOS arm64 host NFS) as an **optional, default-off workspace backend** managed centrally by Cortana:

- **Cortana** owns the full workspace lifecycle: filtered project import, prepared baseline creation (dependencies/build caches), CoW parallel forking, stage snapshots and rollback (including untracked files), conflict-checked safe delivery back to the source directory, crash/mount recovery, and reclamation/cleanup.
- **Claude Code & Codex** stay unmodified in how they work — Cortana simply assigns each session a mounted LayerFS workspace directory as its `cwd`.
- **Future outlook (out of scope here)**: cross-machine remote stores / multi-host mounts; the local store abstraction leaves room for it without adding speculative complexity now.

## 2. Configuration & UX (`设置 → Code Agent → LayerFS`)

```toml
[code_agent.layerfs]
enabled = false       # default false; disabling restores original workflow completely
command = "layerfs"   # optional; supports ~/ and ${VAR} expansion
root = ""             # optional; internal LayerFS home/store (default: <data_dir>/layerfs/store)
mount_root = ""       # optional; host mount parent outside data_dir
```

- **Default OFF**: Omitting `[code_agent.layerfs]` or setting `enabled = false` exposes zero LayerFS tools, spawns zero LayerFS processes, and leaves both Code Agents completely unchanged.
- **Restart semantics**: Consistent with `bypass` and `[code_agent]`, Desktop saves edits atomically via `desktop-config` and applies them on backend restart. The Desktop Settings page (`设置 → Code Agent → LayerFS`) displays both live running status vs. saved-pending-restart state and runtime availability (detected version, missing binary, or unsupported platform).
- **Desktop Protocol v4**: `features.code_agent.layerfs` reports `{ enabled, available, platform_supported, version, reason }` without exposing raw command paths or environment secrets.
- **Path isolation**:
  - The workspace ledger (`<data_dir>/layerfs-workspaces.json`) and default internal LayerFS store (`<data_dir>/layerfs/store`) stay inside `data_dir` and are protected by `LocalPaths` (`PathClass::OwnData`) and `FileToolGuard`.
  - Mounted workspaces live **outside** `data_dir` (default: `~/Library/Caches/Cortana/layerfs-mounts` when `data_dir` is `~/.cortana` on macOS, `~/.cache/cortana/layerfs-mounts` on Linux, or `<data_dir_parent>/<data_dir_name>-layerfs-mounts` for custom/isolated data directories) so Code Agent file/shell approvals classify workspace files normally (`PathClass::Normal`) while keeping Cortana's own data protected.

## 3. Security & Filtered Import (Mitigating LayerFS v2.0.1 `.gitignore` Behavior)

Verified against real `layerfs 2.0.1`: `layerfs project init <store>/<project> <folder>` imports every file in `<folder>` and ignores `.gitignore` (and refuses sockets/FIFOs/devices).

Before calling `layerfs project init`, Cortana stages a filtered copy of `source_root` into a private temporary directory and deletes the staging copy immediately after import:

1. **Unconditional security exclusions (never overridable)**:
   - Any path failing `LocalPaths::classify == PathClass::Normal` or `LocalPaths::forbidden_child_path` (`.env`, `.env.*` except templates like `.env.example`, private keys `*.pem`/`*.key`/`id_rsa`, `credentials.*`, `secrets.*`, Cortana config/data, `.claude/settings.local.json`, `.codex/config.toml`, `.git/hooks`, `.git/config`).
   - Invisible/control-character paths (`hidden_path`).
   - Unix sockets, FIFOs, and device nodes.
   - Symlinks whose targets are absolute, escape `source_root`, or point to excluded/sensitive paths.
   - Any path overlapping `LAYERFS_ROOT` or `mount_root`.
   - `.git`: if `.git` is a regular directory, hooks/config/credentials are stripped and a minimal remote-free local `[core]` config is written so `git status`/`git diff` work offline inside workspaces without exposing remote tokens or allowing accidental pushes; gitfile worktrees escaping `source_root` are skipped.
2. **Noise & `.gitignore` exclusions (default ON)**:
   - Evaluates root/nested `.gitignore` and `.git/info/exclude`, plus transient OS noise (`.DS_Store`, `Thumbs.db`), so unrelated build caches and ignored local files are not imported by default.
3. **Import digest manifest**:
   - Records SHA-256, file mode, and entry kind for every imported working-tree path in `layerfs-workspaces.json` (`base_manifest`) for exact conflict detection during delivery.

## 4. Workspace Lifecycle (`layerfs_workspace` Tool)

When `[code_agent.layerfs].enabled = true`, Cortana exposes a single cohesive tool `layerfs_workspace` (usable in both chat and background tasks):

| Action | Behavior |
| --- | --- |
| `status` | Reports runtime availability, platform support, active projects/workspaces, mount health, and any pending delivery recovery. |
| `create` | Imports `source` (or reuses an existing project for `source`, starting from its prepared `baseline` if present) and mounts an isolated host workspace. |
| `baseline_commit` | Commits prepared dependencies/build caches inside a workspace onto the project's shared `baseline` branch so future parallel forks inherit them via CoW. |
| `fork` | Forks a new parallel workspace from a project's `baseline`, an existing workspace, or a specific snapshot/commit (`at`). |
| `snapshot` | Commits the workspace's current state (including untracked files) via `layerfs workspace commit` and records a named snapshot. |
| `restore` | Rolls back a workspace to a prior snapshot commit (preserving the same `mount_path` via safety commit + `branch fork --at` + unmount/remount) or discards uncommitted dirty edits, covering untracked files. |
| `diff` | Compares workspace state against its fork `base_commit`, separating deliverable source changes from ignored build artifacts and reporting any current conflicts against `source_root`. |
| `deliver` | Conflict-checks every deliverable change against `source_root` and `base_manifest`, enforces security exclusions and Cortana's existing file/owner approval policy (respecting `bypass`), backs up overwritten files, applies changes atomically, and rolls back automatically on failure. Supports `dry_run` and selective `paths`. |
| `recover` | Reconciles active workspaces after crash/restart/daemon exit (remounting lost host mounts at their exact original `mount_path` from the persistent LayerFS store) and rolls back any interrupted `PendingDelivery` transaction. |
| `cleanup` | Unmounts and removes one workspace, all non-selected sibling workspaces (`keep_workspace`), or retires an entire LayerFS project (`delete_project = true`). Refuses dirty workspaces unless `discard = true`. |

## 5. Code Agent Call Chain, Resume (`续接`), Recovery & Zero Silent Fallback

`CodeAgentDispatcher` enforces LayerFS isolation uniformly for both `claude_code` and `codex`:

- **Zero silent fallback**: When LayerFS is enabled, any unavailability (missing `layerfs`, unsupported platform such as native Windows without WSL2, mount/init/recovery error) **denies the Code Agent tool call with an explicit error** instead of running directly in the original source directory.
- **New session (`session` omitted)**:
  - If `cwd` is already inside an active managed LayerFS workspace, verifies/recovers its mount and proceeds.
  - If `cwd` is a normal source directory, automatically provisions/mounts a LayerFS workspace (reusing an existing project's prepared baseline when present) and rewrites `call.arguments["cwd"]` to the mounted workspace path before invoking `claude_code` / `codex`.
- **Resuming a session (`session` supplied)**:
  - Resolves the bound LayerFS workspace from `(agent, session_id)` in the ledger, falling back to matching the session's recorded `cwd` from `claude-code-sessions.json` / `codex-sessions.json` (handling crashes before `after_tool_call`).
  - Auto-recovers the mount at the exact same `mount_path` if unmounted after restart/crash.
  - Refuses explicitly if the bound workspace was destroyed or if the session predates LayerFS (bound to an unmanaged host directory), preventing silent writes to the original directory.
- **Crash-safe macOS NFS durability**:
  - LayerFS v2.0.1 host NFS holds uncommitted writes in the daemon until `workspace commit`. After each Code Agent turn completes (success or error), Cortana automatically creates a fast (<2 ms) auto-checkpoint commit if uncommitted changes exist, so work survives daemon exit, crash, or restart while `diff`/`deliver` remain anchored to `workspace.base_commit`.

## 6. Safe Delivery & Conflict Handling

Delivery never touches `.git/**` or any non-`Normal` path class, and by default excludes `.gitignore`-matched build caches (e.g., `target/`, `node_modules/`).

For each deliverable path `P`, Cortana compares `source_root/P` against `project.base_manifest[P]`:
- **Added**: conflicts (`source_created`) if `source_root/P` now exists with different content.
- **Modified**: conflicts (`source_modified` / `source_deleted`) if `source_root/P` changed from its imported digest or disappeared (unless already identical to the workspace version).
- **Deleted**: conflicts (`source_modified_before_delete`) if `source_root/P` was modified after import.

If **any** conflict is detected, delivery aborts before writing a single byte to `source_root` and returns the full conflict list while keeping the workspace snapshot intact. When clean and approved, Cortana persists a `PendingDelivery` record + file backups, re-verifies hashes right before each atomic temp-file rename, and rolls back completely if any I/O error or crash occurs mid-delivery.

## 7. Platform Compatibility & Verified Upstream LayerFS v2.0.1 Behavior

- **macOS (arm64/x64)**: Supported via LayerFS host loopback NFS mount (`--host`). `--writeback` is unsupported by LayerFS on macOS and is not used.
- **Linux**: Supported via LayerFS host mount (`--host`).
- **Windows (native)**: LayerFS v2.0.1 does not support native Windows host mounts (requires WSL2). Cortana starts normally, reports `platform_supported: false` in Settings, and refuses LayerFS-backed Code Agent execution explicitly without silently falling back to the original directory.
- **Verified upstream LayerFS v2.0.1 CLI behaviors handled by Cortana**:
  - CLI `--json --detail --caller <name>` flags follow the subcommand, and structured error JSON (`Exists`, `NotFound`, `Dirty`, `Conflict`) is written to **stderr** (parsed alongside stdout).
  - `workspace status` emits `changes` as a JSON array with `changes_count: null` when untruncated; `workspace doctor` reports `"status": "ok"` (no boolean `ok` field).
  - `project export --at <commit> --path /<rel>` defaults to `--branch main`; Cortana passes `--branch <workspace.branch>` so forked-branch snapshots export accurately, and skips `commit diff` items with `"type": "dir"` during single-file export.
  - Removed branch names remain reserved until compaction; Cortana assigns monotonic unique branch names (`ws-<seq>`, `baseline-<seq>`).
  - `store compact <store>` reclaims dead object bytes when no `layerfs-daemon` holds the SQLite sidecar, and returns `Conflict: Store sidecar remains after seal` while `layerfs-daemon` remains active after host mounts in v2.0.1. `cleanup` treats `store compact` as best-effort (`freed_bytes: null` when deferred) and never stops the shared `macos-host` machine mid-session.

