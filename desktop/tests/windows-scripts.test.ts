import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';

const { build, spawnSync } = vi.hoisted(() => ({ build: vi.fn(), spawnSync: vi.fn(() => ({ status: 0 })) }));
vi.mock('electron-builder', () => ({ build, Platform: { WINDOWS: { createTarget: () => ['dir'] } } }));
vi.mock('electron', () => ({ default: 'electron-fixture' }));
vi.mock('node:child_process', async (original) => ({ ...await original<typeof import('node:child_process')>(), spawnSync }));

function windows(env: NodeJS.ProcessEnv) {
  vi.stubGlobal('process', Object.create(process, {
    platform: { value: 'win32' }, arch: { value: 'x64' }, env: { value: env },
  }));
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
  vi.clearAllMocks();
});

it('packages the absolute backend and requires both regular files in the unpacked result', async () => {
  const root = mkdtempSync(join(tmpdir(), 'win-package-'));
  const binary = join(root, 'backend.exe');
  const out = join(root, 'out');
  const resources = join(out, 'win-unpacked/resources');
  const run = () => {
    vi.resetModules();
    return import('../scripts/package-windows.mjs');
  };
  windows({ CORTANA_BIN: binary, CORTANA_PACKAGE_OUT: out });
  try {
    await expect(run()).rejects.toThrow('backend.exe');
    mkdirSync(binary);
    await expect(run()).rejects.toThrow('backend.exe');
    expect(build).not.toHaveBeenCalled();
    rmSync(binary, { recursive: true });
    writeFileSync(binary, 'fixture');
    await expect(run()).rejects.toThrow('cortana.exe');
    expect(build).toHaveBeenCalledWith(expect.objectContaining({
      config: { directories: { output: out }, win: { extraResources: [{ from: binary, to: 'bin/cortana.exe' }] } },
    }));
    mkdirSync(join(resources, 'bin'), { recursive: true });
    writeFileSync(join(resources, 'bin/cortana.exe'), 'fixture');
    await expect(run()).rejects.toThrow('win-job.node');
    const module = join(resources, 'app.asar.unpacked/dist/main/win-job.node');
    mkdirSync(dirname(module), { recursive: true });
    writeFileSync(module, 'fixture');
    await run();
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it('uses the Windows release filename and can launch without npm_execpath', async () => {
  windows({});
  const { releaseBinary } = await import('../e2e/real-fixture.mjs');
  expect(releaseBinary.endsWith('cortana.exe')).toBe(true);
  await import('../scripts/launch.mjs');
  expect(spawnSync).toHaveBeenCalledWith('npm.cmd', ['run', 'build'], expect.objectContaining({ shell: true }));
});
