// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import { renderMarkdown, sanitizePrompt } from '../src/renderer/sanitize';

describe('Telegram prompt sanitization', () => {
  it('preserves the documented tags, line breaks, links and spoilers', () => {
    const html = '<b>b</b>\n<strong>s</strong><i>i</i><em>e</em><u>u</u><ins>i</ins><s>s</s><strike>s</strike><del>d</del><pre><code>1</code></pre><a href="https://example.invalid/">链接</a><blockquote>引用</blockquote><tg-spoiler>内容</tg-spoiler><span class="tg-spoiler">内容</span>';
    expect(sanitizePrompt(html)).toBe(html);
  });

  it('removes unlisted tags, attributes, styles and unsafe links', () => {
    const html = '<b id="x" data-x="1" aria-label="x" onclick="go()">确认</b><span class="x">内容</span>' +
      '<a href="javascript:go()">恶意</a><a href="file:///outside">文件</a><a href="/local">相对</a>' +
      '<img src="/image" onerror="go()"><script>go()</script><div>保留文字</div>';
    expect(sanitizePrompt(html)).toBe('<b>确认</b>内容<a>恶意</a><a>文件</a><a>相对</a>保留文字');
    expect(sanitizePrompt('<a href="mailto:owner@example.invalid" target="_blank">联系</a>'))
      .toBe('<a href="mailto:owner@example.invalid">联系</a>');
  });

  it('keeps note links in the memory viewer and adds a copy control to code', () => {
    const text = '[笔记](./foo.md) [不安全](javascript:go())\n\n```sh\necho x\n```';
    const note = renderMarkdown(text, true);
    expect(note).toContain('href="./foo.md"');
    expect(note).toContain('data-copy-code');
    expect(note).toContain('<span class="code-language">sh</span>');
    expect(note).not.toContain('href="javascript:');
    expect(renderMarkdown(text, false)).not.toContain('href="./foo.md"');
  });

  it('highlights only rendered text, leaving link targets and copy labels intact', () => {
    const note = renderMarkdown('[needle](./needle.md) and **Needle**', true, 'needle');
    expect(note).toContain('href="./needle.md"><mark>needle</mark>');
    expect(note).toContain('<strong><mark>Needle</mark></strong>');
  });
});

describe('local file controls', () => {
  function render(text: string, highlight = '', assetBaseUrl?: string) {
    const element = document.createElement('div');
    element.innerHTML = renderMarkdown(text, !!assetBaseUrl, highlight, { localFiles: true, assetBaseUrl });
    return element;
  }

  it('links only safe destinations and preserves rendered text while highlighting', () => {
    const input = '[报告](file:///tmp/My%20Report.md:3#总结) 和 `~/My Docs/Report.html` 以及 /tmp/调研报告.md中。\n\n' +
      '[外部](https://example.invalid) [危险](javascript:go()) [远程](file://evil/share) [网络](//tmp/root)\n\n' +
      '[`/tmp/link.txt`](https://example.invalid) `cat /tmp/a.md && ls`\n\n```sh\n/tmp/fenced.md\n```';
    const original = document.createElement('div');
    original.innerHTML = renderMarkdown(input, false);
    const element = render(input, '报告 Report');
    expect(element.textContent).toBe(original.textContent);
    expect(element.querySelectorAll('[data-local-file]')).toHaveLength(3);
    const link = element.querySelector<HTMLAnchorElement>('a.local-file-link')!;
    expect(link.hasAttribute('href')).toBe(false);
    expect(link.getAttribute('role')).toBe('button');
    expect(link.tabIndex).toBe(0);
    expect(link.dataset.localFile).toBe('/tmp/My Report.md');
    expect(link.dataset.localFragment).toBe('总结');
    expect(link.querySelector('mark')?.textContent).toBe('报告');
    expect(element.querySelector('button.local-file-chip[type="button"] code')?.textContent).toBe('~/My Docs/Report.html');
    expect(element.querySelector('button.local-file-link[type="button"]')?.textContent).toBe('/tmp/调研报告.md');
    expect(element.querySelector('.code-copy')?.textContent).toBe('复制代码');
    expect(element.querySelector('a[href]')?.getAttribute('href')).toBe('https://example.invalid/');
    expect(element.innerHTML).not.toMatch(/javascript:|file:\/\/evil|href="\/\/tmp/);
    expect(original.querySelector('[data-local-file]')).toBeNull();
  });

  it('accepts only session-relative image paths and ignores forged controls', () => {
    const base = 'cortana-preview://preview/test-session/';
    const element = render('![说明](./图片/name%20a.png "图") ![越界](../secret.png) ![隐藏](.keys/key.png) ' +
      '![穿越](%2e%2e/secret.png) ![外部](https://invalid/x.png) ![绝对](/tmp/a.png) ![非图片](a.js) ' +
      '<img src="data:image/svg+xml,bad" onerror="run()"> <a class="local-file-link" data-local-file="/tmp/secret">伪造</a>', '', base);
    expect(element.querySelectorAll('img')).toHaveLength(1);
    expect(element.querySelector('img')?.getAttribute('src')).toBe(base + encodeURIComponent('图片') + '/name%20a.png');
    expect(element.querySelector('img')?.alt).toBe('说明');
    expect(element.querySelector('img')?.title).toBe('图');
    expect(element.innerHTML).not.toMatch(/onerror|data:image|data-local-file|\.\.\/|https:|\.keys/);
    expect(render('![图片](local.png)').querySelector('img')).toBeNull();
  });
});
