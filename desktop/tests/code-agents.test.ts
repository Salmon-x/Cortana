// @vitest-environment jsdom

import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { ConfigTable } from '../src/shared/desktop';
import { readStatus, type LayerfsStatus } from '../src/shared/protocol';
import { initialConversation } from '../src/renderer/conversation';
import { Sidebar } from '../src/renderer/navigation';
import { SettingsScreen, type LeaveSettings } from '../src/renderer/screens/configuration-editor';
import { ClaudeScreen } from '../src/renderer/screens/work';

const bridge = vi.hoisted(() => ({
  request: vi.fn(), copy: vi.fn(), reveal: vi.fn(), configuration: vi.fn(),
}));
vi.mock('../src/renderer/api', () => ({ api: bridge }));

const agents = [
  { id: 'claude_code', label: 'Claude Code', enabled: true, approval: 'auto' },
  { id: 'codex', label: 'Codex', enabled: true, approval: 'ask' },
];
const code_agent = { agents, configured_default: 'codex', default: 'codex' };
const status = readStatus({ protocol: 4, features: { code_agent } });
let root: Root;
let panel: HTMLElement;
let actions: HTMLElement;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  panel = document.createElement('div');
  actions = document.createElement('header');
  document.body.append(actions, panel);
  root = createRoot(panel);
});

