// @vitest-environment jsdom

import { createElement } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { redactDiagnostic } from '../src/main/system';
import { addListEntry, channelDraft, channelNeedsAttention, channelReducer, settingsPatch } from '../src/renderer/channels';
import { ChannelForm, ChannelsScreen } from '../src/renderer/screens/channels';
import { shouldConfirmQuit } from '../src/shared/desktop';
import { readChannels, readEvent, readStatus, type Channel } from '../src/shared/protocol';

const fields = [
  { key: 'token', kind: 'secret', label: 'Bot token', required: true },
  { key: 'allowed_users', kind: 'integer_list', label: '允许的用户 ID' },
  { key: 'api_base', kind: 'url', label: 'API 地址' },
  { key: 'prefix', kind: 'text', label: '前缀' },
  { key: 'aliases', kind: 'string_list', label: '别名' },
  { key: 'verbose', kind: 'bool', label: '详细提示' },
  { key: 'future', kind: 'future_field', label: '未来设置' },
];
const raw = {
  name: 'telegram', label: 'Telegram', configured: true, enabled: true, state: 'running',
  fields, settings: { token: '123456:TEST-placeholder', token_set: true, allowed_users: [100000001],
    api_base: 'http://127.0.0.1:9000', prefix: 'test', aliases: ['sample'], verbose: true, future: 'ignored' },
  identity: '@fixture_bot',
};
const snapshot = readChannels({ revision: 'sha256:test', config_error: null, channels: [raw] }, redactDiagnostic);
const channel = snapshot.channels[0];

it.each([2, 3, '4', null, undefined])('rejects incompatible status protocol %s', (protocol) => {
  expect(() => readStatus({ protocol })).toThrow('需要版本 4');
  expect(() => readEvent({ event: 'ready', protocol, channels: [] }, redactDiagnostic)).toThrow('需要版本 4');
});

it.each([true, false, 'true', undefined])('decodes Codex status %s independently of Claude Code', (codex) => {
  const features = codex === undefined ? { claude_code: true } : { claude_code: true, codex };
  const status = { protocol: 4, features };
  const expected = { claude_code: true, codex: codex === true };
  expect(readStatus(status).features).toMatchObject(expected);
  expect(readEvent({ event: 'ready', ...status, channels: [] }, redactDiagnostic)).toMatchObject({ features: expected });
});

it.each(['auto', 'ask', 'allow', null, undefined, 'unknown'])('decodes file approval mode %s', (files) => {
  const mode = files === 'auto' || files === 'ask' || files === 'allow' ? files : null;
  const status = { protocol: 4, features: files === undefined ? {} : { files } };
  expect(readStatus(status).features.files).toBe(mode);
  expect(readEvent({ event: 'ready', ...status, channels: [] }, redactDiagnostic)).toMatchObject({ features: { files: mode } });
});

it('accepts both ready channel shapes, tolerates unknown states and omits raw secrets and unsupported values', () => {
  const obj = readEvent({ event: 'ready', protocol: 4, channels: { ...snapshot, channels: [raw] } }, redactDiagnostic);
  const array = readEvent({ event: 'ready', protocol: 4, channels: [raw] }, redactDiagnostic);
  expect(obj).toMatchObject({ event: 'ready', protocol: 4, channels: snapshot });
  expect(array).toMatchObject({ event: 'ready', channels: { ...snapshot, revision: null } });
  expect(channel.settings).not.toHaveProperty('token');
  expect(channel.settings).not.toHaveProperty('future');
  expect(channel.identity?.username).toBe('@fixture_bot');
  expect(readEvent({ event: 'channel', ...raw, state: 'new_state' }, redactDiagnostic)).toMatchObject({ state: 'new_state' });
  expect(readChannels({ channels: [], config_error: '配置错误\ntoken = "123456:TEST-placeholder"' }, redactDiagnostic).config_error)
    .toBe('配置错误 token = [已隐藏]');
});

it('supports an unset, retained and replaced token without sending unchanged settings', () => {
  const unconfigured = { ...channel, configured: false, settings: {} };
  expect(() => settingsPatch(unconfigured, channelDraft(unconfigured))).toThrow('请输入 Bot token');
  expect(channelDraft(channel).token.value).toBe('');
  expect(settingsPatch(channel, channelDraft(channel))).toEqual({});
  const draft = { ...channelDraft(channel), token: { value: ' 123456:TEST-replacement ' } };
  expect(settingsPatch(channel, draft)).toEqual({ token: '123456:TEST-replacement' });
  expect(settingsPatch(channel, { ...draft, token: { value: '' }, allowed_users: { value: [] }, api_base: { value: '' } }))
    .toEqual({ allowed_users: [], api_base: null });
  expect(settingsPatch(channel, { ...channelDraft(channel), prefix: { value: 'other' }, verbose: { value: false } }))
    .toEqual({ prefix: 'other', verbose: false });
});

