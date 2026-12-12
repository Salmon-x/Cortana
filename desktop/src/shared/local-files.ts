import { marked } from 'marked';

/** A decoded local destination. Editor positions are discarded, headings are kept separately. */
export interface LocalFile {
  path: string;
  fragment?: string;
}

const root = /(?:~|\/(?:Users|home|tmp|private|var|Volumes|Library|Applications|opt|etc))\//;
const fileUrl = /^file:\/\/(?:localhost)?(?=\/)/i;
const unsafe = /[\0\r\n\\]/;
const command = /[|`;<>]|&&|\$\(|\s--?\S|\s(?:~?\/|file:\/\/)/;
const fileTools = new Set(['file_write', 'file_edit', 'file_read', 'send_file']);

/** Types served as images, including SVG which is always rendered in an img element. */
export const imageTypes: ReadonlyMap<string, string> = new Map([
  ['png', 'image/png'], ['jpg', 'image/jpeg'], ['jpeg', 'image/jpeg'], ['webp', 'image/webp'],
  ['gif', 'image/gif'], ['bmp', 'image/bmp'], ['ico', 'image/x-icon'], ['avif', 'image/avif'], ['svg', 'image/svg+xml'],
]);

/** An embedded Markdown image must use a supported extension and a safe relative URL. */
export function markdownImage(href: string) {
  const file = relativeFileLink(href);
  const ext = file && /\.([^./]+)$/.exec(file.path)?.[1].toLowerCase();
  return ext && imageTypes.has(ext) ? file : null;
}

function decodeTarget(value: string): LocalFile | null {
  if (!value || unsafe.test(value)) return null;
  const [address, hash] = value.split(/#(.*)/s, 2);
  try {
    const path = decodeURIComponent(address.split('?')[0]).replace(/:\d+(?::\d+)?$/, '');
    const fragment = hash ? decodeURIComponent(hash) : undefined;
    if (unsafe.test(path) || (fragment && unsafe.test(fragment))) return null;
    return fragment ? { path, fragment } : { path };
  } catch {
    return null;
  }
}

/** Explicit Markdown destinations may use any absolute POSIX path. */
export function localFileLink(value: string): LocalFile | null {
  const file = decodeTarget(value.replace(fileUrl, ''));
  if (!file || !/^(?:~?\/)(?!\/)/.test(file.path)) return null;
  return file;
}

/** Only single, complete paths qualify as inline code chips. */
export function inlineLocalFile(value: string): LocalFile | null {
  if (!(fileUrl.test(value) || value.search(root) === 0) || value.trim() !== value || command.test(value)) return null;
  const file = localFileLink(value);
  return file && !file.path.endsWith('/') && !command.test(file.path) ? file : null;
}

/** Resolve only visible descendants of the Markdown directory, or a heading in this file. */
export function relativeFileLink(value: string): LocalFile | null {
  if (value.startsWith('#')) return decodeTarget(value);
  if (/%2f/i.test(value)) return null;
  const file = decodeTarget(value);
  if (!file || /^(?:[\w+.-]+:|~?\/)/.test(file.path)) return null;
  const parts = file.path.split('/').filter((part) => part !== '.');
  if (!parts.length || parts.some((part) => !part || part.startsWith('.'))) return null;
  return { ...file, path: parts.join('/') };
}

/** Return spans in source order so linkification never alters the visible text. */
export function plainLocalFiles(text: string) {
  const matches: (LocalFile & { start: number; end: number })[] = [];
  // Consume network addresses in one pass too, so a directory in a remote URL cannot become a local grant.
  const prefix = new RegExp(String.raw`(?<![\w.%/~\\-])(?:file://(?:localhost)?/|${root.source})|//`, 'gi');
  const stop = /[\s,;!?'"\[\]{}<>`|\\，。；：！？、（）【】《》「」『』“”‘’]/;
  let match: RegExpExecArray | null;
  while ((match = prefix.exec(text))) {
    const start = match.index;
    let end = prefix.lastIndex;
    let depth = 0;
    let opening = 0;
    for (; end < text.length; end++) {
      const char = text[end];
      if (stop.test(char) || (char === ':' && !/\d/.test(text[end + 1]))) break;
      if (char === '(' && depth++ === 0) opening = end;
      if (char === ')' && depth-- === 0) break;
    }
    if (depth > 0) end = opening;
    prefix.lastIndex = end;
    if (match[0] === '//') continue;
    const raw = text.slice(start, end).replace(/\.+$/, '')
      .replace(/(\.[a-zA-Z][a-zA-Z0-9]{0,15}(?::\d+){0,2})\p{Script=Han}[^/.]*$/u, '$1');
    const target = inlineLocalFile(raw);
    if (target) matches.push({ ...target, start, end: start + raw.length });
  }
  return matches;
}

/** Resolve tool labels and structured file arguments identically in both processes. */
export function toolFiles(tool: { name: string; summary?: string; arguments?: unknown }) {
  const isFileTool = fileTools.has(tool.name);
  function target(value: unknown) {
    if (typeof value !== 'string' || !value || value.endsWith('…')) return null;
    const local = inlineLocalFile(value);
    if (local || !isFileTool || command.test(value)) return local;
    // A tool can explicitly name a dotfile or a cwd-relative path outside the current directory.
    const file = localFileLink(value) ?? decodeTarget(value);
    if (!file?.path || /^(?:[\w+.-]+:|\/\/)/.test(file.path) || command.test(file.path)) return null;
    return file;
  }
  let args = tool.arguments;
  if (isFileTool && typeof args === 'string') {
    try { args = JSON.parse(args); } catch { /* A truncated tool invocation may still have a complete summary. */ }
  }
  return { summary: target(tool.summary), argument: isFileTool ? target((args as { path?: unknown })?.path) : null };
}

/** Use the same Markdown tokens for authorization and rendering, including reference-style links. */
export function fileMarkdown(text: string) {
  const tokens = marked.lexer(text, { breaks: true, gfm: true });
  const paths = new Set<string>();
  const relative = new Set<string>();
  const link = (href: string, image: boolean) => {
    const file = localFileLink(href);
    if (file) paths.add(file.path);
    else {
      const target = image ? markdownImage(href) : relativeFileLink(href);
      if (target?.path) relative.add(target.path);
    }
  };
  const plain = (value: string) => {
    for (const match of plainLocalFiles(value)) paths.add(match.path);
  };
  marked.walkTokens(tokens, (token) => {
    if (token.type === 'link' || token.type === 'image') link(token.href, token.type === 'image');
    else if (token.type === 'codespan' && !/[\r\n]/.test(token.raw)) {
      const file = inlineLocalFile(token.text);
      if (file) paths.add(file.path);
    } else if (token.type === 'text' && !token.tokens) plain(token.text);
    else if (token.type === 'html') {
      for (const tag of token.raw.matchAll(/<(a|img)\s[^>]*>/gi)) {
        const attr = tag[1].toLowerCase() === 'a' ? 'href' : 'src';
        const match = new RegExp('\\s' + attr + '\\s*=\\s*(?:"([^"]*)"|\'([^\']*)\'|([^\\s>]+))', 'i').exec(tag[0]);
        if (match) link(match[1] ?? match[2] ?? match[3], attr === 'src');
      }
      plain(token.raw.replace(/<[^>]*>/g, ' '));
    }
  });
  return { tokens, paths, relative };
}

/** Absolute and home-relative file references in a conversation or tool result. */
export function extractLocalFilePaths(text: string): string[] {
  return text.includes('/') || /%2f/i.test(text) ? [...fileMarkdown(text).paths] : [];
}

/** Relative link and image destinations actually written in a Markdown document. */
export function extractMarkdownRelativeLinks(text: string): string[] {
  return [...fileMarkdown(text).relative];
}
