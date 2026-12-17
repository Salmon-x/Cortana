import { isWindows } from './platform';
import DOMPurify from 'dompurify';
import { marked } from 'marked';
import { externalUrl } from '../shared/desktop.js';
import { fileMarkdown, inlineLocalFile, localFileLink, markdownImage, plainLocalFiles, relativeFileLink, type LocalFile } from '../shared/local-files.js';
import { highlightPattern } from './format.js';

const telegramTags = [
  'b', 'strong', 'i', 'em', 'u', 'ins', 's', 'strike', 'del', 'code', 'pre',
  'a', 'blockquote', 'tg-spoiler', 'span',
];

function clean(html: string, tags: string[], attributes: string[], localFiles = false) {
  return DOMPurify.sanitize(html, {
    ALLOWED_TAGS: tags, ALLOWED_ATTR: attributes,
    // Keep local hrefs only long enough to replace them with inert, validated controls.
    ...(localFiles && { ALLOWED_URI_REGEXP: isWindows
      ? /^(?:(?:https?|mailto):|[a-z]:[\\/]|file:\/\/(?:localhost)?\/|[^a-z]|[a-z+.\-]+(?:[^a-z+.\-:]|$))/i
      : /^(?:(?:https?|mailto):|file:\/\/(?:localhost)?\/|[^a-z]|[a-z+.\-]+(?:[^a-z+.\-:]|$))/i }),
    ALLOW_ARIA_ATTR: false, ALLOW_DATA_ATTR: false, RETURN_DOM_FRAGMENT: true,
  });
}

function serialize(fragment: DocumentFragment) {
  const wrapper = document.createElement('div');
  wrapper.append(fragment);
  return wrapper.innerHTML;
}

export function sanitizePrompt(html: string) {
  const fragment = clean(html, telegramTags, ['href', 'class']);
  for (const element of fragment.querySelectorAll('*')) {
    if (element.tagName === 'SPAN' && element.className !== 'tg-spoiler') {
      element.replaceWith(...element.childNodes);
      continue;
    }
    if (element.tagName !== 'SPAN') element.removeAttribute('class');
    if (element.hasAttribute('href')) {
      const href = element.tagName === 'A' ? externalUrl(element.getAttribute('href') ?? '') : null;
      if (href) element.setAttribute('href', href);
      else element.removeAttribute('href');
    }
  }
  return serialize(fragment);
}

function fileControl(file: LocalFile, anchor?: HTMLAnchorElement, chip = false) {
  const element = anchor ?? document.createElement('button');
  if (anchor) {
    anchor.removeAttribute('href');
    anchor.setAttribute('role', 'button');
    anchor.tabIndex = 0;
  } else element.type = 'button';
  element.className = chip ? 'local-file-chip' : 'local-file-link';
  element.dataset.localFile = file.path;
  if (file.fragment) element.dataset.localFragment = file.fragment;
  element.title = '在 Cortana 中打开：' + file.path;
  return element;
}

function linkText(fragment: DocumentFragment, paths: Set<string>) {
  for (const code of fragment.querySelectorAll('code')) {
    if (code.closest('pre, a, button')) continue;
    const file = inlineLocalFile(code.textContent ?? '');
    if (!file || !paths.has(file.path)) continue;
    const button = fileControl(file, undefined, true);
    code.replaceWith(button);
    button.append(code);
  }
  const walker = document.createTreeWalker(fragment, NodeFilter.SHOW_TEXT);
  const nodes: Text[] = [];
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    if (!node.parentElement?.closest('a, code, pre, button')) nodes.push(node);
  }
  for (const node of nodes) {
    const parts: (Node | string)[] = [];
    let offset = 0;
    for (const match of plainLocalFiles(node.data)) {
      if (!paths.has(match.path)) continue;
      const button = fileControl(match);
      button.textContent = node.data.slice(match.start, match.end);
      parts.push(node.data.slice(offset, match.start), button);
      offset = match.end;
    }
    if (offset) node.replaceWith(...parts, node.data.slice(offset));
  }
}