it('validates user IDs and merges a pending list input on save', () => {
  const draft = channelDraft(channel);
  expect(() => addListEntry(fields[1], { ...draft.allowed_users, entry: '3.14' })).toThrow('请输入整数');
  expect(() => addListEntry(fields[1], { ...draft.allowed_users, entry: '9007199254740993' })).toThrow('请输入整数');
  expect(settingsPatch(channel, {
    ...draft, allowed_users: { ...draft.allowed_users, entry: '100000002' }, aliases: { value: [], entry: 'sample-b' },
  })).toEqual({ allowed_users: [100000001, 100000002], aliases: ['sample-b'] });
});

it('renders fields from the schema and leaves every secret input blank', () => {
  const html = renderToStaticMarkup(createElement(ChannelForm, {
    channel, operation: null, canSaveWithoutVerification: false, onCancel: vi.fn(), onEdit: vi.fn(), onSave: vi.fn(),
  }));
  const document = new DOMParser().parseFromString(html, 'text/html');
  const secret = document.querySelector<HTMLInputElement>('input[type="password"]')!;
  expect(secret.labels?.[0].textContent).toBe('Bot token');
  expect(document.querySelector('.channel-field-label .badge')?.textContent).toBe('已保存 · 不回显');
  expect(document.querySelector('.channel-field-label .badge svg')).toBeTruthy();
  expect(document.querySelector('.channel-form-heading .meta')?.textContent).toBe('凭据写入本地配置文件，输入框默认留空不回显');
  expect(html).not.toContain('已安全保存');
  expect(secret.value).toBe('');
  expect(secret.placeholder).toBe('已设置 · 留空则不修改');
  expect(document.querySelector<HTMLButtonElement>('input[type="password"] + button')?.disabled).toBe(true);
  expect(document.querySelector('input[inputmode="numeric"]')).toBeTruthy();
  expect(document.querySelector('.channel-tags')?.textContent).toContain('100000001');
  expect(document.querySelector('details summary')?.textContent).toBe('高级');
  expect(document.querySelector('details input[type="url"]')).toBeTruthy();
  expect(document.querySelector<HTMLInputElement>('input[role="switch"]')?.checked).toBe(true);
  expect(document.body.textContent).toContain('暂不支持的字段类型');
  expect(html).not.toContain(raw.settings.token);
  expect(html).not.toContain(raw.settings.future);
});

