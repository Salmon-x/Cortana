import { spawnSync } from 'node:child_process';
import { existsSync, rmSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Use the headers bundled with Node and Xcode. No Electron ABI rebuild is needed
// for a Node-API module. SDKs without NSGlassEffectView use sidebar vibrancy.
const desktop = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(desktop, 'dist/main/glass.node');
rmSync(output, { force: true });
if (process.platform === 'win32') await import('./build-win-job.mjs');
if (process.platform === 'darwin') {
  // Electron can return a generic document icon for .app and cannot decode
  // every ICNS representation. Prepare a Retina drag image from the app icon.
  const icon = spawnSync('/usr/bin/sips', [
    '-s', 'format', 'png', '-Z', '128', 'build/icon.icns', '--out', 'dist/main/permission-icon.png',
  ], { cwd: desktop });
  if (icon.status !== 0) throw new Error('无法生成 Cortana 拖动图标。');
  const include = resolve(dirname(process.execPath), '../include/node');
  const sdk = spawnSync('xcrun', ['--sdk', 'macosx', '--show-sdk-path'], { encoding: 'utf8' });
  if (sdk.status !== 0 || !existsSync(resolve(include, 'node_api.h')) ||
      !existsSync(resolve(sdk.stdout.trim(), 'System/Library/Frameworks/AppKit.framework/Headers/NSGlassEffectView.h'))) {
    console.warn('未找到 macOS 26+ SDK 或 Node 头文件，窗口将使用系统侧栏材质。');
  } else {
    const build = spawnSync('xcrun', [
      '--sdk', 'macosx', 'clang', '-arch', process.arch === 'x64' ? 'x86_64' : process.arch,
      '-mmacosx-version-min=12.0', '-fobjc-arc', '-I', include, '-bundle', '-undefined', 'dynamic_lookup',
      '-framework', 'AppKit', 'src/main/glass.m', '-o', output,
    ], { cwd: desktop, stdio: 'inherit' });
    if (build.error) throw build.error;
    if (build.status !== 0) process.exit(build.status ?? 1);
  }
}
