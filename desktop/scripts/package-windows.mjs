import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';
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
if (!existsSync(binary)) throw new Error('未找到后端 ' + binary);
await import('electron');
process.env.CORTANA_PACKAGE_BIN = relative(desktop, binary).replaceAll('\\', '/');
await build({
  targets: Platform.WINDOWS.createTarget(['dir']),
  projectDir: desktop,
  publish: 'never',
  config: { directories: { output: resolve(process.env.CORTANA_PACKAGE_OUT || join(desktop, 'release')) } },
});
