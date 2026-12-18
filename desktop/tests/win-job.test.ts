import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createRequire } from 'node:module';
import { expect, it } from 'vitest';

it.runIf(process.platform === 'win32')('kills a detached orphan only when its Windows job is terminated', async () => {
  const native = createRequire(import.meta.url)('../dist/main/win-job.node');
  const job = native.createJob();
  // Hold the leader until assignment. The detached worker inherits no pipes
  // and never observes the leader's exit or the test harness's stdin.
  const parent = spawn(process.execPath, ['-e', `
    process.stdin.once('data', () => {
      const worker = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'],
        { detached: true, windowsHide: true, stdio: 'ignore' });
      worker.unref();
      process.stdout.write(String(worker.pid), () => process.exit(1));
    });
  `], { windowsHide: true });
  try {
    native.assignPid(job, parent.pid);
    const closed = once(parent, 'close');
    let output = '';
    parent.stdout.on('data', (chunk) => { output += chunk; });
    parent.stdin.end('start');
    expect((await closed)[0]).toBe(1);
    const pid = Number(output);
    expect(Number.isSafeInteger(pid) && pid > 0).toBe(true);
    const alive = () => {
      try { return process.kill(pid, 0); } catch { return false; }
    };
    expect(alive()).toBe(true);
    native.terminateJob(job);
    await expect.poll(alive).toBe(false);
    native.terminateJob(job);
  } finally {
    native.closeJob(job);
    native.closeJob(job);
    if (parent.exitCode === null && parent.signalCode === null) parent.kill();
  }
}, 15_000);
