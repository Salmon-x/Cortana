import { readFileSync, watchFile } from 'node:fs';
import { createInterface } from 'node:readline';

const path = process.argv[2];
const send = (message) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');

for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  const { id, method } = JSON.parse(line);
  if (method === 'notifications/initialized') {
    watchFile(path, { interval: 50, persistent: false }, () => send({ method: 'notifications/tools/list_changed' }));
    continue;
  }
  if (id === undefined) continue;
  const reply = (result) => send({ id, result });
  switch (method) {
    case 'initialize':
      reply({
        protocolVersion: '2025-11-25',
        capabilities: { tools: { listChanged: true }, prompts: {}, resources: {} },
        serverInfo: { name: 'offline-catalog', version: '1.0.0' },
      });
      break;
    case 'tools/list':
      reply({ tools: JSON.parse(readFileSync(path, 'utf8')) });
      break;
    case 'prompts/list':
      reply({ prompts: [] });
      break;
    case 'resources/templates/list':
      reply({ resourceTemplates: [] });
      break;
    case 'resources/list':
      reply({ resources: [] });
      break;
    default:
      send({ id, error: { code: -32601, message: 'Method not found' } });
  }
}
