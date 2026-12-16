import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmdirSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { readDesignatedRequirement, verifySignedBundle } from './signing.mjs';

const main = 'Contents/MacOS/Cortana';
const backend = 'Contents/Resources/bin/cortana';
const lockNames = ['desktop', 'telegram', 'lark'];

function processes() {
  const output = execFileSync('/bin/ps', ['-axww', '-o', 'pid=,ppid=,comm='], { encoding: 'utf8', maxBuffer: 8 << 20 });
  return output.split('\n').flatMap((line) => {
    const row = /^\s*(\d+)\s+(\d+)\s+(.+)$/.exec(line);
    return row ? [{ pid: Number(row[1]), parent: Number(row[2]), path: row[3] }] : [];
  });
}

function locks(pid) {
  const files = execFileSync('/usr/sbin/lsof', ['-nP', '-a', '-p', String(pid), '-Fn'], { encoding: 'utf8' }).split('\n');
  return lockNames.filter((name) => files.includes('n' + join(homedir(), '.cortana', name + '.lock')));
}

/** Match exact executables and parentage, never processes by name alone. */
export function runningApp(path, rows) {
  const owners = rows.filter((p) => p.path === join(path, main));
  if (owners.length > 1) throw new Error('同一路径存在多个 Cortana 进程，无法安全切换。');
  const owner = owners[0];
  if (!owner) return;
  const child = rows.find((p) => p.parent === owner.pid && p.path === join(path, backend));
  return { path, pid: owner.pid, backend: child?.pid };
}

function currentApp(target, desktop) {
  const rows = processes();
  // A manually opened preview can own the real conversation. Isolated test
  // instances use a different data directory and must be left alone.
  for (const row of rows.filter((p) => p.path.endsWith('/Cortana.app/' + main))) {
    const path = row.path.slice(0, -main.length - 1);
    if (path !== target && !path.startsWith(join(desktop, 'test-results') + '/')) continue;
    const active = runningApp(path, rows);
    const held = active.backend ? locks(active.backend) : [];
    if (held.includes('desktop')) {
      if (path !== target && runningApp(target, rows)) throw new Error('正式版也在运行，无法接管预览版。');
      return { ...active, locks: held };
    }
    if (path === target) throw new Error('运行中的正式版未持有默认桌面锁，已取消替换。');
  }
}

function verify(path, staged) {
  verifySignedBundle(path, { allowAdhoc: false });
  for (const file of ['', backend]) {
    const requirement = readDesignatedRequirement(join(path, file));
    if (requirement !== readDesignatedRequirement(join(staged, file))) {
      throw new Error('新版签名身份与已安装版本不同，已取消替换。');
    }
    execFileSync('/usr/bin/codesign', ['--verify', '--strict', '-R=' + requirement, join(staged, file)]);
  }
}

async function stop(active) {
  const matches = (p) => (p.pid === active.pid && p.path === join(active.path, main)) ||
    (p.pid === active.backend && p.path === join(active.path, backend));
  const rows = processes();
  if (runningApp(active.path, rows)?.pid !== active.pid) throw new Error('进程已变化，已取消替换。');
  process.kill(active.pid, 'SIGTERM');
  for (let i = 0; i < 140; i++) {
    await delay(250);
    const next = processes();
    if (!next.some(matches) && !runningApp(active.path, next)) return;
  }
  throw new Error('等待 Cortana 正常退出超时，未覆盖应用。');
}

async function start(path, required, checkReady) {
  const id = randomBytes(16).toString('hex');
  const marker = join(dirname(path), '.ready-' + id);
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (/^(ELECTRON_|CORTANA_DESKTOP_|CORTANA_CONFIG$|CORTANA_BIN$|NODE_OPTIONS$)/.test(key)) delete env[key];
  }
  try {
    execFileSync('/usr/bin/open', ['-n', '-g', ...(checkReady ? ['--env', 'CORTANA_DESKTOP_UPDATE=' + id] : []), path], { env });
    let previous;
    for (let i = 0; i < 60; i++) {
      await delay(500);
      const instance = runningApp(path, processes());
      if (!instance?.backend) continue;
      const pair = instance.pid + ' ' + instance.backend;
      if (checkReady && (!existsSync(marker) || readFileSync(marker, 'utf8') !== pair)) continue;
      if (previous !== pair) { previous = pair; continue; }
      const held = locks(instance.backend);
      if (required.every((name) => held.includes(name))) {
        console.log('启动验证通过，应用和后端 PID ' + pair + '，已持有 ' + held.join('、') + ' 锁。');
        return;
      }
    }
    throw new Error('新版应用、界面、后端或通道未能及时就绪。');
  } finally {
    if (checkReady) rmSync(marker, { force: true });
  }
}

const runtime = {
  verify, stop, start,
  current: (path) => runningApp(path, processes()),
};

/** Install an already verified build. Keep both bundles if recovery is needed. */
export async function installUpdate({ staged, target, active }, host = runtime) {
  const backup = join(dirname(staged), 'Cortana.previous');
  const hadTarget = existsSync(target);
  if (hadTarget) host.verify(target, staged);
  if (active && active.path !== target) host.verify(active.path, staged);
  if (active) await host.stop(active);
  let saved = false;
  let installed = false;
  try {
    if (hadTarget) {
      renameSync(target, backup);
      saved = true;
      console.log('上一版已备份到 ' + backup);
    }
    renameSync(staged, target);
    installed = true;
    if (active) await host.start(target, active.locks, true);
  } catch (error) {
    try {
      if (installed) {
        const failed = host.current(target);
        if (failed) await host.stop(failed);
        renameSync(target, staged);
      }
      if (saved) renameSync(backup, target);
      if (active) await host.start(active.path, active.locks, false);
    } catch (recovery) {
      throw new Error(`更新失败（${error.message}），自动恢复失败（${recovery.message}）。请检查 ${dirname(staged)}`);
    }
    throw new Error('已恢复更新前的版本。' + error.message);
  }
}

/** Default local packaging updates the canonical bundle. Custom outputs stay isolated. */
export async function updateLocalApp(desktop) {
  if (process.platform !== 'darwin') throw new Error('Cortana 桌面应用需要在 macOS 上打包。');
  const platform = process.arch === 'x64' ? 'mac' : 'mac-' + process.arch;
  const release = join(desktop, 'release');
  const target = join(release, platform, 'Cortana.app');
  mkdirSync(dirname(target), { recursive: true });
  const lock = join(release, '.updating');
  mkdirSync(lock);
  try {
    const work = mkdtempSync(join(release, '.update-'));
    const staged = join(work, platform, 'Cortana.app');
    if (!process.env.CORTANA_BIN) {
      execFileSync('cargo', ['build', '--release', '--locked', '--target-dir', 'target/desktop', '-p', 'cortana'],
        { cwd: dirname(desktop), stdio: 'inherit' });
    }
    execFileSync(process.execPath, [join(desktop, 'scripts/package.mjs')], {
      cwd: desktop, stdio: 'inherit', env: { ...process.env, CORTANA_PACKAGE_OUT: work },
    });
    verifySignedBundle(staged, { allowAdhoc: false });
    const active = currentApp(target, desktop);
    if (active) console.log('正在更新 ' + active.path + '，PID ' + active.pid);
    await installUpdate({ staged, target, active });
    console.log('已安装 ' + target);
  } finally {
    rmdirSync(lock);
  }
}
