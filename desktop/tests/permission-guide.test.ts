// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { matchingSettings } from '../src/renderer/configuration';
import { needsMacPermissions, PermissionGuide } from '../src/renderer/screens/permissions';
import type { MacPermissions } from '../src/shared/desktop';
import type { StepTrace } from '../src/shared/protocol';

const api = vi.hoisted(() => ({ macPermissions: vi.fn(), permissionAction: vi.fn(), copy: vi.fn() }));
vi.mock('../src/renderer/api', () => ({ api }));

it('offers the guide for a blocked reply, a mounted tool or an MCP denial, without invoking the system', () => {
  expect(needsMacPermissions('海报已保存到下载文件夹。给 Peekaboo 开启辅助功能和录屏权限后，我就能继续发布。')).toBe(true);
  expect(needsMacPermissions('Open Cortana → 设置 → 系统权限')).toBe(true);
  expect(needsMacPermissions('Peekaboo needs Screen Recording permission.')).toBe(true);
  expect(needsMacPermissions('Peekaboo 的录屏和辅助功能权限均已开启。')).toBe(false);
  expect(needsMacPermissions('文件夹访问权限不足。')).toBe(false);
  const trace: StepTrace[] = [{ step: 1, status: 'done', tools: [{
    name: 'mcp_call', summary: 'my_mac/see', status: 'error', output: 'Screen Recording permission required', call_id: '1',
  }] }];
  expect(needsMacPermissions('', trace, 'my_mac')).toBe(true);
  expect(needsMacPermissions('', trace, 'other')).toBe(false);
  trace[0].tools[0].name = 'my_mac__see';
  expect(needsMacPermissions('', trace, 'my_mac')).toBe(true);
  trace[0].tools[0].status = 'done';
  expect(needsMacPermissions('', trace, 'my_mac')).toBe(false);
  expect(api.macPermissions).not.toHaveBeenCalled();
  expect(api.permissionAction).not.toHaveBeenCalled();
  for (const query of ['peekaboo', '录屏', '设备控制', '辅助功能', '屏幕录制']) {
    expect(matchingSettings(query, {})[0].page).toBe('permissions');
  }
});

let root: Root;
let data: MacPermissions;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  root = createRoot(document.body.appendChild(document.createElement('div')));
  data = {
    macOS: 27, source: 'local', app: { name: 'Cortana', path: '/apps/Cortana.app' },
    executable: '/opt/homebrew/Cellar/peekaboo/version/bin/peekaboo',
    grants: { accessibility: false, 'screen-recording': false },
  };
  api.macPermissions.mockImplementation(async () => data);
});
afterEach(async () => {
  await act(async () => root.unmount());
  document.body.replaceChildren();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});
const click = async (label: string) => {
  const button = document.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
  expect(button).toBeTruthy();
  await act(async () => button!.click());
};

it('requires a click, checks again after a prompt and on focus, and only replies by explicit choice', async () => {
  const reply = vi.fn();
  await act(async () => root.render(createElement(PermissionGuide, { close: vi.fn(), reply })));
  expect(document.body.textContent).toContain('已开启 0/2');
  expect(api.permissionAction).not.toHaveBeenCalled();
  await click('复制 Cortana.app 路径');
  expect(api.copy).toHaveBeenCalledWith(data.app.path);
  await click('在访达中显示 peekaboo');
  expect(api.permissionAction).toHaveBeenLastCalledWith({ action: 'reveal', target: 'peekaboo' });
  data = { ...data, grants: { accessibility: true, 'screen-recording': false } };
  await click('申请设备控制与数据访问');
  expect(api.permissionAction).toHaveBeenLastCalledWith({ action: 'request', permission: 'accessibility' });
  expect(document.body.textContent).toContain('已开启 1/2');
  await click('打开录屏与系统录音设置');
  expect(api.permissionAction).toHaveBeenLastCalledWith({ action: 'settings', permission: 'screen-recording' });
  data = { ...data, grants: { accessibility: true, 'screen-recording': true } };
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(document.body.textContent).toContain('已开启 2/2');
  expect(document.querySelector('details')).toBeNull();
  expect(reply).not.toHaveBeenCalled();
  await act(async () => document.querySelector<HTMLButtonElement>('footer button.primary')!.click());
  expect(reply).toHaveBeenCalledOnce();
});

it('offers manual recovery after a dismissed prompt and never displays stale success on failure', async () => {
  data.macOS = 26;
  await act(async () => root.render(createElement(PermissionGuide)));
  await click('申请辅助功能');
  expect(document.querySelector('[aria-label="申请辅助功能"]')).toBeNull();
  await click('打开辅助功能设置');
  expect(document.body.textContent).toContain('重新打开');
  data = { ...data, source: 'bridge', bridge: 'Unrelated host', grants: { accessibility: true, 'screen-recording': true } };
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(document.body.textContent).toContain('已开启 2/2');
  api.macPermissions.mockRejectedValueOnce(new Error('private'));
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(document.body.textContent).not.toContain('已开启');
  expect(document.body.textContent).not.toContain('private');
  expect(document.querySelector('[role=alert]')).toBeTruthy();
});

it('keeps the daemon binary accessible even when both permissions are already granted', async () => {
  data = { ...data, source: 'daemon', grants: { accessibility: true, 'screen-recording': true } };
  await act(async () => root.render(createElement(PermissionGuide)));
  expect(document.body.textContent).toContain('查看 Peekaboo 的位置');
  expect(document.body.textContent).not.toContain(data.app.path);
  await click('在访达中显示 peekaboo');
  expect(api.permissionAction).toHaveBeenCalledWith({ action: 'reveal', target: 'peekaboo' });
  expect(document.querySelectorAll('.permission-row button')).toHaveLength(0);
});
