import { execFile } from 'node:child_process';
import { backendCommand } from './system.js';
import type { ConfigReply } from '../shared/desktop.js';

/** The main process chooses the binary and path. Secrets travel on stdin only.
 * Keep setup and repair available even when the conversation host cannot start. */
export function editConfiguration(
  binary: string, path: string, cwd: string, env: NodeJS.ProcessEnv, request: unknown,
): Promise<ConfigReply> {
  const failed: ConfigReply = { ok: false, code: 'unavailable', error: '未能读取或保存设置，请检查本地后端后重试。' };
  let input: string;
  try {
    input = JSON.stringify(request);
    if (!input || Buffer.byteLength(input) > 4 * 1024 * 1024) {
      return Promise.resolve({ ok: false, code: 'invalid', error: '设置内容为空或超过 4 MiB。' });
    }
  } catch {
    return Promise.resolve(failed);
  }
  return new Promise((resolve) => {
    const command = backendCommand(binary, ['--config', path, 'desktop-config'], env);
    const child = execFile(command.bin, command.args, {
      cwd, env: command.env, windowsHide: true, timeout: 15_000, maxBuffer: 8 * 1024 * 1024, encoding: 'utf8',
    }, (error, response) => {
      if (error) return resolve(failed);
      try {
        const reply: ConfigReply = JSON.parse(response);
        if (reply?.ok === true && typeof reply.snapshot?.revision === 'string' &&
          typeof reply.snapshot.default_prompt === 'string' && reply.snapshot.settings &&
          typeof reply.snapshot.settings === 'object') return resolve(reply);
        if (reply?.ok === false && typeof reply.error === 'string' && typeof reply.code === 'string') return resolve(reply);
      } catch {
        // Never forward a child error, malformed response or stderr containing input values.
      }
      resolve(failed);
    });
    child.stdin?.on('error', () => resolve(failed));
    child.stdin?.end(input);
  });
}