it.each([true, false])('marks typed credentials as pending until cleared (stored=%s)', (stored) => {
  const host = document.createElement('div');
  const root = createRoot(host);
  try {
    flushSync(() => root.render(createElement(ChannelForm, {
      channel: { ...channel, settings: { ...channel.settings, token_set: stored } },
      operation: null, canSaveWithoutVerification: false, onCancel: vi.fn(), onEdit: vi.fn(), onSave: vi.fn(),
    })));
    const input = host.querySelector<HTMLInputElement>('input[type="password"]')!;
    const badge = () => host.querySelector('.channel-field-label .badge');
    const type = (value: string) => flushSync(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(badge()?.textContent).toBe(stored ? '已保存 · 不回显' : undefined);
    type('new-token');
    expect(badge()?.textContent).toBe('待保存的新值');
    expect(badge()?.classList.contains('warning')).toBe(true);
    expect(host.textContent).not.toMatch(/已安全保存|已保存 · 不回显/);
    type('');
    expect(badge()?.textContent).toBe(stored ? '已保存 · 不回显' : undefined);
  } finally {
    root.unmount();
  }
});

it('replaces snapshots on reconnect and upserts events without losing revisions or other channels', () => {
  const desktop = { ...channel, name: 'desktop', label: '桌面' };
  const state = channelReducer(null, { type: 'snapshot', snapshot: { ...snapshot, channels: [desktop, channel] } });
  const updated = { ...channel, state: 'external' };
  expect(channelReducer(state, { type: 'event', channel: updated })).toEqual({ ...snapshot, channels: [desktop, updated] });
  expect(channelReducer(null, { type: 'event', channel: updated })).toEqual({
    revision: null, config_error: null, channels: [updated],
  });
  expect(channelReducer(state, { type: 'snapshot', snapshot: null })).toBeNull();
});

type StateCase = [Channel['state'], boolean, boolean, boolean];
it.each<StateCase>([
  ['running', true, false, true], ['starting', true, false, true], ['retrying', true, false, true],
  ['external', true, true, false], ['external', false, false, false], ['conflict', true, true, false],
  ['failed', true, true, false], ['disabled', false, false, false], ['stopping', true, false, false],
  ['unknown', true, false, false],
])('applies the badge and quit rules for %s with enabled=%s', (state, enabled, attention, confirm) => {
  const entry = { ...channel, state, enabled };
  expect(channelNeedsAttention(entry)).toBe(attention);
  expect(shouldConfirmQuit([entry], true, false)).toBe(confirm);
  expect(shouldConfirmQuit([entry], false, false)).toBe(false);
  expect(shouldConfirmQuit([entry], true, true)).toBe(false);
  expect(shouldConfirmQuit([], true, false)).toBe(false);
});

const rawLark = {
  name: 'lark', label: '飞书', configured: false, enabled: false, state: 'disabled',
  identity: { username: '主机用户' },
  fields: [
    { key: 'command', kind: 'text', label: 'lark-cli 命令', required: true },
    { key: 'auto_reply', kind: 'bool', label: '自动代答' },
    { key: 'poll_interval_secs', kind: 'integer', label: '快速轮询间隔（秒）', required: true },
  ],
  settings: { command: 'lark-cli', auto_reply: true, poll_interval_secs: 30 },
};

it('parses safe integer settings and saves valid initial defaults', () => {
  const lark = readChannels({ channels: [rawLark] }, redactDiagnostic).channels[0];
  const draft = channelDraft(lark);
  expect(draft.poll_interval_secs.value).toBe(30);
  expect(settingsPatch(lark, draft)).toEqual(rawLark.settings);
  const configured = { ...lark, configured: true };
  expect(settingsPatch(configured, draft)).toEqual({});
  expect(settingsPatch(configured, { ...draft, poll_interval_secs: { value: 30, entry: '45' } }))
    .toEqual({ poll_interval_secs: 45 });
  for (const entry of ['1.5', '1e3', '9007199254740993', '']) {
    expect(() => settingsPatch(lark, { ...draft, poll_interval_secs: { value: 30, entry } })).toThrow('快速轮询间隔');
  }
  const invalid = readChannels({ channels: [{ ...rawLark, settings: { poll_interval_secs: 30.5 } }] }, redactDiagnostic).channels[0];
  expect(invalid.settings).not.toHaveProperty('poll_interval_secs');
});

it('renders a Lark number field and login verification label', () => {
  const lark = readChannels({ channels: [rawLark] }, redactDiagnostic).channels[0];
  const html = renderToStaticMarkup(createElement(ChannelForm, {
    channel: lark, operation: 'verify', canSaveWithoutVerification: true,
    onCancel: vi.fn(), onEdit: vi.fn(), onSave: vi.fn(),
  }));
  const document = new DOMParser().parseFromString(html, 'text/html');
  expect(document.querySelector<HTMLInputElement>('input[type="number"]')?.value).toBe('30');
  expect(document.body.textContent).toContain('正在验证飞书登录');
  expect(document.body.textContent).toContain('仍然保存');
});

it('keeps fractional Lark thresholds and advanced groups without resending unchanged defaults', () => {
  const raw = { ...rawLark, configured: true, fields: [
    { key: 'min_confidence', kind: 'decimal', label: '最低置信度', required: true, group: '自动代答', advanced: true },
    { key: 'never_auto_reply_chats', kind: 'string_list', label: '不代答的会话 ID', group: '自动代答', advanced: true },
  ], settings: { min_confidence: 0.88, never_auto_reply_chats: ['oc_first'] } };
  const lark = readChannels({ channels: [raw] }, redactDiagnostic).channels[0];
  expect(lark.fields[0].group).toBe('自动代答');
  const draft = channelDraft(lark);
  expect(settingsPatch(lark, draft)).toEqual({});
  const edit = (entry: string) => settingsPatch(lark, { ...draft, min_confidence: { value: .88, entry } });
  expect(edit('0.72')).toEqual({ min_confidence: 0.72 });
  expect(edit('0')).toEqual({ min_confidence: 0 });
  for (const text of ['-0.01', '1.01', 'NaN', 'Infinity', '']) expect(() => edit(text)).toThrow('最低置信度');
});

it('separates a retrying Lark channel from failures in the overview and sidebar count', () => {
  const channels = readChannels({ channels: [
    { ...raw, state: 'conflict' }, { ...rawLark, state: 'retrying', configured: true, enabled: true },
  ] }, redactDiagnostic);
  const html = renderToStaticMarkup(createElement(ChannelsScreen, {
    channels, error: '', proxyConfigured: false, timezone: '+08:00', refresh: vi.fn(), actions: null,
  }));
  const overview = new DOMParser().parseFromString(html, 'text/html').querySelector('.channels-overview')!;
  expect(overview.querySelector('.health-dot.warning')?.parentElement?.textContent).toBe('1 个通道重试中');
  expect(overview.querySelector('.health-dot.danger')?.parentElement?.textContent).toBe('1 个通道需关注');
  expect(channels.channels.filter(channelNeedsAttention).map(({ name }) => name)).toEqual(['telegram']);
});

it('shows Lark display names, polling settings, and the external host note', () => {
  const render = (state: 'running' | 'external') => renderToStaticMarkup(createElement(ChannelsScreen, {
    channels: readChannels({ revision: 'fixture', channels: [{ ...rawLark, state, enabled: true, configured: true }] }, redactDiagnostic),
    error: '', proxyConfigured: false, timezone: '+08:00', refresh: vi.fn(), actions: null,
  }));
  const running = render('running');
  expect(running).toContain('运行中 · 主机用户');
  expect(running).not.toContain('@主机用户');
  expect(running).toContain('自动代答');
  expect(running).toContain('轮询间隔');
  expect(running).toContain('30 秒');
  expect(render('external')).toContain('飞书当前由另一个进程轮询');
});

it.each([
  ['failed', '401 Unauthorized', 'danger', 'Token 被拒绝', '更新 token'],
  ['failed', 'Telegram 拒绝了这个 token', 'danger', 'Token 被拒绝', '更新 token'],
  ['failed', '该 bot 配置了 webhook。', 'danger', 'Webhook 冲突', null],
  ['failed', '连接错误', 'danger', '通道无法启动', '重试'],
  ['conflict', null, 'danger', '实例连接冲突', '重试'],
  ['external', null, 'info', '由外部进程接管', null],
  ['retrying', '连接超时', 'warning', '网络异常，正在自动重试', '立即重试'],
  ['running', null, 'warning', '外部配置已更改', '应用'],
] as const)('offers recovery for %s (%s)', (state, detail, tone, title, action) => {
  const entry = { ...channel, state, detail, pending_reload: state === 'running' };
  const html = renderToStaticMarkup(createElement(ChannelsScreen, {
    channels: { ...snapshot, channels: [entry] }, error: '', proxyConfigured: false,
    timezone: '+08:00', refresh: vi.fn(), actions: null,
  }));
  const doc = new DOMParser().parseFromString(html, 'text/html');
  const card = doc.querySelector('.channel-card[data-state="' + state + '"]')!;
  const callout = card.querySelector('.channel-callout')!;
  expect(callout.getAttribute('data-tone')).toBe(tone);
  expect(callout.querySelector('strong')?.textContent).toBe(title);
  if (detail) expect(callout.textContent).toContain(detail);
  if (title === 'Token 被拒绝') {
    expect(Array.from(callout.querySelectorAll('p'), (p) => p.textContent)).toEqual([
      detail, '请从 BotFather 获取有效的 token 后更新设置。',
    ]);
  }
  expect(card.querySelector('button.primary')?.textContent ?? null).toBe(action);
  expect(card.querySelector('.channel-actions .quiet')?.textContent).toBe('查看诊断');
  expect(card.querySelector('input[role="switch"]')?.getAttribute('aria-label')).toBe('启用 Telegram');
});

it('decodes only public agent fields on both status and ready', () => {
  const code_agent = { configured_default: 'future_agent', default: 'claude_code', agents: [
    { id: 'claude_code', label: 'Claude Code', enabled: true, approval: 'ask' },
    { id: 'codex', label: 'Codex', enabled: false, approval: null },
    { id: 'future_agent', label: 'Future Agent', enabled: false, approval: null },
  ] };
  const features = { code_agent: { ...code_agent, agents: [
    { ...code_agent.agents[0], args: 'hidden' }, { ...code_agent.agents[1], approval: 'auto' },
    { ...code_agent.agents[2], approval: 'ask' }, {}, null,
  ] } };
  const status = { protocol: 4, features };
  expect(readStatus(status).features.code_agent).toEqual(code_agent);
  expect(readEvent({ ...status, event: 'ready', channels: [] }, redactDiagnostic)).toMatchObject({ features: { code_agent } });
});
