import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { macPermissions, permissionAction, selectedPermissions } from '../src/main/permissions';
import { readStatus } from '../src/shared/protocol';
import { externalUrl, type PermissionAction } from '../src/shared/desktop';

const mocks = vi.hoisted(() => ({
  open: vi.fn(), reveal: vi.fn(), trusted: vi.fn(), screen: vi.fn(), execute: vi.fn(), realpath: vi.fn(),
}));
vi.mock('electron', () => ({
  shell: { openExternal: mocks.open, showItemInFolder: mocks.reveal },
  systemPreferences: { isTrustedAccessibilityClient: mocks.trusted, getMediaAccessStatus: mocks.screen },
}));
vi.mock('node:fs/promises', () => ({ realpath: mocks.realpath }));
vi.mock('node:child_process', () => ({ execFile: mocks.execute }));

const peekaboo = { server: 'mac', command: '/opt/homebrew/bin/peekaboo' } as const;
const host = { peekaboo, cwd: '/home', env: {} };
const binary = '/opt/homebrew/Cellar/peekaboo/4.9.10/bin/peekaboo';
function status(selectedSource = 'local') {
  const sources = ['local', 'bridge'].map((source) => ({
    source, isSelected: source === selectedSource, displayName: source === 'local' ? 'local runtime' : 'Peekaboo Bridge',
    permissions: [
      { name: 'Accessibility', isGranted: source === 'bridge' },
      { name: 'Screen Recording', isGranted: source === 'local' },
      { name: 'Event Synthesizing', isGranted: false },
    ],
  }));
  return JSON.stringify({ success: true, data: { selectedSource, sources }, debug_logs: ['private'] });
}

beforeEach(() => {
  vi.stubGlobal('process', Object.assign(Object.create(process), { getSystemVersion: () => '27.0.1' }));
  mocks.realpath.mockResolvedValue(binary);
  mocks.execute.mockImplementation((_path, _args, _options, done) => done(null, { stdout: status() }));
});
afterEach(() => { vi.unstubAllGlobals(); vi.resetAllMocks(); });

it('accepts only an advertised direct Homebrew launch and never takes a command from IPC', async () => {
  const read = (command: string, mcp = true) =>
    readStatus({ protocol: 4, features: { mcp, peekaboo: { ...peekaboo, command, env: { TOKEN: 'private' } } } }).features.peekaboo;
  expect(read(peekaboo.command)).toEqual(peekaboo);
  expect(read('/tmp/peekaboo')).toBeUndefined();
  expect(read(peekaboo.command, false)).toBeUndefined();
  for (const bad of [null, { action: 'settings', permission: 'camera' }, { action: 'request', permission: '--help' },
    { action: 'reveal', target: '/tmp' }, { action: 'open', permission: 'accessibility' }]) {
    await expect(permissionAction(host, bad as PermissionAction)).rejects.toThrow();
  }
  expect(mocks.open).not.toHaveBeenCalled();
  expect(mocks.reveal).not.toHaveBeenCalled();
  expect(mocks.execute).not.toHaveBeenCalled();
});

it('isolates fixed system panes from ordinary model links and reveals only the resolved binary', async () => {
  for (const [permission, pane] of [['accessibility', 'Accessibility'], ['screen-recording', 'ScreenCapture']] as const) {
    const url = 'x-apple.systempreferences:com.apple.preference.security?Privacy_' + pane;
    expect(externalUrl(url)).toBeNull();
    await permissionAction(host, { action: 'settings', permission });
    expect(mocks.open).toHaveBeenLastCalledWith(url);
  }
  await permissionAction(host, { action: 'reveal', target: 'peekaboo' });
  expect(mocks.reveal).toHaveBeenCalledWith(binary);
  expect(mocks.execute).not.toHaveBeenCalled();
});

it('checks the selected source again before requesting one missing grant', async () => {
  await permissionAction(host, { action: 'request', permission: 'accessibility' });
  await permissionAction(host, { action: 'request', permission: 'screen-recording' });
  expect(mocks.execute.mock.calls.map(([file, args]) => [file, args])).toEqual([
    [binary, ['permissions', 'status', '--all-sources', '--json']],
    [binary, ['permissions', 'request', 'accessibility', '--no-remote', '--json']],
    [binary, ['permissions', 'status', '--all-sources', '--json']],
  ]);
  expect(mocks.trusted).not.toHaveBeenCalled();
});

