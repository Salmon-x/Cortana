import { randomUUID } from 'node:crypto';
import { constants, type Stats } from 'node:fs';
import { lstat, open, realpath } from 'node:fs/promises';
import { homedir } from 'node:os';
import { basename, dirname, extname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import type { FilePreview } from '../shared/desktop.js';
import { extractLocalFilePaths, fileMarkdown, imageTypes, localFileLink, relativeFileLink, toolFiles, unsafeWindowsPath } from '../shared/local-files.js';
import type { ProtocolEvent, Result, StepToolTrace, StepTrace } from '../shared/protocol.js';

const MiB = 1024 ** 2;
const textLimit = 2 * MiB;
const htmlLimit = 5 * MiB;
const assetLimit = 20 * MiB;
const denied = '仅支持打开对话中出现的文件。';
const missing = '找不到此文件，可能已被移动或删除。';
const markdown = new Set(['md', 'markdown', 'mdown', 'mkd']);
const html = new Set(['html', 'htm', 'xhtml']);
const textTypes = new Set((
  'txt text log json jsonl toml yaml yml xml csv tsv ini conf ts tsx js jsx mjs cjs css scss less py rs go java kt swift ' +
  'c h cpp hpp sh zsh bash sql graphql diff patch rb php vue svelte lua r dart m mm cc hh cs mdx env cfg properties'
).split(' '));
const mimeTypes = new Map([
  ...imageTypes,
  ['html', 'text/html; charset=utf-8'], ['htm', 'text/html; charset=utf-8'], ['xhtml', 'application/xhtml+xml'],
  ['css', 'text/css; charset=utf-8'], ['js', 'text/javascript; charset=utf-8'], ['mjs', 'text/javascript; charset=utf-8'],
  ['json', 'application/json'], ['xml', 'application/xml'], ['txt', 'text/plain; charset=utf-8'],
  ['woff2', 'font/woff2'], ['woff', 'font/woff'], ['ttf', 'font/ttf'], ['otf', 'font/otf'],
  ['mp4', 'video/mp4'], ['webm', 'video/webm'], ['mp3', 'audio/mpeg'], ['wav', 'audio/wav'], ['ogg', 'audio/ogg'],
]);

type Session = {
  entryRealPath: string;
  rootDir: string;
  kind: 'markdown' | 'html' | 'image';
  links?: ReadonlySet<string>;
};
type Tool = Pick<StepToolTrace, 'name' | 'summary' | 'arguments' | 'output'>;
type LiveText = { text: string; bytes: number; step?: number };

function extension(path: string) {
  return extname(path).slice(1).toLowerCase();
}

function baseUrl(token: string) {
  return `cortana-preview://preview/${token}/`;
}

function htmlPolicy(token: string) {
  // Sandboxed frames have an opaque origin. Scope local resources to this session explicitly.
  const base = baseUrl(token);
  return `default-src 'none'; script-src 'unsafe-inline' ${base} blob: https:; style-src 'unsafe-inline' ${base} blob: https:; ` +
    `img-src ${base} data: blob: https:; font-src ${base} data: https:; media-src ${base} data: blob:; ` +
    "connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none';";
}

function visibleChild(root: string, path: string) {
  return path.startsWith(root.endsWith(sep) ? root : root + sep) &&
    relative(root, path).split(sep).every((part) => part && !part.startsWith('.'));
}

async function inspect(path: string, root?: string) {
  try {
    const real = await realpath(path);
    if (root && !visibleChild(root, real)) throw new Error(denied);
    return { real, stat: await lstat(real) };
  } catch (error) {
    if (['ENOENT', 'ENOTDIR'].includes((error as NodeJS.ErrnoException).code ?? '')) throw new Error(missing);
    throw error;
  }
}

// Check the opened descriptor against the original path and inode, and never follow a
// replacement symlink, block on a FIFO or allocate more bytes if the file grows.
async function readChecked(real: string, stat: Stats, limit: number) {
  if (!stat.isFile() || stat.size > limit) throw new Error(denied);
  const handle = await open(real, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const file = await handle.stat();
    const checked = await lstat(real);
    if (!file.isFile() || file.size > limit || file.dev !== stat.dev || file.ino !== stat.ino ||
        file.dev !== checked.dev || file.ino !== checked.ino || await realpath(real) !== real) throw new Error(denied);
    const bytes = new Uint8Array(file.size);
    let offset = 0;
    while (offset < bytes.length) {
      const { bytesRead } = await handle.read(bytes, offset, bytes.length - offset, offset);
      if (!bytesRead) break;
      offset += bytesRead;
    }
    return bytes.subarray(0, offset);
  } finally {
    await handle.close();
  }
}

/** Owns conversation grants and short-lived capabilities for embedded file content. */
export class FilePreviewService {
  readonly #knownOutputPaths = new Set<string>();
  readonly #liveTurnText = new Map<string, LiveText>();
  readonly #sessions = new Map<string, Session>();
  readonly #markdownRoots = new Map<string, string>();
  readonly #relativeRoots = new Map<string, string>();

  constructor(private readonly cwd: string, private readonly home = process.env.HOME || homedir()) {}

  #absolute(path: string) {
    return path.startsWith('~/') ? resolve(this.home, path.slice(2)) : resolve(this.cwd, path);
  }

  #remember(value: string, root?: string) {
    const path = this.#absolute(value);
    if (root && !this.#knownOutputPaths.has(path)) this.#relativeRoots.set(path, root);
    if (!root) this.#relativeRoots.delete(path);
    this.#knownOutputPaths.add(path);
    if (this.#knownOutputPaths.size > 10_000) {
      const oldest = this.#knownOutputPaths.values().next().value!;
      this.#knownOutputPaths.delete(oldest);
      this.#relativeRoots.delete(oldest);
      this.#markdownRoots.delete(oldest);
    }
  }

  /** Register an attachment accepted by inspection or reported by the backend. */
  rememberAttachment(path: string) {
    if (isAbsolute(path) && !path.includes('\0')) this.#remember(path);
  }

  /** Collect destinations from a complete message, never from individual deltas. */
  rememberText(text: unknown) {
    if (typeof text !== 'string') return;
    for (const path of extractLocalFilePaths(text)) this.#remember(path);
  }

  #rememberTool(tool: Tool, targetsOnly = false) {
    const { summary, argument } = toolFiles(tool);
    if (summary) this.#remember(summary.path);
    if (argument) this.#remember(argument.path);
    if (targetsOnly) return;
    if (!summary) this.rememberText(tool.summary);
    this.rememberText(tool.arguments);
    this.rememberText(tool.output);
  }

  /** Background progress only exposes its tool targets as file controls. */
  rememberTaskTargets(steps: StepTrace[] | undefined) {
    for (const step of steps ?? []) {
      for (const tool of step.tools ?? []) this.#rememberTool(tool, true);
    }
  }

  /** Register the visible conversation and its tool targets. */
  rememberHistory(items: Result<'history'>['items']) {
    for (const item of items) {
      this.rememberText(item.text);
      for (const tool of item.tools ?? []) this.#rememberTool(tool);
      for (const step of item.trace?.steps ?? []) {
        if ('text' in step) this.rememberText(step.text);
        this.rememberText(step.note);
        for (const tool of step.tools ?? []) this.#rememberTool(tool);
      }
    }
  }

  /** Buffer by turn so streaming work is linear in the number of bytes received. */
  observe(event: ProtocolEvent) {
    switch (event.event) {
      case 'turn_started':
        this.#liveTurnText.set(event.turn, { text: '', bytes: 0 });
        break;
      case 'text': {
        const live = this.#liveTurnText.get(event.turn) ?? { text: '', bytes: 0 };
        const remaining = textLimit - live.bytes;
        if (remaining <= 0) break;
        const size = Buffer.byteLength(event.delta);
        live.text += size <= remaining ? event.delta : new TextDecoder().decode(
          Buffer.from(event.delta).subarray(0, remaining), { stream: true });
        live.bytes += Math.min(size, remaining);
        live.step = event.step;
        this.#liveTurnText.set(event.turn, live);
        break;
      }
      case 'step_reset': {
        const live = this.#liveTurnText.get(event.turn);
        if (event.step == null || live?.step === event.step) this.#liveTurnText.delete(event.turn);
        break;
      }
      case 'turn_finished': {
        const live = this.#liveTurnText.get(event.turn);
        this.#liveTurnText.delete(event.turn);
        this.rememberText(live?.text);
        if (event.text !== live?.text) this.rememberText(event.text);
        break;
      }
      case 'message':
        this.rememberText(event.text);
        break;
      case 'tool_started': {
        // The chat moves the step's streamed reply into a note when its first tool starts.
        const live = this.#liveTurnText.get(event.turn);
        if (live && (event.step === undefined || live.step === event.step)) {
          this.#liveTurnText.delete(event.turn);
          this.rememberText(live.text);
        }
        this.#rememberTool(event);
        break;
      }
      case 'tool_finished':
        this.#rememberTool(event);
        break;
      case 'task_tool_started':
      case 'task_tool_finished':
        this.#rememberTool(event, true);
        break;
    }
  }

  /** Drop unfinished streams when their backend exits. */
  clearTurns() {
    this.#liveTurnText.clear();
  }

  #authorized(target: unknown, basePath?: string) {
    if (typeof target !== 'string' || !target || /^\/\/|[\0\r\n]/.test(target)) throw new Error(denied);
    const root = basePath === undefined ? this.cwd : this.#markdownRoots.get(basePath);
    if (!root) throw new Error(denied);
    // Already decoded paths (including literal % and # in filenames) take precedence.
    const direct = target.startsWith('~/') ? this.#absolute(target) : resolve(root, target);
    if (this.#knownOutputPaths.has(direct)) return direct;
    const file = localFileLink(target) ?? relativeFileLink(target);
    const decoded = file?.path
      ? (isAbsolute(file.path) || file.path.startsWith('~/') ? this.#absolute(file.path) : resolve(root, file.path))
      : null;
    if (decoded && this.#knownOutputPaths.has(decoded)) return decoded;
    for (const live of this.#liveTurnText.values()) {
      this.rememberText(live.text);
      if (this.#knownOutputPaths.has(direct)) return direct;
      if (decoded && this.#knownOutputPaths.has(decoded)) return decoded;
    }
    throw new Error(denied);
  }

  /** Verify both the grant and the current on-disk destination before a shell operation. */
  async existingPath(target: unknown) {
    const path = this.#authorized(target);
    await inspect(path, this.#relativeRoots.get(path));
    return path;
  }

  #session(entryRealPath: string, kind: Session['kind'], links?: ReadonlySet<string>) {
    const token = randomUUID();
    this.#sessions.set(token, { entryRealPath, rootDir: dirname(entryRealPath), kind, links });
    if (this.#sessions.size > 16) this.close(this.#sessions.keys().next().value!);
    return token;
  }

  /** Read a fresh snapshot. Markdown grants only the targets named by this document. */
  async preview(target: unknown, basePath?: string): Promise<FilePreview> {
    const path = this.#authorized(target, basePath);
    const { real, stat } = await inspect(path, this.#relativeRoots.get(path));
    const displayPath = path.startsWith(this.home + sep) ? '~' + path.slice(this.home.length).split(sep).join('/') : path;
    const info = { path, name: basename(path), size: stat.size, displayPath };
    const binary = { ...info, kind: 'unsupported', reason: 'binary' } as const;
    if (stat.isDirectory()) return { ...info, kind: 'unsupported', reason: 'directory' };
    if (!stat.isFile()) return binary;
    const ext = extension(real);
    const kind = markdown.has(ext) ? 'markdown' : html.has(ext) ? 'html' : imageTypes.has(ext) ? 'image'
      : !ext || textTypes.has(ext) ? 'text' : null;
    if (!kind) return binary;
    const limit = kind === 'html' ? htmlLimit : kind === 'image' ? assetLimit : textLimit;
    if (stat.size > limit) return { ...info, kind: 'unsupported', reason: 'too-large' };
    const entry = encodeURIComponent(basename(real));
    if (kind === 'image') {
      const token = this.#session(real, kind);
      return { ...info, kind, token, previewUrl: baseUrl(token) + entry };
    }
    const bytes = await readChecked(real, stat, limit);
    if (bytes.includes(0)) return binary;
    if (kind === 'html') {
      const token = this.#session(real, kind);
      const source = bytes.length <= textLimit ? new TextDecoder().decode(bytes) : null;
      return { ...info, kind, source, token, previewUrl: baseUrl(token) + entry };
    }
    let text: string;
    try { text = new TextDecoder('utf-8', { fatal: true }).decode(bytes); } catch { return binary; }
    if (kind === 'text') return { ...info, kind, text };
    const root = dirname(real);
    const { paths, relative } = fileMarkdown(text);
    this.#markdownRoots.set(path, root);
    for (const local of paths) this.#remember(local);
    for (const link of relative) this.#remember(join(root, link), root);
    const token = this.#session(real, kind, relative);
    return { ...info, kind, token, text, assetBaseUrl: baseUrl(token) };
  }

  /** Invalidate an individual resource URL namespace. */
  close(token: string) {
    this.#sessions.delete(token);
  }

  /** Revoke every embedded resource when its window goes away. */
  closeAll() {
    this.#sessions.clear();
  }

  #route(url: string) {
    const match = /^cortana-preview:\/\/preview\/([^/?#]+)\/([^?#]+)(?:[?#].*)?$/.exec(url);
    if (!match) return null;
    const token = match[1];
    const session = this.#sessions.get(token);
    if (!session) return null;
    let parts: string[];
    try { parts = match[2].split('/').map(decodeURIComponent); } catch { return null; }
    if (parts.some((part) => !part || /[\/\\\0]/.test(part) || part === '.' || part === '..')) return null;
    const link = parts.join('/');
    if (unsafeWindowsPath(link)) return null;
    if (session.kind === 'markdown' && !session.links?.has(link)) return null;
    const path = join(session.rootDir, ...parts);
    const entry = path === session.entryRealPath;
    if (!entry && (session.kind === 'image' || parts.some((part) => part.startsWith('.')))) return null;
    return { token, session, path, entry };
  }

  /** Only HTML sessions can navigate a subframe, without changing its capability. */
  canNavigate(url: string, initiator?: string) {
    const route = this.#route(url);
    if (!route || route.session.kind !== 'html') return false;
    if (initiator?.startsWith('cortana-preview:') && this.#route(initiator)?.token !== route.token) return false;
    return route.entry || html.has(extension(route.path));
  }

  /** Serve a bounded local resource without exposing filesystem errors to the frame. */
  async respond(request: Pick<Request, 'method' | 'url'>): Promise<Response> {
    const headers = new Headers({ 'X-Content-Type-Options': 'nosniff', 'Cache-Control': 'no-store' });
    if (request.method !== 'GET' && request.method !== 'HEAD') {
      headers.set('Allow', 'GET, HEAD');
      return new Response(null, { status: 405, headers });
    }
    const route = this.#route(request.url);
    if (!route) return new Response(null, { status: 404, headers });
    const { token, session, path, entry } = route;
    try {
      const { real, stat } = await inspect(path, entry ? undefined : session.rootDir);
      if (entry && real !== session.entryRealPath) throw new Error(denied);
      const ext = extension(real);
      if (session.kind !== 'html' && !imageTypes.has(ext)) throw new Error(denied);
      const page = html.has(ext);
      if (html.has(extension(path)) && !page) throw new Error(denied);
      const bytes = await readChecked(real, stat, page ? htmlLimit : assetLimit);
      if ((page && bytes.includes(0)) || !this.#sessions.has(token)) throw new Error(denied);
      headers.set('Content-Type', mimeTypes.get(ext) ?? 'application/octet-stream');
      headers.set('Content-Length', String(bytes.length));
      if (page) headers.set('Content-Security-Policy', htmlPolicy(token));
      if (ext === 'svg') headers.set('Content-Security-Policy', "default-src 'none'; style-src 'unsafe-inline'; sandbox");
      return new Response(request.method === 'HEAD' ? null : bytes, { headers });
    } catch {
      return new Response(null, { status: 404, headers });
    }
  }
}
