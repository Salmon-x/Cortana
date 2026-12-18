import { createRequire } from 'node:module';

interface NativeJob {
  createJob(): object;
  assignPid(job: object, pid: number): void;
  terminateJob(job: object): void;
  closeJob(job: object): void;
}

/** One job per backend generation. Its lifetime extends past the leader's exit. */
export function createWindowsJob() {
  const native: NativeJob = createRequire(import.meta.url)('../../dist/main/win-job.node');
  const job = native.createJob();
  return {
    assign: (pid: number) => native.assignPid(job, pid),
    terminate: () => native.terminateJob(job),
    close: () => native.closeJob(job),
  };
}