afterEach(() => {
  act(() => root.unmount());
  actions.remove();
  panel.remove();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

function button(label: string, element: HTMLElement = panel) {
  const found = [...element.querySelectorAll('button')].find((b) =>
    (b.getAttribute('aria-label') ?? b.textContent.trim()) === label);
  if (!found) throw new Error('Missing button ' + label);
  return found;
}

it.each([
  [{ codex: true }, true], [{ claude_code: true }, true], [{ code_agent }, true], [{}, false],
])('shows the sidebar entry when supported by %j', (features, enabled) => {
  const markup = renderToStaticMarkup(createElement(Sidebar, {
    view: 'chat', pending: 0, runningTasks: 0, channelAlerts: 0, navigate: vi.fn(),
    chat: initialConversation, controls: null, timezone: '+00:00', onJump: vi.fn(),
    features: readStatus({ protocol: 4, features }).features,
  }));
  expect(markup.includes('aria-label="Code Agent"')).toBe(enabled);
});

it.each(['/Users/sample/long project/src/workspace', 'C:\\Users\\sample\\long project\\workspace\\'])('keeps the full directory accessible for %s', async (cwd) => {
  bridge.request.mockResolvedValue({ enabled: true, agents, sessions: [{
    id: 'sample', agent: 'codex', agent_label: 'Codex', cwd, title: 'Test', turns: 3,
    last_used: 100, last_request: 'check', last_reply: 'done', context_tokens: 400, running: false,
  }] });
  await act(async () => root.render(createElement(ClaudeScreen, { notify: vi.fn(), actions, configure: vi.fn() })));
  const path = panel.querySelector<HTMLElement>('.session-card summary .path')!;
  expect(path.textContent).toBe('workspace');
  expect(path.title).toBe(cwd);
  expect(panel.querySelector('.session-summaries code')?.textContent).toBe(cwd);
});

it('filters a shared ID, resumes and reveals the selected agent, and links settings', async () => {
  const sessions = agents.map((agent) => ({
    id: 'same', agent: agent.id, agent_label: agent.label, cwd: '/repo/' + agent.id, title: 'Test',
    turns: 1, last_used: 100, last_request: null, last_reply: null, context_tokens: null, running: false,
  }));
  bridge.request.mockResolvedValue({ enabled: true, agents, sessions, default_agent: 'codex' });
  bridge.reveal.mockResolvedValue(undefined);
  const configure = vi.fn();
  await act(async () => root.render(createElement(ClaudeScreen, { notify: vi.fn(), actions, configure })));
  expect(bridge.request).toHaveBeenCalledWith('code_sessions');
  expect(panel.querySelectorAll('.session-card')).toHaveLength(2);
  act(() => button('Codex').click());
  expect(panel.querySelectorAll('.session-card')).toHaveLength(1);
  expect(panel.querySelector('.session-card')?.textContent).toContain('Codex');
  await act(async () => button('复制继续命令').click());
  expect(bridge.copy).toHaveBeenCalledWith(expect.stringContaining('codex resume'));
  act(() => panel.querySelector<HTMLButtonElement>('.session-card .actions button:last-child')!.click());
  expect(bridge.reveal).toHaveBeenCalledWith({ kind: 'session', id: 'same', agent: 'codex' });
  act(() => button('全部').click());
  const search = panel.querySelector('input')!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(search, 'CLAUDE_CODE');
    search.dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(panel.querySelectorAll('.session-card')).toHaveLength(1);
  await act(async () => button('复制继续命令').click());
  expect(bridge.copy).toHaveBeenLastCalledWith(expect.stringContaining('claude --resume'));
  act(() => button('配置 Code Agent', actions).click());
  expect(configure).toHaveBeenCalledOnce();
});

it('keeps the preferred agent during a pending removal and restores redacted settings without an edit', async () => {
  // jsdom does not implement the native modal lifecycle.
  HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
  const settings = { model: { name: 'offline' }, code_agent: { default: 'codex' },
    claude_code: { args: [], approval: 'auto' }, codex: { args: null, approval: 'ask' } };
  bridge.configuration.mockResolvedValue({ ok: true, snapshot: { settings, revision: 'v1', default_prompt: '' } });
  bridge.request.mockResolvedValue(status);
  const guard = { current: null as LeaveSettings | null };
  await act(async () => root.render(createElement(SettingsScreen, {
    backend: { phase: 'ready', status, configPath: '', generation: 1, pid: null, error: null,
      channels: null, proxyConfigured: false, retryAt: null, stoppingChannels: false },
    prefs: { theme: 'system', sidebarCollapsed: false, sidebarWidth: 220, activityRailWidth: 300,
      notifications: false, globalShortcut: false, openAtLogin: false, confirmQuit: false },
    guard, entry: { page: 'general' }, saved: vi.fn(), restart: vi.fn(), restarting: false,
    needsRestart: false, actions, notify: vi.fn(), save: vi.fn(), openChannels: vi.fn(), now: 0, loginItemAvailable: false,
  })));
  expect(panel.querySelector('.backend-details')?.textContent).toContain('Codex（默认）、Claude Code');
  const overview = () => button('Code Agent', panel.querySelector<HTMLElement>('.config-nav')!).click();
  act(overview);
  expect(button('配置 Codex').textContent).toContain('默认');
  act(() => button('配置 Codex').click());
  expect(panel.textContent).toContain('已隐藏整组内容');
  act(() => button('停用并移除配置').click());
  expect(panel.querySelector('dialog')?.textContent).toContain('自动回退到 Claude Code');
  act(() => button('停用并移除').click());
  expect(panel.textContent).toContain('待停用 Codex');
  act(overview);
  expect(button('配置 Claude Code').textContent).toContain('默认');
  expect(button('配置 Codex').textContent).toContain('待停用');
  expect(panel.querySelector<HTMLSelectElement>('[data-field="code_agent.default"] select')?.value).toBe('codex');
  expect(panel.querySelector('[aria-label="Code Agent"] [aria-label="未保存"]')).toBeTruthy();
  expect(actions.querySelector('.config-save-bar .primary')?.textContent).toBe('保存更改');
  const leave = vi.fn();
  act(() => guard.current!(leave));
  const dialog = panel.querySelector('dialog')!;
  expect(dialog.querySelector('h2')?.textContent).toBe('放弃未保存的设置？');
  expect(dialog.getAttribute('aria-describedby')).toBe(dialog.querySelector('p')?.id);
  act(() => { dialog.dispatchEvent(new Event('cancel', { cancelable: true })); });
  expect(leave).not.toHaveBeenCalled();
  expect(panel.querySelector('dialog')).toBeNull();
  expect(button('配置 Codex').textContent).toContain('待停用');
  act(() => button('配置 Codex').click());
  act(() => button('恢复配置').click());
  expect(actions.textContent).not.toContain('保存更改');
  expect(guard.current).toBeNull();
  expect(panel.textContent).toContain('已隐藏整组内容');
});

function enterText(input: HTMLInputElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

const missingLayerfs: LayerfsStatus = {
  enabled: false, available: false, platform_supported: true, version: null,
  reason: '未找到 layerfs 可执行文件，请安装 LayerFS 或在设置中指定正确命令。',
};
const legacySettings = { model: { name: 'offline' }, claude_code: {}, codex: {} };

async function renderLayerfs(layerfs = missingLayerfs, settings: ConfigTable = legacySettings) {
  const withLayerfs = readStatus({ protocol: 4, features: { code_agent: { ...code_agent, layerfs } } });
  expect(withLayerfs.features.code_agent?.layerfs).toEqual(layerfs);
  bridge.configuration.mockResolvedValue({ ok: true, snapshot: { settings, revision: 'v1', default_prompt: '' } });
  bridge.request.mockResolvedValue(withLayerfs);
  const guard = { current: null as LeaveSettings | null };
  const saved = vi.fn();
  const render = (generation: number, needsRestart: boolean) => act(async () => root.render(createElement(SettingsScreen, {
    backend: { phase: 'ready', status: withLayerfs, configPath: '', generation, pid: null, error: null,
      channels: null, proxyConfigured: false, retryAt: null, stoppingChannels: false },
    prefs: { theme: 'system', sidebarCollapsed: false, sidebarWidth: 220, activityRailWidth: 300,
      notifications: false, globalShortcut: false, openAtLogin: false, confirmQuit: false },
    guard, entry: { page: 'code_agent' }, saved, restart: vi.fn(), restarting: false,
    needsRestart, actions, notify: vi.fn(), save: vi.fn(), openChannels: vi.fn(), now: 0, loginItemAvailable: false,
  })));
  await render(1, false);
  const card = panel.querySelector<HTMLElement>('section[aria-label="LayerFS"]')!;
  const toggle = card.querySelector<HTMLInputElement>('input[role="switch"]')!;
  const paths = card.querySelector('details')!;
  const save = async (next: ConfigTable) => {
    bridge.configuration.mockResolvedValueOnce({ ok: true, snapshot: { settings: next, revision: 'v2', default_prompt: '' } });
    await act(async () => button('保存更改', actions).click());
    expect(saved).toHaveBeenCalledOnce();
    await render(1, true);
  };
  return { card, toggle, paths, guard, save, render };
}

it('parses features.code_agent.layerfs and renders the LayerFS settings card under Code Agent', async () => {
  const { card, toggle, paths } = await renderLayerfs();
  expect(card).toBeTruthy();
  expect(card.textContent).toContain('已关闭（默认）');
  expect(card.textContent).toContain('缺少依赖');
  expect(card.dataset.state).toBeUndefined();
  expect(card.querySelector('.badge.warning')).toBeNull();
  expect(paths.open).toBe(false);
  expect(toggle.checked).toBe(false);
  act(() => toggle.click());
  expect(card.textContent).toContain('待保存开启');
  expect(actions.textContent).toContain('保存更改');
  expect(card.dataset.state).toBe('warning');
  expect(card.querySelector('.card-header .badge.warning')?.textContent).toBe('待保存开启');
  expect(card.querySelector('.layerfs-status .badge.warning')?.textContent).toBe('缺少依赖');
  expect(paths.open).toBe(true);
});

it('leaves no pending edit after toggling LayerFS on and off in a legacy config', async () => {
  const { toggle, guard } = await renderLayerfs();
  act(() => toggle.click());
  expect(guard.current).toBeTruthy();
  act(() => toggle.click());
  expect(toggle.checked).toBe(false);
  expect(guard.current).toBeNull();
  expect(actions.querySelector('.config-save-bar')).toBeNull();
  expect(panel.querySelector('[aria-label="未保存"]')).toBeNull();
  expect(bridge.configuration).toHaveBeenCalledTimes(1);
});

it('saves the LayerFS switch alone and promotes restart while the running backend is still off', async () => {
  const { card, toggle, save } = await renderLayerfs();
  act(() => toggle.click());
  await save({ ...legacySettings, code_agent: { layerfs: { enabled: true } } });
  expect(bridge.configuration).toHaveBeenLastCalledWith({
    action: 'save', revision: 'v1', edits: [{ path: ['code_agent', 'layerfs', 'enabled'], value: true }],
  });
  expect(card.querySelector('.card-header .badge.warning')?.textContent).toBe('已保存开启 · 重启后端后生效');
  expect(panel.querySelector('.config-notice')?.textContent).toBe('已保存，重启后端后生效。');
  expect(button('重启后端', actions).classList.contains('primary')).toBe(true);
});

it('tracks a command-only edit until the next backend generation even when LayerFS stays active', async () => {
  const active = { enabled: true, available: true, platform_supported: true, version: '2.0.1', reason: null };
  const settings = { ...legacySettings, code_agent: { layerfs: { enabled: true } } };
  const { card, paths, save, render } = await renderLayerfs(active, settings);
  const badge = card.querySelector('.card-header .badge')!;
  expect(card.dataset.state).toBe('active');
  expect(paths.open).toBe(false);
  act(() => paths.querySelector('summary')!.click());
  const input = paths.querySelector<HTMLInputElement>('[aria-label="LayerFS 命令"]')!;
  const command = '/opt/bin/layerfs';
  enterText(input, command);
  expect(badge.textContent).toBe('待保存更改');
  await save({ ...settings, code_agent: { layerfs: { enabled: true, command } } });
  expect(bridge.configuration).toHaveBeenLastCalledWith({
    action: 'save', revision: 'v1', edits: [{ path: ['code_agent', 'layerfs', 'command'], value: command }],
  });
  expect(badge.textContent).toBe('已保存更改 · 重启后端后生效');
  await render(2, false);
  expect(badge.textContent).toBe('当前后端已开启');
  // A later save for another category must not revive the LayerFS restart hint.
  await render(2, true);
  expect(badge.textContent).toBe('当前后端已开启');
});

it('opens collapsed paths before focusing the same LayerFS search result again', async () => {
  const { paths } = await renderLayerfs();
  const search = panel.querySelector<HTMLInputElement>('[aria-label="搜索设置"]')!;
  const command = paths.querySelector<HTMLInputElement>('[aria-label="LayerFS 命令"]')!;
  // jsdom has no layout and does not implement scrollIntoView.
  vi.stubGlobal('CSS', { escape: (field: string) => field });
  command.closest<HTMLElement>('[data-field]')!.scrollIntoView = () => { expect(paths.open).toBe(true); };
  const findCommand = async () => {
    search.focus();
    enterText(search, 'layerfs.command');
    act(() => { search.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    await act(async () => { await new Promise(requestAnimationFrame); });
    expect(document.activeElement).toBe(command);
    expect(paths.open).toBe(true);
  };
  await findCommand();
  await act(async () => {
    const toggled = new Promise((resolve) => paths.addEventListener('toggle', resolve, { once: true }));
    paths.querySelector('summary')!.click();
    await toggled;
  });
  expect(paths.open).toBe(false);
  await findCommand();
});

it('distinguishes an unsupported platform from a missing executable', async () => {
  const { card } = await renderLayerfs({ ...missingLayerfs, platform_supported: false, reason: '不支持本机挂载。' });
  expect(card.querySelector('.layerfs-status .badge.danger')?.textContent).toBe('平台不支持');
});
