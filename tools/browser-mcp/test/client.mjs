import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

export const cli = fileURLToPath(new URL('../dist/cli.js', import.meta.url));

export async function withClient(args, run, env = {}) {
  const transport = new StdioClientTransport({
    command: process.execPath, args: [cli, '--headless', ...args], stderr: 'pipe', env,
  });
  transport.stderr.resume();
  const client = new Client({ name: 'cortana-test', version: '1' });
  try {
    await client.connect(transport);
    const call = (name, args) => client.callTool(
      { name: 'browser_' + name, arguments: args }, undefined, { timeout: 12000 },
    );
    const ok = async (name, args) => {
      const result = await call(name, args);
      const text = result.content.find(c => c.type === 'text')?.text;
      assert.ok(!result.isError, text);
      assert.equal(typeof text, 'string');
      return text;
    };
    return await run({ client, call, ok });
  } finally {
    try { await client.close(); }
    finally { await transport.close(); }
  }
}
