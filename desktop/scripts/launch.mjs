import { spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const desktop = fileURLToPath(new URL('../', import.meta.url));
const repo = fileURLToPath(new URL('../../', import.meta.url));

function run(command, args, options) {
  const result = spawnSync(command, args, { stdio: 'inherit', ...options });
  if (result.error) {
    console.error(result.error.message);
    process.exit(1);
  }
  if (result.status !== 0) process.exit(result.status ?? 1);
}

run('cargo', ['build', '--release', '-p', 'cortana'], {
  cwd: repo, env: { ...process.env, CARGO_TARGET_DIR: join(repo, 'target/desktop') },
});
if (process.platform === 'win32') {
  if (process.env.npm_execpath) run(process.execPath, [process.env.npm_execpath, 'run', 'build'], { cwd: desktop });
  else run('npm.cmd', ['run', 'build'], { cwd: desktop, shell: true });
} else {
  run('npm', ['run', 'build'], { cwd: desktop });
}
const { default: electron } = await import('electron');
run(electron, [desktop], { cwd: desktop });
