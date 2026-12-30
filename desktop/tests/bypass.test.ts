// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { GeneralSettings } from '../src/renderer/screens/settings';
import { PermissionGuide } from '../src/renderer/screens/permissions';
import { readStatus, type Status } from '../src/shared/protocol';
import type { BackendState, MacPermissions, Preferences } from '../src/shared/desktop';

const api = vi.hoisted(() => ({
  macPermissions: vi.fn(),
  permissionAction: vi.fn(),
  dragPermissionApp: vi.fn(),
  copy: vi.fn(),
  logs: vi.fn(),
  request: vi.fn(),
  restart: vi.fn(),
  openPath: vi.fn(),
}));
vi.mock('../src/renderer/api', () => ({ api }));

let root: Root;

const baseStatus = (bypass: boolean): Status => ({
  protocol: 4,
  version: '0.1.0',
  config_path: '/tmp/config.toml',
  data_dir: '/tmp/data',
  timezone: '+08:00',
  model: 'test-model',
  tape: 'desktop',
  features: {
    bypass,
    claude_code: false,
    codex: false,
    files: 'ask',
    shell: 'ask',
    mcp: false,
    sleep_idle_minutes: 0,
  },
});

const basePrefs: Preferences = {
  theme: 'system',
  sidebarCollapsed: false,
  sidebarWidth: 220,
  activityRailWidth: 304,
  notifications: true,
  globalShortcut: true,
  openAtLogin: false,
  confirmQuit: true,
};

const readyBackend = (bypass: boolean, generation = 1): BackendState => ({
  phase: 'ready',
  generation,
  pid: 12345 + generation,
  configPath: '/tmp/config.toml',
  status: baseStatus(bypass),
  error: null,
  channels: null,
  proxyConfigured: false,
  retryAt: null,
  stoppingChannels: false,
});

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  root = createRoot(document.body.appendChild(document.createElement('div')));
  const permissions: MacPermissions = {
    macOS: 27,
    source: 'local',
    app: { name: 'Cortana', path: '/apps/Cortana.app' },
    executable: '/usr/local/bin/peekaboo',
    grants: { accessibility: false, 'screen-recording': false },
  };
  api.macPermissions.mockResolvedValue(permissions);
  api.logs.mockResolvedValue('');
});

afterEach(async () => {
  await act(async () => root.unmount());
  document.body.replaceChildren();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

it('parses features.bypass from protocol status and defaults omitted field to false', () => {
  const payload = {
    protocol: 4,
    version: '0.1.0',
    config_path: '/tmp/config.toml',
    data_dir: '/tmp/data',
    timezone: '+08:00',
    model: 'test',
    tape: 'desktop',
    features: { claude_code: false, codex: false, files: 'ask', shell: null, mcp: false, sleep_idle_minutes: 0 },
  };
  expect(readStatus(payload)?.features.bypass).toBe(false);
  expect(readStatus({ ...payload, features: { ...payload.features, bypass: true } })?.features.bypass).toBe(true);
});

it('shows truthful global bypass states across OFF, pending save, pending restart, and active ON', async () => {
  const render = async (enabled: boolean, saved: boolean, active: boolean, generation = 1) => {
    api.request.mockResolvedValue(baseStatus(active));
    const onChange = vi.fn();
    await act(async () => {
      root.render(createElement(GeneralSettings, {
        backend: readyBackend(active, generation),
        prefs: basePrefs,
        loginItemAvailable: true,
        now: Date.now(),
        save: async () => {},
        editDirectory: () => {},
        notify: () => {},
        bypass: { enabled, saved, active, loading: false, saving: false, dirty: enabled !== saved, onChange },
      }));
    });
    return onChange;
  };

  // 1. Default OFF
  const onChange = await render(false, false, false, 1);
  expect(document.body.textContent).toContain('全局 Bypass');
  expect(document.body.textContent).toContain('已关闭（默认）');
  const warning = () => document.querySelector('.bypass-settings[data-warning] .badge.warning');
  expect(warning()).toBeNull();
  expect(document.querySelector('.bypass-boundaries strong')?.textContent).toBe('仍保留的边界');
  const toggle = document.querySelector<HTMLInputElement>('input[aria-label="开启全局 Bypass"]');
  expect(toggle?.checked).toBe(false);
  await act(async () => { toggle!.click(); });
  expect(onChange).toHaveBeenCalledWith(true);

  // 2. Toggled ON in draft, not saved yet
  await render(true, false, false, 1);
  expect(document.body.textContent).toContain('待保存开启');
  expect(warning()?.textContent).toBe('待保存开启');

  // 3. Saved ON in config.toml, backend still running with OFF
  await render(true, true, false, 1);
  expect(document.body.textContent).toContain('已保存开启 · 重启后端后生效');
  expect(warning()).not.toBeNull();

  // 4. Backend restarted (new generation) with bypass = true active
  await render(true, true, true, 2);
  expect(document.body.textContent).toContain('当前后端已开启');
  expect(document.body.textContent).toContain('已开启');

  // 5. Saved OFF in config.toml, backend still running with ON
  await render(false, false, true, 2);
  expect(document.body.textContent).toContain('已保存关闭 · 重启后端后生效');
  expect(warning()).not.toBeNull();
  await render(false, false, false, 3);
  expect(warning()).toBeNull();
});

it('clarifies in PermissionGuide that macOS system permissions are independent of global bypass', async () => {
  api.macPermissions.mockResolvedValue({
    macOS: 27,
    source: 'local',
    app: { name: 'Cortana', path: '/apps/Cortana.app' },
    executable: '/usr/local/bin/peekaboo',
    grants: { accessibility: true, 'screen-recording': true },
  });
  await act(async () => root.render(createElement(PermissionGuide, { bypassActive: true })));
  expect(document.body.textContent).toContain('系统权限由 macOS 独立管控；Cortana 内部工具审批当前处于全局 Bypass 模式。');
});
