import { shell, systemPreferences } from 'electron';
import { execFile } from 'node:child_process';
import { realpath } from 'node:fs/promises';
import { basename, dirname } from 'node:path';
import { promisify } from 'node:util';
import type { MacPermissions, PermissionAction } from '../shared/desktop.js';
import type { Status } from '../shared/protocol.js';

const exec = promisify(execFile);
/** The bundle running this process, shared by reveal and native file dragging. */
export const appPath = dirname(dirname(dirname(process.execPath)));
const panes = {
  accessibility: 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility',
  'screen-recording': 'x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture',
};

interface Host {
  peekaboo: Status['features']['peekaboo'];
  env: NodeJS.ProcessEnv;
  cwd: string;
}

// Resolve Homebrew's moving symlink for Finder. Never launch a command or open
// a path taken from a model reply, a tool result, or an IPC argument.
async function executable(host: Host) {
  const command = host.peekaboo?.command;
  if (command !== '/opt/homebrew/bin/peekaboo' && command !== '/usr/local/bin/peekaboo') return;
  const path = await realpath(command).catch(() => '');
  return /^\/(opt\/homebrew|usr\/local)\/Cellar\/peekaboo\/[^/]+\/bin\/peekaboo$/.test(path) || path === command
    ? path : undefined;
}

async function peekaboo(host: Host, file: string, args: string[]) {
  const { stdout } = await exec(file, [...args, '--json'], {
    cwd: host.cwd, env: host.env, timeout: args[1] === 'status' ? 5000 : 60_000,
    killSignal: 'SIGKILL', maxBuffer: 256 * 1024, encoding: 'utf8',
  });
  return stdout;
}

/** Read only the selected host, even if another source has both permissions. */
export function selectedPermissions(json: string): Pick<MacPermissions, 'source' | 'bridge' | 'grants'> {
  const { success, data } = JSON.parse(json);
  const selected = success === true && Array.isArray(data?.sources)
    ? data.sources.find((row: { isSelected?: boolean }) => row?.isSelected === true) : null;
  if (!selected || !['local', 'bridge'].includes(selected.source) ||
      selected.source !== data.selectedSource || !Array.isArray(selected.permissions)) {
    throw new Error('无法识别 Peekaboo 权限来源。');
  }
  const granted = (name: string) => {
    const value = selected.permissions.find((row: { name?: string }) => row?.name === name)?.isGranted;
    if (typeof value !== 'boolean') throw new Error('Peekaboo 返回的权限状态不完整。');
    return value;
  };
  const local = selected.source === 'local';
  return {
    source: local ? 'local' : 'bridge',
    bridge: !local && typeof selected.displayName === 'string' ? selected.displayName.slice(0, 100) : undefined,
    grants: { accessibility: granted('Accessibility'), 'screen-recording': granted('Screen Recording') },
  };
}

function appGrants(): MacPermissions['grants'] {
  const screen = systemPreferences.getMediaAccessStatus('screen');
  return {
    accessibility: systemPreferences.isTrustedAccessibilityClient(false),
    'screen-recording': screen === 'unknown' ? null : screen === 'granted',
  };
}

/** The Electron host alone cannot attest to a separate Peekaboo runtime. */
export async function macPermissions(host: Host): Promise<MacPermissions> {
  const base = { macOS: parseInt(process.getSystemVersion()), app: { name: basename(appPath, '.app'), path: appPath } };
  if (!host.peekaboo) return { ...base, source: 'app', grants: appGrants() };
  const file = await executable(host);
  if (file) {
    try {
      const status = selectedPermissions(await peekaboo(host, file, ['permissions', 'status', '--all-sources']));
      if (status.source === 'bridge') {
        // "Peekaboo Bridge" is also the label for the Homebrew daemon. It is
        // not an app the owner can find in /Applications.
        try {
          const { success, data } = JSON.parse(await peekaboo(host, file, ['bridge', 'status']));
          const handshake = data?.selected?.handshake;
          if (success === true && data.selected.source === 'remote' && handshake?.hostKind === 'onDemand') {
            // macOS can attribute this daemon's requests to the app that
            // launched it. Granting the CLI file alone won't satisfy that check.
            return { ...base, source: 'daemon', executable: file, grants: status.grants, appGrants: appGrants() };
          }
        } catch { /* Keep the selected Bridge grants when host details are unavailable. */ }
      }
      return { ...base, executable: file, ...status };
    } catch { /* The CLI's diagnostic output can contain local configuration. */ }
  }
  return { ...base, source: 'unavailable', executable: file, grants: { accessibility: null, 'screen-recording': null } };
}

/** Explicit UI gestures only. System Settings URLs stay outside the ordinary link handler. */
export async function permissionAction(host: Host, input: PermissionAction) {
  if (input?.action === 'reveal') {
    const path = input.target === 'app' ? appPath
      : input.target === 'peekaboo' ? await executable(host) : undefined;
    if (!path) throw new Error('找不到这个文件，请重新检查。');
    shell.showItemInFolder(path);
    return;
  }
  if ((input?.action !== 'request' && input?.action !== 'settings') ||
      (input.permission !== 'accessibility' && input.permission !== 'screen-recording')) {
    throw new Error('无效的权限请求。');
  }
  const kind = input.permission;
  if (input.action === 'settings') return shell.openExternal(panes[kind]);
  const current = await macPermissions(host);
  if (current.grants[kind] === true) return;
  const forApp = current.source === 'daemon' && current.appGrants?.[kind] === false;
  if ((forApp || current.source === 'app') && kind === 'accessibility') {
    systemPreferences.isTrustedAccessibilityClient(true);
    return;
  }
  if ((current.source === 'local' || forApp) && current.executable) {
    try {
      await peekaboo(host, current.executable, ['permissions', 'request', kind, '--no-remote']);
      return;
    } catch { throw new Error('未能完成系统请求，请打开系统设置手动授权。'); }
  }
  throw new Error('请打开系统设置手动授权。');
}
