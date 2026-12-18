import { mkdir, mkdtemp, realpath, rm, symlink, truncate, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { FilePreviewService } from '../src/main/files';

const MiB = 1024 ** 2;
const denied = '仅支持打开对话中出现的文件。';
let home: string;
let root: string;
let service: FilePreviewService;

beforeEach(async () => {
  home = await realpath(await mkdtemp(join(tmpdir(), 'cortana-output-')));
  root = join(home, '.cortana', 'out');
  await mkdir(root, { recursive: true });
  service = new FilePreviewService(root, home);
});
afterEach(async () => { await rm(home, { recursive: true, force: true }); });

async function put(name: string, content: string | Buffer = '') {
  const path = join(root, name);
  await writeFile(path, content);
  return path;
}

async function preview(name: string, content: string | Buffer = '') {
  const path = await put(name, content);
  service.rememberAttachment(path);
  return service.preview(path);
}

const request = (url: string, method = 'GET') => service.respond({ url, method });

describe('conversation grants', () => {
  it('requires a grant for preview and shell operations, normalizes locations and rechecks existence', async () => {
    const path = await put('调查 报告.md', '# 文件');
    await expect(service.preview(path)).rejects.toThrow(denied);
    await expect(service.existingPath(path)).rejects.toThrow(denied);
    service.rememberText('[打开](' + pathToFileURL(path).href + ':12:4#章节)');
    await expect(service.preview(path)).resolves.toMatchObject({
      name: '调查 报告.md', kind: 'markdown', text: '# 文件', displayPath: '~/.cortana/out/调查 报告.md',
    });
    await expect(service.existingPath(pathToFileURL(path).href)).resolves.toBe(path);
    await rm(path);
    await expect(service.preview(path)).rejects.toThrow('找不到此文件，可能已被移动或删除。');
    await expect(service.existingPath(path)).rejects.toThrow('找不到此文件');
  });

  it('buffers streams independently, grants on demand and discards reset and disconnected output', async () => {
    const path = await put('流式.md');
    const percent = await put('a%20b.md', '# Literal percent');
    const other = await put('other.md');
    service.observe({ event: 'turn_started', turn: 'a' });
    service.observe({ event: 'text', turn: 'a', delta: '`~/.cortana/out/流' });
    service.observe({ event: 'text', turn: 'b', delta: other, step: 2 });
    service.observe({ event: 'step_reset', turn: 'b', step: 2 });
    service.observe({ event: 'text', turn: 'a', delta: '式.md` [pct](' + pathToFileURL(percent).href + ')' });
    await expect(service.preview(path)).resolves.toMatchObject({ kind: 'markdown' });
    await expect(service.preview(percent)).resolves.toMatchObject({ kind: 'markdown', text: '# Literal percent' });
    await expect(service.preview(other)).rejects.toThrow(denied);
    service.observe({ event: 'text', turn: 'b', delta: other });
    service.clearTurns();
    await expect(service.preview(other)).rejects.toThrow(denied);
    service.observe({ event: 'text', turn: 'b', delta: other });
    service.observe({ event: 'turn_finished', turn: 'b', text: null, cancelled: false, error: null });
    await expect(service.preview(other)).resolves.toMatchObject({ kind: 'markdown' });
  });

  it('caps each active stream by UTF-8 bytes and still collects the final reply', async () => {
    const path = await put('late.md');
    service.observe({ event: 'text', turn: 't', delta: '中'.repeat(700_000) });
    service.observe({ event: 'text', turn: 't', delta: ' ' + path });
    await expect(service.preview(path)).rejects.toThrow(denied);
    service.observe({ event: 'turn_finished', turn: 't', text: path, cancelled: false, error: null });
    await expect(service.preview(path)).resolves.toMatchObject({ kind: 'markdown' });
  });

  it('keeps task grants limited to targets and separates a step note from the next streamed path', async () => {
    const output = await put('other.txt');
    const path = await put('fresh.md');
    const tool = await put('tool.txt');
    service.observe({ event: 'text', turn: 'a', delta: 'Reading', step: 1 });
    service.observe({ event: 'tool_started', turn: 'a', step: 1, name: 'file_read', call_id: 'read', arguments: '{}' });
    service.observe({ event: 'text', turn: 'a', delta: path, step: 2 });
    await expect(service.preview(path)).resolves.toMatchObject({ kind: 'markdown' });
    service.rememberTaskTargets([{ step: 1, status: 'done', tools: [
      { call_id: 'call', name: 'file_write', summary: 'tool.txt', status: 'done', output },
    ] }]);
    await expect(service.existingPath('tool.txt')).resolves.toBe(tool);
    await expect(service.existingPath(output)).rejects.toThrow(denied);
  });

  it('collects history, background messages, tool arguments, summaries and outputs', async () => {
    const paths = await Promise.all(['history.md', 'note.txt', 'summary.md', 'My Docs.md', 'out.rs', 'task.ts', 'file.txt']
      .map((name) => put(name)));
    service.rememberHistory([{ id: 1, at: 0, role: 'cortana', text: paths[0], trace: { status: 'ok', steps: [{
      step: 1, status: 'done', note: paths[1], tools: [{ call_id: 'a', name: 'file_read', status: 'done',
        summary: 'summary.md:42', arguments: '{"path":"My Docs.md"}', output: paths[4] }],
    }] } }]);
    service.observe({ event: 'message', kind: 'task', at: 0, text: paths[5] });
    service.observe({ event: 'tool_started', turn: 'x', call_id: 'b', name: 'file_write', arguments: '{"path":"file.txt"}' });
    for (const path of paths) await expect(service.existingPath(path)).resolves.toBe(path);
    await expect(service.preview('file.txt')).resolves.toMatchObject({ kind: 'text', path: paths[6] });
  });

  it('evicts grants in insertion order', async () => {
    const first = await put('old');
    const second = await put('second');
    service.rememberAttachment(first);
    service.rememberAttachment(second);
    for (let i = 0; i < 9999; i++) service.rememberAttachment(join(root, String(i)));
    await expect(service.existingPath(first)).rejects.toThrow(denied);
    await expect(service.existingPath(second)).resolves.toBe(second);
  });
});

describe('Markdown boundaries and file limits', () => {
  it('follows only authored links relative to the real document and limits Markdown assets to images', async () => {
    const target = await put('报告 2.md', '# 正文');
    const image = await put('figure.png', 'image');
    await put('private.png', 'other image');
    const other = await put('not-linked.md', 'other');
    const outside = join(home, 'outside.md');
    await writeFile(outside, 'outside');
    const windows = process.platform === 'win32';
    const escape = windows ? 'escape/outside.md' : 'escape.md';
    if (windows) await symlink(home, join(root, 'escape'), 'junction');
    else await symlink(outside, join(root, escape));
    const doc = await put('main.md', '[下篇](报告%202.md#正文) ![图](./figure.png) [外部](' + escape + ') [越界](../../outside.md)');
    const alias = windows ? join(home, 'alias/main.md') : join(home, 'alias.md');
    if (windows) await symlink(root, join(home, 'alias'), 'junction');
    else await symlink(doc, alias);
    service.rememberAttachment(alias);
    await expect(service.preview(target)).rejects.toThrow(denied);
    const result = await service.preview(alias);
    if (result.kind !== 'markdown') throw new Error(result.kind);
    await expect(service.preview('报告 2.md', result.path)).resolves.toMatchObject({ path: target, text: '# 正文' });
    await expect(service.existingPath(image)).resolves.toBe(image);
    await expect(service.preview('not-linked.md', result.path)).rejects.toThrow(denied);
    await expect(service.preview(other)).rejects.toThrow(denied);
    await expect(service.preview(escape, result.path)).rejects.toThrow(denied);
    await expect(service.preview(outside)).rejects.toThrow(denied);
    expect((await request(result.assetBaseUrl + 'figure.png')).headers.get('content-type')).toBe('image/png');
    expect((await request(result.assetBaseUrl + 'private.png')).ok).toBe(false);
    expect((await request(result.assetBaseUrl + 'main.md')).ok).toBe(false);
    expect(service.canNavigate(result.assetBaseUrl + 'test.html')).toBe(false);
  });

  it('classifies formats, validates text and refuses directories and oversized files', async () => {
    service.rememberAttachment(root);
    await expect(service.preview(root)).resolves.toMatchObject({ kind: 'unsupported', reason: 'directory' });
    for (const name of ['README', 'script.tsx', 'data.jsonl', 'input.yaml']) {
      await expect(preview(name, '你好')).resolves.toMatchObject({ kind: 'text', text: '你好' });
    }
    for (const name of ['a.pdf', 'a.zip', 'a.docx']) {
      await expect(preview(name)).resolves.toMatchObject({ kind: 'unsupported', reason: 'binary' });
    }
    for (const name of ['file.log', 'file.md', 'file.html']) {
      await expect(preview(name, 'hi\0there')).resolves.toMatchObject({ kind: 'unsupported', reason: 'binary' });
    }
    await expect(preview('utf8.mkd', Buffer.from([0xff]))).resolves.toMatchObject({ kind: 'unsupported', reason: 'binary' });
    for (const [name, limit] of [['a.txt', 2], ['a.markdown', 2], ['a.htm', 5], ['a.jpg', 20]] as const) {
      const path = await put(name);
      await truncate(path, limit * MiB + 1);
      service.rememberAttachment(path);
      await expect(service.preview(path)).resolves.toMatchObject({ kind: 'unsupported', reason: 'too-large' });
    }
    await expect(preview('large.html', ' '.repeat(2 * MiB + 1))).resolves.toMatchObject({ kind: 'html', source: null });
    const image = await preview('icon.svg', '<svg><script>bad()</script></svg>');
    if (image.kind !== 'image') throw new Error(image.kind);
    expect(service.canNavigate(image.previewUrl)).toBe(false);
    const response = await request(image.previewUrl);
    expect(response.headers.get('content-type')).toBe('image/svg+xml');
    expect(response.headers.get('content-security-policy')).toContain("default-src 'none'");
  });
});

describe('cortana-preview protocol', () => {
  it('serves only linked, visible Markdown images in subdirectories', async () => {
    await mkdir(join(root, 'assets', 'sub'), { recursive: true });
    await mkdir(join(root, '.hidden'));
    const chart = await put('assets/sub/chart.png', 'chart');
    const secret = await put('assets/sub/secret.png', 'secret');
    await put('.hidden/a.png', 'hidden');
    await put('../outside.png', 'outside');
    const doc = await preview('charts.md', '![表](assets/sub/chart.png) ![隐藏](.hidden/a.png) ![外部](../outside.png)');
    if (doc.kind !== 'markdown') throw new Error(doc.kind);
    const response = await request(doc.assetBaseUrl + 'assets/sub/chart.png');
    expect(response.status).toBe(200);
    expect(response.headers.get('content-type')).toBe('image/png');
    expect(await response.text()).toBe('chart');
    await expect(service.existingPath(chart)).resolves.toBe(chart);
    await expect(service.existingPath(secret)).rejects.toThrow(denied);
    for (const path of ['assets/sub/secret.png', '../outside.png', '.hidden/a.png']) {
      expect((await request(doc.assetBaseUrl + path)).status, path).toBe(404);
    }
  });

  it('serves HTML with a session-specific policy, same-directory resources and HEAD metadata', async () => {
    const entry = await preview('.index 中文.html', '<h1>Hello</h1>');
    if (entry.kind !== 'html') throw new Error(entry.kind);
    const base = new URL('.', entry.previewUrl).href;
    await put('style.css', 'h1{}');
    await put('next.htm', 'next');
    expect(service.canNavigate(entry.previewUrl)).toBe(true);
    expect(service.canNavigate(base + 'next.htm', entry.previewUrl)).toBe(true);
    expect(service.canNavigate(base + 'style.css')).toBe(false);
    if (process.platform === 'win32') {
      for (const bad of ['a%3Astream.htm', 'conout$.htm', 'com0.htm', 'foo/NUL.html', 'aux%20.html', 'D:/page.html']) {
        expect(service.canNavigate(base + bad)).toBe(false);
        expect((await request(base + bad)).status).toBe(404);
      }
    }
    expect(service.canNavigate('https://invalid')).toBe(false);
    const response = await request(entry.previewUrl);
    expect(response.status).toBe(200);
    expect(await response.text()).toBe(entry.source);
    expect(response.headers.get('content-type')).toMatch(/^text\/html/);
    expect(response.headers.get('x-content-type-options')).toBe('nosniff');
    expect(response.headers.get('cache-control')).toBe('no-store');
    const policy = response.headers.get('content-security-policy');
    expect(policy).toContain(`script-src 'unsafe-inline' ${base} blob: https:`);
    expect(policy).toContain(`style-src 'unsafe-inline' ${base} blob: https:`);
    expect(policy).not.toContain("'self'");
    for (const directive of ['default-src', 'connect-src', 'frame-src', 'object-src', 'form-action', 'base-uri']) {
      expect(policy).toContain(directive + " 'none'");
    }
    expect((await request(base + 'next.htm')).headers.get('content-security-policy')).toBe(policy);
    const head = await request(base + 'style.css', 'HEAD');
    expect(head.headers.get('content-type')).toContain('text/css');
    expect(head.headers.get('content-length')).toBe('4');
    expect(await head.text()).toBe('');
    expect((await request(base + 'style.css', 'POST')).status).toBe(405);
  });

  it('blocks hidden segments, traversal, escaping symlinks, entry replacement and oversized resources', async () => {
    const page = await preview('a.html', 'hello');
    if (page.kind !== 'html') throw new Error(page.kind);
    const base = new URL('.', page.previewUrl).href;
    await put('.keys', 'hidden');
    await mkdir(join(root, '.dir'));
    await put('.dir/x.js', 'hidden');
    const outside = join(home, 'outside.js');
    await writeFile(outside, 'hidden');
    const windows = process.platform === 'win32';
    if (windows) {
      await symlink(home, join(root, 'escape'), 'junction');
      await symlink(join(root, '.dir'), join(root, 'hidden'), 'junction');
    } else {
      await symlink(outside, join(root, 'escape.js'));
      await symlink(join(root, '.keys'), join(root, 'hidden.js'));
    }
    await truncate(await put('large.css'), 20 * MiB + 1);
    for (const path of ['.keys', '.dir/x.js', '%2ekeys', '%00', '../outside.js', '%2e%2e/outside.js', '..%2Foutside.js',
      windows ? 'escape/outside.js' : 'escape.js', windows ? 'hidden/x.js' : 'hidden.js', 'large.css', '%ZZ', '%5Cbad', 'a.html/../a.html']) {
      expect((await request(base + path)).ok, path).toBe(false);
    }
    await rm(page.path);
    if (windows) await symlink(home, page.path, 'junction');
    else await symlink(outside, page.path);
    expect((await request(page.previewUrl)).ok).toBe(false);
  });

  it('isolates navigations, evicts the oldest token after 16 sessions and revokes on close', async () => {
    const first = await preview('a.html', 'ok');
    if (first.kind !== 'html') throw new Error(first.kind);
    for (let i = 0; i < 15; i++) await service.preview(first.path);
    expect(service.canNavigate(first.previewUrl)).toBe(true);
    const last = await service.preview(first.path);
    if (last.kind !== 'html') throw new Error(last.kind);
    expect(service.canNavigate(last.previewUrl, first.previewUrl)).toBe(false);
    expect(service.canNavigate(first.previewUrl)).toBe(false);
    expect((await request(first.previewUrl)).ok).toBe(false);
    expect((await request(last.previewUrl)).ok).toBe(true);
    service.close(last.token);
    expect((await request(last.previewUrl)).ok).toBe(false);
    const next = await service.preview(first.path);
    if (next.kind !== 'html') throw new Error(next.kind);
    service.closeAll();
    expect(service.canNavigate(next.previewUrl)).toBe(false);
  });
});