it('never merges local grants into a Bridge snapshot or prompts the wrong host', async () => {
  mocks.execute.mockImplementation((_path, _args, _options, done) => done(null, { stdout: status('bridge') }));
  expect(await macPermissions(host)).toMatchObject({
    source: 'bridge', bridge: 'Peekaboo Bridge', grants: { accessibility: true, 'screen-recording': false },
  });
  await expect(permissionAction(host, { action: 'request', permission: 'screen-recording' })).rejects.toThrow();
  expect(mocks.execute.mock.calls.every(([, args]) => args[1] === 'status')).toBe(true);
  expect(() => selectedPermissions(status('unknown'))).toThrow();
});

function useDaemon() {
  const handshake = { hostKind: 'onDemand', hostIdentity: { bundleIdentifier: 'boo.peekaboo.peekaboo' } };
  const details = JSON.stringify({ success: true, data: { selected: { source: 'remote', handshake } } });
  mocks.execute.mockImplementation((_path, args, _options, done) =>
    done(null, { stdout: args[0] === 'bridge' ? details : status('bridge') }));
}

it('keeps app grants separate when a shared daemon cannot use them', async () => {
  useDaemon();
  mocks.trusted.mockReturnValue(true);
  mocks.screen.mockReturnValue('granted');
  expect(await macPermissions(host)).toMatchObject({
    source: 'daemon', executable: binary, grants: { accessibility: true, 'screen-recording': false },
    appGrants: { accessibility: true, 'screen-recording': true },
  });
  await expect(permissionAction(host, { action: 'request', permission: 'screen-recording' })).rejects.toThrow();
  expect(mocks.execute.mock.calls.every(([, args]) => args[1] === 'status')).toBe(true);
});

it('requests a missing daemon grant for the launching app only after an explicit action', async () => {
  useDaemon();
  mocks.trusted.mockReturnValue(false);
  mocks.screen.mockReturnValue('denied');
  await permissionAction(host, { action: 'request', permission: 'screen-recording' });
  expect(mocks.execute.mock.calls.at(-1)?.[1]).toEqual(['permissions', 'request', 'screen-recording', '--no-remote', '--json']);
  expect(mocks.trusted).not.toHaveBeenCalledWith(true);
  await permissionAction(host, { action: 'request', permission: 'accessibility' });
  expect(mocks.trusted).not.toHaveBeenCalledWith(true);
});

it('uses the desktop accessibility prompt for a missing grant, never a daemon restart', async () => {
  useDaemon();
  mocks.trusted.mockReturnValue(false);
  const snapshot = JSON.parse(status('bridge'));
  snapshot.data.sources[1].permissions[0].isGranted = false;
  mocks.execute.mockImplementationOnce((_path, _args, _options, done) => done(null, { stdout: JSON.stringify(snapshot) }));
  await permissionAction(host, { action: 'request', permission: 'accessibility' });
  expect(mocks.trusted.mock.calls).toEqual([[false], [true]]);
  expect(mocks.execute.mock.calls.every(([, args]) => args[1] === 'status')).toBe(true);
});

it('reports unknown for a malformed response or unexpected symlink without falling back to Electron', async () => {
  const unknown = { source: 'unavailable', grants: { accessibility: null, 'screen-recording': null } };
  mocks.execute.mockImplementation((_path, _args, _options, done) => done(null, { stdout: 'private' }));
  expect(await macPermissions(host)).toMatchObject(unknown);
  mocks.realpath.mockResolvedValue('/tmp/peekaboo');
  expect(await macPermissions(host)).toMatchObject(unknown);
  expect(mocks.execute).toHaveBeenCalledTimes(1);
  expect(mocks.trusted).not.toHaveBeenCalled();
});

it('checks the app without triggering an accessibility prompt or capturing any content', async () => {
  mocks.trusted.mockReturnValue(false);
  mocks.screen.mockReturnValue('unknown');
  expect(await macPermissions({ ...host, peekaboo: undefined })).toMatchObject({
    source: 'app', grants: { accessibility: false, 'screen-recording': null },
  });
  expect(mocks.trusted).toHaveBeenCalledWith(false);
  expect(mocks.screen).toHaveBeenCalledWith('screen');
  expect(mocks.execute).not.toHaveBeenCalled();
});
