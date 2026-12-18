import { execFileSync } from 'node:child_process';
import { statSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build, Platform } from 'electron-builder';

if (process.platform !== 'win32') throw new Error('请在 Windows 上构建。');
const desktop = fileURLToPath(new URL('../', import.meta.url));
const root = resolve(desktop, '..');
const binary = resolve(process.env.CORTANA_BIN || join(root, 'target/desktop/release/cortana.exe'));
if (!process.env.CORTANA_BIN) {
  execFileSync('cargo', ['build', '--locked', '--release', '-p', 'cortana'], {
    cwd: root, stdio: 'inherit', env: { ...process.env, CARGO_TARGET_DIR: join(root, 'target/desktop') },
  });
}
function requireFile(path) {
  if (!statSync(path, { throwIfNoEntry: false })?.isFile()) throw new Error('缺少所需文件或路径不是普通文件 ' + path);
}
requireFile(binary);
await import('electron');
const output = resolve(process.env.CORTANA_PACKAGE_OUT || join(desktop, 'release'));
await build({
  targets: Platform.WINDOWS.createTarget(['dir']),
  projectDir: desktop,
  publish: 'never',
  config: {
    directories: { output },
    win: { extraResources: [{ from: binary, to: 'bin/cortana.exe' }] },
  },
});
const resources = join(output, process.arch === 'arm64' ? 'win-arm64-unpacked' : 'win-unpacked', 'resources');
requireFile(join(resources, 'bin/cortana.exe'));
requireFile(join(resources, 'app.asar.unpacked/dist/main/win-job.node'));
