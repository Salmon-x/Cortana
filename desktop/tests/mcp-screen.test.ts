// @vitest-environment jsdom

import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { McpScreen } from '../src/renderer/screens/mcp';
import type { McpServer } from '../src/shared/protocol';

const api = vi.hoisted(() => ({ request: vi.fn(), mcpCatalog: vi.fn(), configuration: vi.fn(), copy: vi.fn() }));
vi.mock('../src/renderer/api', () => ({ api }));

const notes: McpServer = {
  name: 'notes', description: '本机笔记', state: 'ready', transport: 'stdio', logged_in: null, protocol: null,
  tools: 2, tools_total: 3, dropped: 1, prompts: 1, has_resources: true, always_loaded: 1, cached_at: 1700000000000,
  expired: false, changed: false, last_error: null, denied: false, retry_in_ms: null, idle_ms: null,
};
const calendar = { ...notes, name: 'calendar', description: '日历', state: 'idle', transport: 'http', logged_in: false };
const prompt = { name: 'standup', title: '工作小结', description: null,
  arguments: [{ name: 'team', description: null, required: true }] };
const props = { configure: vi.fn(), command: vi.fn(), notify: vi.fn(), actions: null,
  permissions: { server: 'notes', open: vi.fn() } };
let root: Root;
let host: HTMLElement;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.resetAllMocks();
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  api.configuration.mockResolvedValue({ ok: true, snapshot: { settings: { mcp: { servers: {
    notes: { command: 'notes', args: null, env: { PRIVATE_ENV: 'never-render' }, always_load: ['find_note'] },
    archive: { enabled: false, type: 'http', url: null, headers: { Authorization: 'never-render' } },
  } } } } });
  api.mcpCatalog.mockResolvedValue({ servers: { notes: {
    server_info: { name: 'Notes', version: '1.2' }, instructions: '从索引读取',
    tools: [
      { name: 'find_note', title: '搜索', description: '关键词匹配', annotations: { readOnlyHint: true },
        parameters: [{ name: 'query', type: 'string', required: true, description: '关键词' }] },
      { name: 'remove', description: '删除', annotations: { destructiveHint: true, openWorldHint: true }, parameters: [] },
    ],
    prompts: [prompt], resource_templates: [{ name: 'Note', uriTemplate: 'note://{id}', mimeType: 'text/plain' }],
  } } });
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

async function render(servers = [notes, calendar] as McpServer[], width = 1120) {
  vi.stubGlobal('innerWidth', width);
  api.request.mockImplementation(async (method: string) => {
    if (method === 'mcp_prompts') return { prompts: [{ ...prompt, server: 'notes' }] };
    return { enabled: true, servers, configured: servers.length, enabled_servers: servers.length,
      mounted: ['notes__find_note'], sites: [], approvals: ['notes__find_note'] };
  });
  await act(async () => root.render(createElement(McpScreen, props)));
}

function element(selector: string) {
  return host.querySelector<HTMLElement>(selector)!;
}

async function click(selector: string) {
  await act(async () => element(selector).click());
}

async function search(query: string) {
  const input = element('[aria-label="搜索服务器"]');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, query);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('recognizes disabled HTTP aliases and URL-only configurations without overriding a command', async () => {
  const url = 'https://example.invalid/mcp';
  api.configuration.mockResolvedValue({ ok: true, snapshot: { settings: { mcp: { servers: {
    remote: { enabled: false, type: 'http' },
    stream: { enabled: false, type: 'streamable-http' },
    legacy: { enabled: false, type: 'streamable_http' },
    inferred: { enabled: false, url },
    local: { enabled: false, url, command: 'run' },
  } } } } });
  await render();
  for (const name of ['remote', 'stream', 'legacy', 'inferred']) {
    expect(element(`.mcp-rail-item[title="${name}"] small`).textContent).toBe('HTTP');
  }
  expect(element('.mcp-rail-item[title="local"] small').textContent).toBe('stdio');
});

