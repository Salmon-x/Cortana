import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';
import { installUpdate, runningApp } from '../scripts/update.mjs';

const roots: string[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true });
});

function fixture() {
  const root = mkdtempSync(join(tmpdir(), 'cortana-update-'));
  roots.push(root);
  const target = join(root, 'release', 'Cortana.app');
  const staged = join(root, 'staging', 'Cortana.app');
  for (const [path, version] of [[target, 'previous'], [staged, 'next']]) {
    mkdirSync(path, { recursive: true });
    writeFileSync(join(path, 'version'), version);
  }
  const active = { path: target, pid: 12, backend: 13, locks: ['desktop', 'lark'] };
  const host = { verify: vi.fn(), start: vi.fn(), stop: vi.fn(), current: vi.fn() };
  const version = (path: string) => readFileSync(join(path, 'version'), 'utf8');
  return { target, staged, active, host, version };
}

it('matches an exact bundle and its own backend only', () => {
  const app = '/path with spaces/Cortana.app';
  const main = join(app, 'Contents/MacOS/Cortana');
  const backend = join(app, 'Contents/Resources/bin/cortana');
  const rows = [
    { pid: 1, parent: 0, path: '/elsewhere' + main }, { pid: 2, parent: 1, path: backend },
    { pid: 3, parent: 0, path: main }, { pid: 4, parent: 3, path: backend },
  ];
  expect(runningApp(app, rows)).toEqual({ path: app, pid: 3, backend: 4 });
  expect(runningApp(app, rows.slice(0, 2))).toBeUndefined();
  expect(() => runningApp(app, [...rows, rows[2]])).toThrow('多个');
});

it('updates a running preview to the canonical location and retains the old release', async () => {
  const { target, staged, active, host, version } = fixture();
  active.path = '/test-results/Cortana.app';
  await installUpdate({ target, staged, active }, host);
  expect(host.verify.mock.calls).toEqual([[target, staged], [active.path, staged]]);
  expect(host.verify).toHaveBeenCalledBefore(host.stop);
  expect(host.stop).toHaveBeenCalledWith(active);
  expect(host.start).toHaveBeenCalledWith(target, active.locks, true);
  expect(version(target)).toBe('next');
  expect(version(join(dirname(staged), 'Cortana.previous'))).toBe('previous');
});

it('installs without launching when the app is stopped', async () => {
  const { target, staged, host, version } = fixture();
  await installUpdate({ target, staged, active: undefined }, host);
  expect(version(target)).toBe('next');
  expect(host.stop).not.toHaveBeenCalled();
  expect(host.start).not.toHaveBeenCalled();
});

it('does not stop a running app if the signing identity has changed', async () => {
  const { target, staged, active, host, version } = fixture();
  host.verify.mockImplementation(() => { throw new Error('identity changed'); });
  await expect(installUpdate({ target, staged, active }, host)).rejects.toThrow('identity changed');
  expect(host.stop).not.toHaveBeenCalled();
  expect(version(target)).toBe('previous');
});

it('does not move a still-running app when graceful shutdown times out', async () => {
  const { target, staged, active, host, version } = fixture();
  host.stop.mockRejectedValueOnce(new Error('timeout'));
  await expect(installUpdate({ target, staged, active }, host)).rejects.toThrow('timeout');
  expect(host.start).not.toHaveBeenCalled();
  expect(version(target)).toBe('previous');
});

it('undoes a failed rename and starts the original', async () => {
  const { target, staged, active, host, version } = fixture();
  rmSync(staged, { recursive: true });
  await expect(installUpdate({ target, staged, active }, host)).rejects.toThrow('已恢复');
  expect(version(target)).toBe('previous');
  expect(host.start).toHaveBeenCalledWith(active.path, active.locks, false);
});

it.each([false, true])('restores the original after readiness failure (preview %s)', async (preview) => {
  const { target, staged, active, host, version } = fixture();
  if (preview) active.path = '/test-results/Cortana.app';
  const failed = { path: target, pid: 24, backend: 25 };
  host.current.mockReturnValue(failed);
  host.start.mockRejectedValueOnce(new Error('not ready'));
  await expect(installUpdate({ target, staged, active }, host)).rejects.toThrow('已恢复');
  expect(host.stop.mock.calls).toEqual([[active], [failed]]);
  expect(host.start.mock.calls).toEqual([[target, active.locks, true], [active.path, active.locks, false]]);
  expect(version(staged)).toBe('next');
  expect(version(target)).toBe('previous');
});

it('keeps the backup and reports recovery failure if the new process cannot exit', async () => {
  const { target, staged, active, host, version } = fixture();
  host.start.mockRejectedValueOnce(new Error('not ready'));
  host.current.mockReturnValue({ path: target, pid: 24, backend: 25 });
  host.stop.mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error('timeout'));
  await expect(installUpdate({ target, staged, active }, host)).rejects.toThrow('自动恢复失败');
  expect(version(target)).toBe('next');
  expect(existsSync(join(dirname(staged), 'Cortana.previous'))).toBe(true);
});
