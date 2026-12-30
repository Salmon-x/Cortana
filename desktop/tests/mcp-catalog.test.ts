import { mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { readMcpCatalog } from '../src/main/mcp-catalog';

let root: string;
let data: string;
let path: string;
const valid = { version: 1, servers: { notes: { tools: [] } } };

beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'cortana-catalog-'));
  data = join(root, 'data');
  path = join(data, 'mcp-catalog.json');
  await mkdir(data);
});

afterEach(async () => { await rm(root, { recursive: true, force: true }); });

it('reads v1 display metadata without changing the file or forwarding arbitrary fields', async () => {
  const hints = { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false };
  const template = { name: 'note', uriTemplate: 'notes://{id}', description: '笔记', mimeType: 'text/plain' };
  const server = {
    fetched_at: 1720000000000, expires_at: 1720000005000, protocol: '2025-03-26',
    server_info: { name: 'Notes', version: '1.2' }, instructions: '先搜索。', has_resources: true,
  };
  const raw = JSON.stringify({ version: 1, servers: { notes: {
    ...server, config_hash: 'private', headers: { Authorization: 'private' },
    server_info: { ...server.server_info, icons: ['private'] },
    tools: [{
      name: 'find', title: '搜索', description: '查找笔记',
      annotations: { ...hints, other: 'private' }, outputSchema: { default: 'private' },
      inputSchema: { type: 'object', required: ['query', 'unknown'], properties: {
        query: { type: 'string', description: '关键词', default: 'private' },
        limit: { type: ['integer', 'null'], examples: ['private'] },
      } },
    }],
    prompts: [{ name: 'summary', description: '摘要', arguments: [{ name: 'team', required: true, value: 'private' }] }],
    resource_templates: [{ ...template, annotations: { private: true } }],
  } } });
  await writeFile(path, raw);
  expect(await readMcpCatalog(data)).toEqual({ servers: { notes: {
    ...server,
    tools: [{ name: 'find', title: '搜索', description: '查找笔记', annotations: hints, parameters: [
      { name: 'query', type: 'string', required: true, description: '关键词' },
      { name: 'limit', type: 'integer | null', required: false, description: null },
    ] }],
    prompts: [{ name: 'summary', title: null, description: '摘要', arguments: [
      { name: 'team', description: null, required: true },
    ] }],
    resource_templates: [template],
  } } });
  expect(await readFile(path, 'utf8')).toBe(raw);
});

it('starts empty for absent data directories, absent files and directories in place of files', async () => {
  await expect(readMcpCatalog(join(root, 'missing'))).resolves.toEqual({ servers: {} });
  await expect(readMcpCatalog(data)).resolves.toEqual({ servers: {} });
  await mkdir(path);
  await expect(readMcpCatalog(data)).resolves.toEqual({ servers: {} });
});

it.each([
  '{', 'null', '[]', '{"version":1}', '{"version":1,"servers":[]}',
  '{"version":1,"servers":{"notes":{"tools":{}}}}',
  JSON.stringify({ ...valid, version: 2 }), JSON.stringify({ ...valid, version: '1' }),
])('ignores malformed or incompatible cache %s', async (input) => {
  await writeFile(path, input);
  await expect(readMcpCatalog(data)).resolves.toEqual({ servers: {} });
});

it.skipIf(process.platform === 'win32').each(['inside', 'outside'])('rejects symlinks %s the data directory', async (where) => {
  const target = join(where === 'inside' ? data : root, 'other.json');
  await writeFile(target, JSON.stringify(valid));
  await symlink(target, path);
  await expect(readMcpCatalog(data)).resolves.toEqual({ servers: {} });
});

it('allows 8 MiB but rejects a larger regular file even with valid JSON', async () => {
  const input = JSON.stringify(valid).padEnd(8 * 1024 * 1024);
  await writeFile(path, input);
  expect((await readMcpCatalog(data)).servers.notes.tools).toEqual([]);
  await writeFile(path, input + ' ');
  await expect(readMcpCatalog(data)).resolves.toEqual({ servers: {} });
});

it('bounds large schemas, handles reserved names and keeps only well-typed hints and arguments', async () => {
  const properties = Object.fromEntries(Array.from({ length: 2000 }, (_, i) => ['param' + i, { type: 'integer' }]));
  await writeFile(path, JSON.stringify({ version: 1, servers: { ['__proto__']: {
    fetched_at: 'invalid', server_info: { version: '1' }, has_resources: 'false',
    tools: [null, {}, { name: 'constructor', annotations: { readOnlyHint: 'yes', openWorldHint: false },
      inputSchema: { required: 'param0', properties } }, { name: 'other', inputSchema: { properties: [] } }],
    prompts: [{ name: 'p', arguments: [false, { name: 'x', required: 1 }] }],
    resource_templates: [{ name: 'missing-uri' }],
  } } }));
  const { servers } = await readMcpCatalog(data);
  expect(Object.hasOwn(servers, '__proto__')).toBe(true);
  const server = servers['__proto__'];
  expect(server).toMatchObject({ fetched_at: null, server_info: null, has_resources: false, resource_templates: [],
    prompts: [{ name: 'p', arguments: [{ name: 'x', required: false }] }] });
  expect(server.tools).toHaveLength(2);
  expect(server.tools[0].annotations).toEqual({ openWorldHint: false });
  expect(server.tools[0].parameters).toHaveLength(64);
  expect(server.tools[0].parameters[0].required).toBe(false);
  expect(server.tools[1].parameters).toEqual([]);
});
