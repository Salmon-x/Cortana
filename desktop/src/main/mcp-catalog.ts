import { constants } from 'node:fs';
import { lstat, open, realpath } from 'node:fs/promises';
import { join } from 'node:path';
import type { McpCatalog, McpCatalogParameter, McpCatalogTool } from '../shared/desktop.js';

const maxBytes = 8 * 1024 * 1024;
const hints = ['readOnlyHint', 'destructiveHint', 'idempotentHint', 'openWorldHint'] as const;
const types = new Set(['string', 'number', 'integer', 'boolean', 'object', 'array', 'null']);
type Entry = Record<string, unknown>;

function record(value: unknown): value is Entry {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function text(value: unknown, limit = 4096) {
  if (typeof value !== 'string') return null;
  return value.length <= limit ? value : value.slice(0, limit - 1) + '…';
}

function timestamp(value: unknown) {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null;
}

function annotations(value: unknown): McpCatalogTool['annotations'] {
  if (!record(value)) return null;
  const result: NonNullable<McpCatalogTool['annotations']> = {};
  for (const key of hints) {
    if (typeof value[key] === 'boolean') result[key] = value[key];
  }
  return Object.keys(result).length ? result : null;
}

function parameterType(value: unknown) {
  const options = Array.isArray(value) ? value.slice(0, types.size) : [value];
  return options.filter((item) => typeof item === 'string' && types.has(item)).join(' | ') || 'unknown';
}

function unavailable(): McpCatalog {
  return { status: 'unavailable', servers: {} };
}

function project(value: unknown): McpCatalog {
  if (!record(value) || value.version !== 1 || !record(value.servers)) return unavailable();

  // Even very small input records can expand substantially when normalized for IPC.
  let remaining = 16_384;
  function named(items: unknown, limit: number, identity = 'name') {
    const result: (Entry & { name: string })[] = [];
    if (!Array.isArray(items)) return result;
    const seen = new Set<string>();
    for (const item of items) {
      if (!remaining || result.length >= limit) break;
      if (!record(item) || typeof item.name !== 'string' || !item.name.trim() ||
          item.name.length > 256) continue;
      const key = item[identity];
      if (typeof key !== 'string' || !key || seen.has(key)) continue;
      seen.add(key);
      result.push(item as Entry & { name: string });
      remaining--;
    }
    return result;
  }

  function parameters(schema: unknown) {
    const result: McpCatalogParameter[] = [];
    if (!record(schema) || !record(schema.properties) || !remaining) return result;
    const required = new Set<string>();
    if (Array.isArray(schema.required)) {
      for (const key of schema.required) {
        if (typeof key === 'string' && Object.hasOwn(schema.properties, key)) required.add(key);
      }
    }
    for (const name in schema.properties) {
      if (!remaining || result.length >= 64) break;
      if (!Object.hasOwn(schema.properties, name) || !name || name.length > 256) continue;
      const property = schema.properties[name];
      if (!record(property)) continue;
      result.push({
        name, type: parameterType(property.type), required: required.has(name),
        description: text(property.description, 1024),
      });
      remaining--;
    }
    return result;
  }

  const servers = new Map<string, McpCatalog['servers'][string]>();
  for (const name in value.servers) {
    if (servers.size >= 256) break;
    if (!Object.hasOwn(value.servers, name) || !name.trim() || name.length > 256) continue;
    const entry = value.servers[name];
    if (!record(entry) || !Array.isArray(entry.tools) ||
        (entry.prompts !== undefined && !Array.isArray(entry.prompts)) ||
        (entry.resource_templates !== undefined && !Array.isArray(entry.resource_templates))) continue;
    const info = record(entry.server_info) ? entry.server_info : {};
    const serverName = text(info.name, 256);
    const version = text(info.version, 128);
    const tools = named(entry.tools, 512).map((tool) => ({
      name: tool.name, title: text(tool.title, 256), description: text(tool.description),
      annotations: annotations(tool.annotations), parameters: parameters(tool.inputSchema),
    }));
    servers.set(name, {
      fetched_at: timestamp(entry.fetched_at),
      expires_at: timestamp(entry.expires_at),
      protocol: text(entry.protocol, 128),
      server_info: serverName ? { name: serverName, ...(version && { version }) } : null,
      instructions: text(entry.instructions, 8192),
      has_resources: entry.has_resources === true,
      tools, tools_total_in_cache: entry.tools.length,
      prompts: named(entry.prompts, 128).map((prompt) => ({
        name: prompt.name, title: text(prompt.title, 256), description: text(prompt.description),
        arguments: named(prompt.arguments, 64).map((arg) => ({
          name: arg.name, description: text(arg.description, 1024), required: arg.required === true,
        })),
      })),
      resource_templates: named(entry.resource_templates, 128, 'uriTemplate').flatMap((template) =>
        typeof template.uriTemplate === 'string' && template.uriTemplate && template.uriTemplate.length <= 2048
          ? [{ name: template.name, uriTemplate: template.uriTemplate,
            description: text(template.description), mimeType: text(template.mimeType, 256) }] : []),
      truncated: entry.tools.length > tools.length || remaining === 0,
    });
  }
  if (!servers.size && Object.keys(value.servers).length) return unavailable();
  return { status: 'ready', servers: Object.fromEntries(servers) };
}

/** Read the fixed cache file, distinguishing a cold start from an unusable cache. */
export async function readMcpCatalog(dataDir?: string | null): Promise<McpCatalog> {
  if (!dataDir) return { status: 'missing', servers: {} };
  try {
    const root = await realpath(dataDir);
    const path = join(root, 'mcp-catalog.json');
    // Also check before opening on Windows, where O_NOFOLLOW may be unavailable.
    if (!(await lstat(path)).isFile()) return unavailable();
    const handle = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
    try {
      const file = await handle.stat();
      if (!file.isFile() || file.size > maxBytes || await realpath(path) !== path) return unavailable();
      const current = await lstat(path);
      if (!current.isFile() || file.dev !== current.dev || file.ino !== current.ino) return unavailable();

      // Bound the read even if a writer grows the file after stat.
      const bytes = Buffer.alloc(file.size + 1);
      let position = 0;
      while (position < bytes.length) {
        const { bytesRead } = await handle.read(bytes, position, bytes.length - position, position);
        if (!bytesRead) break;
        position += bytesRead;
      }
      if (position !== file.size) return unavailable();
      const json = new TextDecoder('utf-8', { fatal: true }).decode(bytes.subarray(0, position));
      return project(JSON.parse(json));
    } finally {
      await handle.close();
    }
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'ENOENT' ? { status: 'missing', servers: {} } : unavailable();
  }
}