/** Render sanitized Markdown, optionally making known file references interactive. */
export function renderMarkdown(text: string, relativeLinks: boolean, highlight = '',
  options: { localFiles?: boolean; assetBaseUrl?: string } = {}) {
  const { localFiles, assetBaseUrl } = options;
  const files = localFiles || assetBaseUrl ? fileMarkdown(text) : null;
  const html = files ? marked.parser(files.tokens, { breaks: true, gfm: true }) : marked.parse(text, { async: false, breaks: true });
  const fragment = clean(html, [
    'p', 'br', 'a', 'b', 'strong', 'em', 'i', 'del', 's', 'ul', 'ol', 'li', 'code', 'pre',
    'blockquote', 'hr', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'table', 'thead', 'tbody', 'tr', 'th', 'td',
    ...(assetBaseUrl ? ['img'] : []),
  ], ['href', 'title', 'start', 'class', ...(assetBaseUrl ? ['src', 'alt'] : [])], localFiles);
  for (const img of fragment.querySelectorAll('img')) {
    const file = markdownImage(img.getAttribute('src') ?? '');
    if (assetBaseUrl && /^cortana-preview:\/\/preview\/[\w-]+\/$/.test(assetBaseUrl) &&
        file && files?.relative.has(file.path)) {
      img.setAttribute('src', assetBaseUrl + file.path.split('/').map(encodeURIComponent).join('/'));
    } else img.replaceWith(img.alt);
  }
  const slugs = new Map<string, number>();
  for (const heading of fragment.querySelectorAll<HTMLElement>('h1,h2,h3,h4,h5,h6')) {
    const slug = (heading.textContent ?? '').toLowerCase().trim().replace(/\s+/g, '-').replace(/[^\p{L}\p{N}_-]/gu, '');
    const count = slugs.get(slug) ?? 0;
    slugs.set(slug, count + 1);
    heading.dataset.heading = count ? slug + '-' + count : slug;
  }
  const language = new Map<Element, string>();
  for (const element of fragment.querySelectorAll('[class]')) {
    if (element.matches('pre > code')) {
      const match = /^language-([\w.+#-]{1,32})$/.exec(element.className);
      if (match) language.set(element, match[1]);
    }
    element.removeAttribute('class');
  }
  for (const link of fragment.querySelectorAll<HTMLAnchorElement>('a[href]')) {
    const href = link.getAttribute('href') ?? '';
    const target = externalUrl(href);
    const file = localFiles && localFileLink(href);
    if (target) link.setAttribute('href', target);
    else if (file && files?.paths.has(file.path)) fileControl(file, link);
    else if (!relativeLinks || !href || /^[\w+.-]+:|^\/\/|^\\/.test(href)) link.removeAttribute('href');
    else if (localFiles) {
      const relative = relativeFileLink(href);
      if (!relative || (relative.path && !files?.relative.has(relative.path))) link.removeAttribute('href');
    }
  }
  if (localFiles && files?.paths.size) linkText(fragment, files.paths);
  const pattern = highlightPattern(highlight);
  if (pattern) {
    const walker = document.createTreeWalker(fragment, NodeFilter.SHOW_TEXT);
    const nodes: Text[] = [];
    while (walker.nextNode()) nodes.push(walker.currentNode as Text);
    for (const node of nodes) {
      const parts = node.data.split(pattern);
      if (parts.length === 1) continue;
      node.replaceWith(...parts.map((part, index) => {
        if (index % 2 === 0) return part;
        const mark = document.createElement('mark');
        mark.textContent = part;
        return mark;
      }));
    }
  }
  for (const table of fragment.querySelectorAll('table')) {
    const scroller = document.createElement('div');
    scroller.className = 'table-scroll';
    table.replaceWith(scroller);
    scroller.append(table);
  }
  for (const code of fragment.querySelectorAll('pre > code')) {
    const pre = code.parentElement!;
    const shell = document.createElement('div');
    shell.className = 'code-block';
    const label = document.createElement('span');
    label.className = 'code-language';
    label.textContent = language.get(code) ?? '文本';
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'code-copy';
    button.dataset.copyCode = '';
    button.textContent = '复制代码';
    pre.replaceWith(shell);
    shell.append(label, button, pre);
  }
  return serialize(fragment);
}
