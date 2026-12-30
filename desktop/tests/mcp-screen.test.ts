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
const cache = {
  tools_total_in_cache: 2, truncated: false, fetched_at: notes.cached_at, expires_at: null,
  server_info: { name: 'Notes', version: '1.2' }, instructions: '从索引读取',
  tools: [
    { name: 'find_note', title: '搜索', description: '关键词匹配', annotations: { readOnlyHint: true },
      parameters: [{ name: 'query', type: 'string', required: true, description: '关键词' }] },
    { name: 'remove', description: '删除', annotations: { destructiveHint: true, openWorldHint: true }, parameters: [] },
  ],
  prompts: [prompt], resource_templates: [{ name: 'Note', uriTemplate: 'note://{id}', mimeType: 'text/plain' }],
};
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
  api.mcpCatalog.mockResolvedValue({ status: 'ready', servers: { notes: cache } });
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

async function render(servers = [notes, calendar] as McpServer[], width = 1120, approvals = ['notes__find_note']) {
  vi.stubGlobal('innerWidth', width);
  api.request.mockImplementation(async (method: string) => {
    if (method === 'mcp_prompts') return { prompts: [{ ...prompt, server: 'notes' }] };
    return { enabled: true, servers, configured: servers.length, enabled_servers: servers.length,
      mounted: ['notes__find_note'], sites: [], approvals };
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
  expect(element('.mcp-health').textContent).toBe('2 台已启用 · 2 台已配置');
  expect(host.querySelector('.mcp-health button')).toBeNull();
  expect(element('.mcp-toolbar .health-dot.warning').parentElement?.textContent).toBe('需关注1');
  await click('.mcp-toolbar .mcp-filters button:nth-child(2)');
  expect(host.querySelectorAll('.mcp-rail-item')).toHaveLength(1);
  await click('[role="tab"]:nth-child(2)');
  await search('calendar');
  expect(host.querySelector('[title="notes"]')).toBeNull();
  await click('.mcp-mounted button');
  expect((element('[aria-label="搜索服务器"]') as HTMLInputElement).value).toBe('');
  expect(element('.mcp-toolbar [aria-pressed="true"]').textContent).toBe('全部3');
  expect(host.querySelectorAll('.mcp-rail-item')).toHaveLength(3);
  expect(element('.mcp-rail-item[aria-current]').title).toBe('notes');
  expect(element('[role="tab"][aria-selected="true"]').textContent).toContain('工具目录');
  expect(document.activeElement).toBe(element('[data-mcp-tool="find_note"]'));
  expect(element('[data-mcp-tool="find_note"]').getAttribute('aria-expanded')).toBe('true');
  for (const badge of ['声明只读', '已加载', '常驻', '已保存授权']) expect(element('[data-mcp-tool="find_note"]').textContent).toContain(badge);
  expect(element('tbody').textContent).toContain('querystring是关键词');
  expect(element('.mcp-tool-detail').textContent).toContain('授权状态：已保存工具授权（调用时无需再次确认）');
  expect(element('.mcp-tool-detail').textContent).toContain('服务器声明（非授权）：只读取数据');
  for (const badge of host.querySelectorAll('.mcp-tool-row .badge.hint')) {
    expect(badge.getAttribute('title')).toBe('由 MCP 服务器自行声明，不代表已授予权限');
  }
  expect(host.querySelectorAll('.mcp-tool-row .badge.hint')).toHaveLength(3);
  await click('.mcp-tool-detail button');
  expect(api.copy).toHaveBeenCalledWith('notes__find_note');
  await click('.mcp-tool-filters button:last-child');
  expect(host.querySelectorAll('[data-mcp-tool]')).toHaveLength(1);
  expect(element('[data-mcp-tool="remove"]').textContent).toContain('声明高风险声明联网');
  await click('.mcp-mounted button');
  expect(document.activeElement).toBe(element('[data-mcp-tool="find_note"]'));
  expect(element('.mcp-tool-filters [aria-pressed="true"]').textContent).toBe('全部');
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
  for (const value of ['PRIVATE_ENV', '已设置 · 不回显', '从索引读取', 'note://{id}']) {
    expect(element('[role="tabpanel"]').textContent).toContain(value);
  }
  expect(host.innerHTML).not.toContain('never-render');
  expect(element('.mcp-protected').textContent).toBe('含隐藏凭据');
  expect(host.textContent).not.toMatch(/已保护|编辑完整配置/);
  expect(Array.from(host.querySelectorAll('button')).filter((button) => button.textContent === '编辑配置')).toHaveLength(1);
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
  api.mcpCatalog.mockResolvedValue({ status: 'missing', servers: {} });
  await render([calendar, { ...notes, state: 'backoff', retry_in_ms: 12000, last_error: '连接超时' }]);
  expect(element('.mcp-rail-item[aria-current]').title).toBe('notes');
  expect(element('.mcp-diagnostic').textContent).toContain('等待退避重试');
  expect(element('.mcp-diagnostic').textContent).toContain('连接超时');
  expect(element('.mcp-cold').textContent).toContain('find_note');
  expect(element('.mcp-cold').textContent).toContain('运行时可用 2 / 3 个工具');
  expect(host.querySelector('.mcp-catalog-banner')).toBeNull();
  expect(element('.mcp-diagnostic').textContent).toContain('请检查服务和网络');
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

it('keeps declarations, runtime state and grants separate even for a loaded, resident tool', async () => {
  api.mcpCatalog.mockResolvedValue({ status: 'ready', servers: { notes: {
    ...cache, tools: [...cache.tools, { name: 'other', parameters: [], annotations: null }], tools_total_in_cache: 3,
  } } });
  await render([notes], 1120, ['notes@find_note', 'other__find_note']);
  expect(host.querySelector('.mcp-toolbar .health-dot')).toBeNull();
  await click('[data-mcp-tool="other"]');
  expect(element('.mcp-tool-detail').textContent).toContain('服务器未提供行为声明。');
  expect(element('.mcp-tool-filters button:nth-child(3)').textContent).toBe('声明只读');
  await click('.mcp-tool-filters button:nth-child(3)');
  expect(host.querySelectorAll('[data-mcp-tool]')).toHaveLength(1);
  await click('[data-mcp-tool="find_note"]');
  expect(element('.mcp-tool-row .hint').textContent).toBe('声明只读');
  expect(element('.mcp-tool-detail').textContent).toContain('授权状态：未单独保存授权（调用时按服务器策略「');
  expect(element('.mcp-tool-detail').textContent).toContain('服务器声明不构成独立授权）');
  expect(element('.mcp-tools').textContent).not.toContain('已保存授权');
});

it.each([
  { denied: true, logged_in: false, last_error: '请重新登录此服务。' },
  { denied: true, logged_in: true, last_error: '登录后再试。' },
  { denied: true, logged_in: null, last_error: '请更新请求头中的凭据。' },
  ...['等待退避', '稍后重连', '需要重试'].map((last_error) => ({ state: 'backoff', last_error })),
  { state: 'failed', last_error: '找不到工作目录。' },
])('does not repeat recovery instructions for $last_error', async (overrides) => {
  await render([{ ...notes, ...overrides }]);
  expect(Array.from(host.querySelectorAll('.mcp-diagnostic p'), (p) => p.textContent)).toEqual([overrides.last_error]);
});

it.each([null, '认证过期'])('adds login advice if the diagnostic lacks it (%s)', async (last_error) => {
  await render([{ ...notes, denied: true, logged_in: true, last_error }]);
  expect(Array.from(host.querySelectorAll('.mcp-diagnostic p'), (p) => p.textContent))
    .toEqual([last_error, '请重新登录后再试。'].filter(Boolean));
});

it.each([
  ['node --api-key neverShow999', ['--token', 'neverShow999'], '/local/sk-neverShow999'],
  ['ghp_neverShow999', ['gho_neverShow999', 'ghu_neverShow999'], 'ghs_neverShow999'],
  ['ghr_neverShow999', ['xoxb-neverShow999'], '/local/xoxa-neverShow999'],
  ['xoxp-neverShow999', ['Basic', 'neverShow999'], 'bearer neverShow999'],
  ['https://neverShow999@local', ['https://local?neverShow999'], 'https://local#neverShow999'],
  ['${VAR:-neverShow999}', ['--client-secret=neverShow999'], 'path --password neverShow999'],
  ['node --authorization', ['neverShow999'], 'Basic neverShow999'],
] as const)('withholds credential-bearing commands, argument groups and paths (%s)', async (command, args, cwd) => {
  api.configuration.mockResolvedValue({ ok: true, snapshot: { settings: { mcp: { servers: {
    notes: { command, args, cwd, env: { TEST_ENV: 'neverShow999' }, headers: { TestHeader: 'neverShow999' }, extra: 'neverShow999' },
  } } } } });
  await render([notes]);
  await click('[role="tab"]:nth-child(2)');
  const config = element('.mcp-config');
  expect(config.innerHTML).not.toContain('neverShow999');
  expect(config.textContent).toContain('TEST_ENV');
  expect(config.textContent).toContain('TestHeader');
  expect(config.querySelectorAll('.mcp-properties .badge')).toHaveLength(5);
  expect(Array.from(config.querySelectorAll('.mcp-properties .badge')).every((badge) => badge.textContent === '已设置 · 不回显')).toBe(true);
});

it.each(['https://neverShow999@local', 'https://local?neverShow999', 'https://local#neverShow999', 'https://local/sk-neverShow999',
  'https://local/${VAR:-neverShow999}'])('redacts sensitive server address %s even outside the saved-secret marker', async (url) => {
  api.configuration.mockResolvedValue({ ok: true, snapshot: { settings: { mcp: { servers: { calendar: { url } } } } } });
  await render([calendar]);
  await click('[role="tab"]:nth-child(2)');
  expect(element('.mcp-protected').textContent).toBe('含隐藏凭据');
  expect(element('.mcp-config .badge').textContent).toBe('已设置 · 不回显');
  expect(element('.mcp-config').innerHTML).not.toContain('neverShow999');
});

it('shows ordinary connection fields without disclosing other config data', async () => {
  api.configuration.mockResolvedValue({ ok: true, snapshot: { settings: { mcp: { servers: {
    notes: { command: 'node', args: ['index.js', '--stdio'], cwd: '/work', arbitrary: 'unknown-value' },
  } } } } });
  await render([notes]);
  await click('[role="tab"]:nth-child(2)');
  expect(host.querySelector('.mcp-protected')).toBeNull();
  expect(element('.mcp-config').textContent).toContain('node参数index.js --stdio工作目录/work');
  expect(host.innerHTML).not.toContain('unknown-value');
});

it.each(['unavailable', 'rejected'])('explains an unreadable catalog (%s) without reporting an empty tool list', async (status) => {
  if (status === 'rejected') api.mcpCatalog.mockRejectedValue(new Error('unreadable'));
  else api.mcpCatalog.mockResolvedValue({ status, servers: {} });
  await render([notes]);
  expect(element('.mcp-catalog-banner').dataset.tone).toBe('warning');
  expect(element('.mcp-catalog-banner').textContent).toContain('无法读取或超出读取限制');
  expect(element('.mcp-cold').textContent).toContain('运行时可用 2 / 3 个工具');
  expect(host.textContent).not.toMatch(/缓存中没有工具|暂无本地目录/);
});

it('shows a single warning with projection and runtime counts for multiple simultaneous issues', async () => {
  api.mcpCatalog.mockResolvedValue({ status: 'ready', servers: { notes: {
    ...cache, truncated: true, tools_total_in_cache: 5, expires_at: Date.now() - 1000,
  } } });
  await render([{ ...notes, cached_at: null }]);
  expect(host.querySelectorAll('.mcp-catalog-banner')).toHaveLength(1);
  expect(element('.mcp-catalog-banner').dataset.tone).toBe('warning');
  for (const label of ['目录不完整', '缓存时间与运行时不一致', '缓存已过期', '本地展示 2 / 5', '运行时可用 2 / 3']) {
    expect(element('.mcp-catalog-banner').textContent).toContain(label);
  }
  expect(element('.mcp-catalog-banner').textContent).not.toContain('筛选');
  expect(element('[role="tab"] span').textContent).toBe('2/3');
  expect(element('[role="tab"] .health-dot.warning')).toBeTruthy();
});

it.each([
  [{ tools_total: 3 }, {}, ['目录不完整', '本地缓存仅含 2 / 3 个工具'], '2/3'],
  [{}, { truncated: true }, ['目录不完整', '本地展示 2 / 2 个缓存工具（超出显示上限）'], '2/2'],
  [{}, { fetched_at: 99 }, ['缓存时间与运行时不一致', '本地缓存 2 个工具'], '2'],
  [{ changed: true }, {}, ['缓存待刷新', '本地缓存 2 个工具'], '2'],
  [{ expired: true }, {}, ['缓存已过期', '本地缓存 2 个工具'], '2'],
  [{}, { expires_at: 1 }, ['缓存已过期', '本地缓存 2 个工具'], '2'],
] as const)('flags individual catalog issues (%j / %j)', async (runtime, projection, messages, count) => {
  api.mcpCatalog.mockResolvedValue({ status: 'ready', servers: { notes: { ...cache, ...projection } } });
  await render([{ ...notes, tools_total: 2, ...runtime }]);
  expect(host.querySelector('.mcp-diagnostic')).toBeNull();
  expect(element('.mcp-catalog-banner').dataset.tone).toBe('warning');
  for (const message of messages) expect(element('.mcp-catalog-banner').textContent).toContain(message);
  expect(element('[role="tab"] span').textContent).toBe(count);
  expect(element('[role="tab"] .health-dot.warning')).toBeTruthy();
});

it('marks a complete filtered catalog as information and keeps all tools browsable', async () => {
  await render([{ ...notes, tools: 1, tools_total: 2 }]);
  expect(element('.mcp-catalog-banner').dataset.tone).toBe('info');
  expect(element('.mcp-catalog-banner').textContent).toContain('include / exclude / max_tools');
  expect(element('.mcp-catalog-banner').textContent).toContain('运行时可用 1 / 2');
  expect(host.querySelector('[role="tab"] .health-dot')).toBeNull();
  expect(host.querySelectorAll('[data-mcp-tool]')).toHaveLength(2);
});

async function resize(width: number) {
  await act(async () => {
    vi.stubGlobal('innerWidth', width);
    window.dispatchEvent(new Event('resize'));
  });
}

it('preserves selection beyond the first six, tabs and manual tool expansion across resizes', async () => {
  await render([...Array.from({ length: 7 }, (_, i) => ({ ...notes, name: 'first_' + i })), { ...notes, tools_total: 2 }]);
  await click('.mcp-rail-item[title="notes"]');
  expect(host.querySelector('.mcp-catalog-banner')).toBeNull();
  await click('[data-mcp-tool="remove"]');
  await resize(480);
  expect(element('.server-card[data-target][open] h2').textContent).toBe('notes');
  expect(element('[data-mcp-tool="remove"]').getAttribute('aria-expanded')).toBe('true');
  await click('.server-card[data-target] [role="tab"]:nth-child(2)');
  await resize(1120);
  expect(element('.mcp-rail-item[aria-current]').title).toBe('notes');
  expect(element('[role="tab"][aria-selected="true"]').textContent).toBe('配置与资源');
  await resize(480);
  expect(element('.server-card[data-target][open] .mcp-config')).toBeTruthy();
  await resize(1120);
  await click('[role="tab"]:first-child');
  expect(element('[data-mcp-tool="remove"]').getAttribute('aria-expanded')).toBe('true');
});

it('opens and focuses a mounted tool even from an empty compact search', async () => {
  await render([notes, calendar], 480);
  await search('unmatched');
  expect(host.querySelector('.server-card')).toBeNull();
  await click('.mcp-mounted button');
  expect(document.activeElement).toBe(element('.server-card[data-target][open] [data-mcp-tool="find_note"]'));
  await resize(1120);
  expect(element('.mcp-rail-item[aria-current]').title).toBe('notes');
  expect(element('[data-mcp-tool="find_note"]').getAttribute('aria-expanded')).toBe('true');
});

it('focuses a jump made before the local catalog read completes', async () => {
  let finish!: (value: unknown) => void;
  api.mcpCatalog.mockReturnValue(new Promise((resolve) => { finish = resolve; }));
  await render();
  await click('.mcp-mounted button');
  await act(async () => finish({ status: 'ready', servers: { notes: cache } }));
  const row = element('[data-mcp-tool="find_note"]');
  expect(row.getAttribute('aria-expanded')).toBe('true');
  expect(document.activeElement).toBe(row);
});

it.each([
  ['--api-key', 'neverShow999'], ['--access-token=neverShow999'], ['--client-secret', 'neverShow999'],
  ['Basic', 'neverShow999'], ['Bearer neverShow999'], ['--option', 'gho_neverShow999'],
])('hides the entire argument group for %s with an ordinary command', async (...args) => {
  api.configuration.mockResolvedValue({ ok: true, snapshot: { settings: { mcp: { servers: {
    notes: { command: 'node', args: ['script.mjs', ...args] },
  } } } } });
  await render([notes]);
  await click('[role="tab"]:nth-child(2)');
  expect(element('.mcp-properties').textContent).toContain('node参数已设置 · 不回显');
  expect(host.innerHTML).not.toMatch(/neverShow999|script\.mjs/);
});

it('replaces an unavailable catalog and then a stale list on explicit refresh without calling discovery', async () => {
  api.mcpCatalog.mockResolvedValueOnce({ status: 'unavailable', servers: {} });
  await render([{ ...notes, tools_total: 2 }]);
  const actions = document.createElement('div');
  await act(async () => root.render(createElement(McpScreen, { ...props, actions })));
  const refresh = () => act(async () => actions.querySelectorAll('button')[1].click());
  expect(element('.mcp-catalog-banner').textContent).toContain('无法读取');
  api.mcpCatalog.mockResolvedValueOnce({ status: 'ready', servers: { notes: { ...cache, expires_at: 1 } } });
  await refresh();
  expect(element('.mcp-catalog-banner').textContent).toContain('已过期');
  expect(element('[data-mcp-tool="remove"]')).toBeTruthy();
  api.mcpCatalog.mockResolvedValue({ status: 'ready', servers: { notes: {
    ...cache, tools: [cache.tools[0], { name: 'new_tool', parameters: [] }],
  } } });
  await refresh();
  expect(host.querySelector('.mcp-catalog-banner')).toBeNull();
  expect(host.querySelector('[data-mcp-tool="remove"]')).toBeNull();
  expect(element('[data-mcp-tool="new_tool"]')).toBeTruthy();
  expect(api.request.mock.calls.every(([method]) => method === 'mcp_status')).toBe(true);
});