it('selects a pending login, filters by attention and jumps to a mounted tool with its parameters and badges', async () => {
  await render();
  expect(element('.mcp-rail-item[aria-current]').title).toBe('calendar');
  expect(element('.server-actions .primary').textContent).toBe('登录');
  expect(host.querySelector('.mcp-diagnostic')).toBeNull();
  await click('.server-actions .primary');
  expect(props.command).toHaveBeenCalledWith('/mcp login calendar');
  await click('.mcp-health button');
  expect(host.querySelectorAll('.mcp-rail-item')).toHaveLength(1);
  await click('.mcp-mounted button');
  expect(element('.mcp-rail-item[aria-current]').title).toBe('notes');
  expect(element('[data-mcp-tool="find_note"]').getAttribute('aria-expanded')).toBe('true');
  for (const badge of ['只读', '已加载', '常驻', '已授权']) expect(element('[data-mcp-tool="find_note"]').textContent).toContain(badge);
  expect(element('tbody').textContent).toContain('querystring是关键词');
  await click('.mcp-tool-detail button');
  expect(api.copy).toHaveBeenCalledWith('notes__find_note');
  await click('.mcp-tool-filters button:last-child');
  expect(host.querySelectorAll('[data-mcp-tool]')).toHaveLength(1);
  expect(element('[data-mcp-tool="remove"]').textContent).toContain('高风险联网');
});

it('searches tool metadata and Peekaboo, supports arrow tabs and keeps protected values out of the DOM', async () => {
  await render();
  for (const query of ['关键词', 'FIND_NOTE', 'Peekaboo']) {
    await search(query);
    expect(host.querySelectorAll('.mcp-rail-item')).toHaveLength(1);
    expect(element('.mcp-rail-item').title).toBe('notes');
  }
  const move = (key: string) => act(async () => {
    element('[role="tab"][aria-selected="true"]').dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
  });
  await move('ArrowRight');
  expect(document.activeElement?.textContent).toBe('配置与资源');
  for (const value of ['PRIVATE_ENV', '已保护 · 已设置', '从索引读取', 'note://{id}']) {
    expect(element('[role="tabpanel"]').textContent).toContain(value);
  }
  expect(host.innerHTML).not.toContain('never-render');
  await move('ArrowRight');
  expect(element('.mcp-inspector .mcp-prompt').textContent).toContain('工作小结');
  expect(api.request).not.toHaveBeenCalledWith('mcp_prompts', expect.anything());
  await click('.mcp-inspector .mcp-prompt-heading button');
  expect(api.request).toHaveBeenCalledWith('mcp_prompts', { server: 'notes' });
  expect(element('.mcp-inspector textarea')).toBeTruthy();
  await move('ArrowLeft');
  expect(document.activeElement?.textContent).toBe('配置与资源');
  await search('');
  await click('.mcp-rail-item[title="archive"]');
  expect(element('.mcp-inspector').textContent).toContain('Authorization');
  expect(host.innerHTML).not.toContain('never-render');
  await click('.server-actions button');
  expect(props.configure).toHaveBeenCalledWith('archive');
});

it('prioritizes failures over pending logins and survives absent settings and cache data', async () => {
  api.configuration.mockRejectedValue(new Error('unavailable'));
  api.mcpCatalog.mockResolvedValue({ servers: {} });
  await render([calendar, { ...notes, state: 'backoff', retry_in_ms: 12000, last_error: '连接超时' }]);
  expect(element('.mcp-rail-item[aria-current]').title).toBe('notes');
  expect(element('.mcp-diagnostic').textContent).toContain('等待退避重试');
  expect(element('.mcp-diagnostic').textContent).toContain('连接超时');
  expect(element('.mcp-cold').textContent).toContain('find_note');
  expect(host.querySelector('[role="alert"]')).toBeNull();
});

it('paginates long names at 480px and keeps prompt discovery independent of the server filter', async () => {
  api.configuration.mockResolvedValue({ ok: false });
  await render([notes, calendar, ...Array.from({ length: 18 }, (_, i) => ({ ...notes, name: 'long_server_' + i }))], 480);
  expect(host.querySelectorAll('.server-card')).toHaveLength(6);
  expect(element('.show-servers').textContent).toBe('查看全部 20 台服务器');
  await click('.show-servers');
  expect(host.querySelectorAll('.server-card')).toHaveLength(20);
  await search('server_17');
  expect(host.querySelectorAll('.server-card')).toHaveLength(1);
  await act(async () => {
    const card = element('.server-card') as HTMLDetailsElement;
    card.querySelector('summary')!.click();
    card.dispatchEvent(new Event('toggle'));
  });
  expect(element('.server-card .fields')).toBeTruthy();
  const select = element('[aria-label="提示词服务器"]') as HTMLSelectElement;
  await act(async () => { select.value = 'notes'; select.dispatchEvent(new Event('change', { bubbles: true })); });
  await click('.mcp-prompts button');
  expect(api.request).toHaveBeenCalledWith('mcp_prompts', { server: 'notes' });
  expect(element('.mcp-prompt strong').textContent).toBe('工作小结');
});
