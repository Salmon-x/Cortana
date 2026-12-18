import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

if (process.platform === 'win32') {
  const arch = { x64: 'amd64', arm64: 'arm64' }[process.arch];
  if (!arch) throw new Error('Unsupported Windows architecture ' + process.arch);
  const desktop = fileURLToPath(new URL('../', import.meta.url));
  const out = join(desktop, 'dist/main/win-job.node');
  mkdirSync(join(desktop, 'dist/main'), { recursive: true });
  rmSync(out, { force: true });
  const cwd = mkdtempSync(join(tmpdir(), 'win-job-'));
  try {
    const flags = ['/nologo', '/std:c11', '/O2', '/MT', '/LD', join(desktop, 'src/main/win-job.c'),
      '/link', '/OUT:' + out, '/IMPLIB:win-job.lib', '/MACHINE:' + process.arch];
    const opts = { cwd, windowsHide: true, stdio: 'inherit' };
    let build = spawnSync('cl.exe', flags, opts);
    if (build.error?.code === 'ENOENT' || build.status !== 0) {
      const vswhere = join(process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)',
        'Microsoft Visual Studio/Installer/vswhere.exe');
      if (!existsSync(vswhere)) throw new Error('win-job.node needs cl.exe or Visual Studio C++ Build Tools with vswhere.exe');
      const install = execFileSync(vswhere, ['-latest', '-products', '*', '-requires',
        'Microsoft.VisualStudio.Component.VC.Tools.' + (arch === 'arm64' ? 'ARM64' : 'x86.x64'),
        '-property', 'installationPath', '-utf8'], { encoding: 'utf8', windowsHide: true }).trim();
      const setup = join(install, 'VC/Auxiliary/Build/vcvarsall.bat');
      if (!install || !existsSync(setup)) throw new Error('win-job.node requires MSVC C++ tools for ' + arch);
      const command = 'call "' + setup + '" ' + arch + ' && cl.exe ' + flags.map((f) => '"' + f + '"').join(' ');
      build = spawnSync(join(process.env.SystemRoot || 'C:\\Windows', 'System32/cmd.exe'), ['/d', '/s', '/c', '"' + command + '"'],
        { ...opts, windowsVerbatimArguments: true, env: { ...process.env, VSCMD_START_DIR: cwd } });
    }
    if (build.error || build.status !== 0 || !existsSync(out)) {
      throw new Error('Cannot compile win-job.node with MSVC', { cause: build.error });
    }
    const native = createRequire(import.meta.url)(out);
    native.closeJob(native.createJob());
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}
