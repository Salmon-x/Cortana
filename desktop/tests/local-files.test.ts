// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import {
  extractLocalFilePaths, extractMarkdownRelativeLinks, inlineLocalFile, localFileLink, plainLocalFiles, toolFiles,
} from '../src/shared/local-files';
import { renderMarkdown } from '../src/renderer/sanitize';

describe('local file recognition', () => {
  it('handles Windows drive paths and rejects devices, alternate streams and network paths', () => {
    if (process.platform !== 'win32') {
      expect(localFileLink('C:/docs/local.md')).toBeNull();
      return;
    }
    const html = renderMarkdown('[示例](C:\\docs\\note.md)', false, '', { localFiles: true });
    expect(html).toContain('data-local-file="C:/docs/note.md"');
    expect(extractLocalFilePaths('报告 E:\\目录\\新建.md。')).toEqual(['E:/目录/新建.md']);
    expect(localFileLink('file:///C:/My%20Docs/note.md:7#abc')).toEqual({ path: 'C:/My Docs/note.md', fragment: 'abc' });
    expect(inlineLocalFile('D:\\My Docs\\note.md')?.path).toBe('D:/My Docs/note.md');
    for (const invalid of ['C:\\NUL.txt', 'C:\\log.txt:secret', '\\\\host\\x', '\\\\.\\COM1', 'file://example.com/C:/a']) {
      expect(localFileLink(invalid)).toBeNull();
    }
  });

  it('decodes local destinations once and separates positions and headings', () => {
    expect(localFileLink('file:///Users/aber/My%20Docs/%E6%8A%A5%E5%91%8A.md:12:5#%E7%BB%93%E8%AE%BA'))
      .toEqual({ path: '/Users/aber/My Docs/报告.md', fragment: '结论' });
    expect(localFileLink('file://localhost/tmp/a%2520b.txt')).toEqual({ path: '/tmp/a%20b.txt' });
    expect(localFileLink('~/Desktop/report.html:42')).toEqual({ path: '~/Desktop/report.html' });
    expect(localFileLink('/abs/path/report.md')).toEqual({ path: '/abs/path/report.md' });
    for (const unsafe of ['//tmp/share', 'file://evil/tmp/x', 'file:////evil/tmp/x', '/tmp/\0', '/tmp/a%00b', 'file:///tmp/%zz']) {
      expect(localFileLink(unsafe)).toBeNull();
    }
  });

  it('only makes complete local file paths into inline chips', () => {
    for (const path of ['/Users/aber/My Docs/report.md', '~/My Report.html', 'file:///other/out.md', '/tmp/a.md:3:4#heading']) {
      expect(inlineLocalFile(path)?.path).toBe(localFileLink(path)?.path);
    }
    for (const path of ['/v1/chat/completions', '/api/v1/users', '/tmp/dir/', '/tmp/a\nb', 'cat /tmp/a.md && ls',
      '/tmp/a.md --flag', '/tmp/a.md -x arg', '/tmp/a | ls', '/tmp/a && ls', '/tmp/a || ls', '/tmp/a;ls',
      '/tmp/a\x60id\x60', '/tmp/$(whoami)', '/tmp/input > out', '/tmp/input < out', '/tmp/a /tmp/b', '/tmp/a%0Ab']) {
      expect(inlineLocalFile(path), path).toBeNull();
    }
    expect(extractLocalFilePaths('`cat /tmp/a.md && ls`')).toEqual([]);
    expect(extractLocalFilePaths('`/tmp/my\nfile.md`')).toEqual([]);
    expect(extractLocalFilePaths('file://evil/目录/tmp/remote.md //server/中文/home/hidden.txt https://example.invalid/测试/tmp/secret.md'))
      .toEqual([]);
  });

  it('respects punctuation, Chinese particles, parentheses and URL boundaries in prose', () => {
    const text = '调研见/Users/aber/Desktop/调研报告.md，或（~/report(1).html）。/tmp/file.md中提到的「/home/me/test.ts:8:2」' +
      '【file:///tmp/test%20report.md#heading】/var/log/report.log；/v1/chat/completions //tmp/server https://invalid/tmp/remote';
    expect(plainLocalFiles(text).map(({ start, end }) => text.slice(start, end))).toEqual([
      '/Users/aber/Desktop/调研报告.md', '~/report(1).html', '/tmp/file.md', '/home/me/test.ts:8:2',
      'file:///tmp/test%20report.md#heading', '/var/log/report.log',
    ]);
    expect(extractLocalFilePaths('/tmp/文件/tmp/调研.v2中文.md:3:4中。')).toEqual(['/tmp/文件/tmp/调研.v2中文.md']);
    for (const punctuation of '，。；：！？、（）【】《》「」『』“”‘’"\'') {
      expect(plainLocalFiles('/tmp/note.txt' + punctuation + 'next')[0].path).toBe('/tmp/note.txt');
    }
  });

  it('uses the same destinations in the main process and the sanitized DOM', () => {
    const text = '[标签](/abs/path/report.md:5#abc) [链接](~/Desktop/report.html) [File](file:///Users/aber/a%20b.pdf)\n\n' +
      '`/Users/aber/My Docs/report.md` 和 /tmp/调研报告.md、~/a(1).html。\n\n[更多][out]\n\n[out]: /etc/report.md';
    const node = document.createElement('div');
    node.innerHTML = renderMarkdown(text, false, 'report', { localFiles: true });
    const targets = [...node.querySelectorAll<HTMLElement>('[data-local-file]')].map((el) => el.dataset.localFile);
    expect(targets).toEqual(['/abs/path/report.md', '~/Desktop/report.html', '/Users/aber/a b.pdf',
      '/Users/aber/My Docs/report.md', '/tmp/调研报告.md', '~/a(1).html', '/etc/report.md']);
    expect(extractLocalFilePaths(text)).toEqual(expect.arrayContaining(targets));
    expect(extractMarkdownRelativeLinks('[文档](./说明.md#目录) ![图](images/figure%201.png) [内部](#标题) ' +
      '[外部](https://example.invalid) [越界](../secret.txt) [伪造](%2e%2e/secret.md) `[示例](other.md)`'))
      .toEqual(['说明.md', 'images/figure 1.png']);
  });

  it('allows cwd-relative paths only for the four file tools', () => {
    for (const name of ['file_write', 'file_read', 'file_edit', 'send_file']) {
      expect(toolFiles({ name, summary: 'notes.md:4', arguments: '{"path":"sub/report.md"}' }))
        .toEqual({ summary: { path: 'notes.md' }, argument: { path: 'sub/report.md' } });
    }
    expect(toolFiles({ name: 'shell', summary: 'cat notes.md', arguments: '{"path":"notes.md"}' }))
      .toEqual({ summary: null, argument: null });
  });
});
