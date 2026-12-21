// @vitest-environment jsdom

import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { StepToolTrace, TurnTrace } from '../src/shared/protocol';
import { isRecallTool, recallInfo } from '../src/renderer/screens/recall';
import { TurnProgress } from '../src/renderer/screens/progress';

const at = 1_700_000_000_000;

function tool(name: string, changes: Partial<StepToolTrace> = {}): StepToolTrace {
  return { call_id: name, name, status: 'done', ...changes };
}

function trace(tools: StepToolTrace[], status: TurnTrace['status'] = 'ok'): TurnTrace {
  return { status, steps: [{ step: 1, status: status === 'running' ? 'running' : 'done', tools, started_at: at }] };
}

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  container = document.body.appendChild(document.createElement('div'));
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

async function render(traceValue: TurnTrace, defaultOpen = true) {
  await act(async () => root.render(createElement(TurnProgress, {
    trace: traceValue, timezone: '+00:00', defaultOpen, ariaLabel: '回忆测试',
  })));
  return container.querySelector('.progress')!;
}

describe('recall classification', () => {
  it('keeps memory writes and unrelated tools out of recall UI', () => {
    expect(isRecallTool(tool('memory_search'))).toBe(true);
    expect(isRecallTool(tool('transcript_search'))).toBe(true);
    expect(isRecallTool(tool('transcript_read'))).toBe(true);
    expect(isRecallTool(tool('memory', { arguments: '{"command":"view","path":"procedures/deploy.md"}' }))).toBe(true);
    expect(isRecallTool(tool('memory', { arguments: undefined }))).toBe(true);
    expect(isRecallTool(tool('memory', { arguments: '{bad history}' }))).toBe(true);
    for (const command of ['insert', 'str_replace', 'create', 'delete', 'rename']) {
      expect(isRecallTool(tool('memory', { arguments: JSON.stringify({ command, path: 'SHORT-TERM.md' }) }))).toBe(false);
    }
    for (const name of ['shell', 'lookup', 'backup_status', 'claude_code', 'lark_search', 'mcp_call', 'memory_learn']) {
      expect(isRecallTool(tool(name))).toBe(false);
    }
  });

  it('covers recall result states and procedural detection', () => {
    expect(recallInfo(tool('memory_search', { status: 'running' }))).toMatchObject({
      state: 'running', label: '正在回忆', hint: '正在检索相关记忆…',
    });
    expect(recallInfo(tool('memory_search', {
      output: '/memories/procedures/deploy.md\n  4\tSteps: deploy\n/memories/tools/deploy.md',
    }))).toMatchObject({ state: 'found', label: '命中 2 条记忆', procedural: true });
    expect(recallInfo(tool('memory_search', { output: '找到一份备份笔记' }))).toMatchObject({
      state: 'found', label: '已找到记忆',
    });
    expect(recallInfo(tool('memory_search', { output: 'No matching memory notes.' }))).toMatchObject({
      state: 'empty', label: '未找到记忆',
    });
    expect(recallInfo(tool('memory', { arguments: '{"command":"view","path":"/memories"}', output: '/memories' }))).toMatchObject({
      state: 'empty', label: '未找到记忆',
    });
    expect(recallInfo(tool('memory', {
      arguments: '{"command":"view","path":"procedures/deploy.md"}', output: '1\tTrigger: release',
    }))).toMatchObject({ state: 'found', label: '已读取记忆', procedural: true });
    expect(recallInfo(tool('transcript_search', { output: 'No matching transcript entries.' }))).toMatchObject({
      state: 'empty', label: '未找到记录',
    });
    expect(recallInfo(tool('transcript_read', { output: 'No transcript entries in range.' }))).toMatchObject({
      state: 'empty', label: '未找到记录',
    });
    expect(recallInfo(tool('transcript_read', { output: '' }))).toMatchObject({ state: 'empty' });
    expect(recallInfo(tool('memory_search', { status: 'error', is_error: true }))).toMatchObject({
      state: 'error', label: '回忆失败',
    });
    expect(recallInfo(tool('memory_search', { status: 'interrupted' }))).toMatchObject({
      state: 'interrupted', label: '回忆中断',
    });
    expect(recallInfo(tool('memory_search', { output: undefined }))).toMatchObject({
      state: 'done', label: '已回忆',
    });
  });
});

describe('recall progress UI', () => {
  it('renders running recall with its live kind and waiting text', async () => {
    const progress = await render(trace([tool('memory_search', { status: 'running' })], 'running'), false);
    expect(progress.querySelector('.progress-live-tool')?.getAttribute('data-kind')).toBe('memory');
    expect(progress.querySelector('.progress-live-recall')).not.toBeNull();
    expect(progress.querySelector('.progress-live-tool')?.getAttribute('data-recall-state')).toBe('running');
    expect(progress.querySelector('.recall-badge')?.textContent).toBe('回忆');
    expect(progress.textContent).toContain('正在检索相关记忆…');
    expect(progress.querySelector('.progress-recall-badge')?.textContent).toContain('回忆中');
  });

  it('renders found, empty, error, interrupted and legacy states distinctly', async () => {
    for (const [state, expected] of [
      ['found', '已回忆 · 程序性记忆'], ['empty', '未找到记忆'], ['error', '回忆失败'],
      ['interrupted', '回忆中断'], ['done', '已回忆'],
    ] as const) {
      const changes: Partial<StepToolTrace> = state === 'found'
        ? { output: '/memories/procedures/deploy.md' }
        : state === 'empty' ? { output: 'No matching memory notes.' }
        : state === 'error' ? { status: 'error', is_error: true }
        : state === 'interrupted' ? { status: 'interrupted' }
        : { output: undefined };
      const progress = await render(trace([tool('memory_search', changes)]));
      expect(progress.querySelector('.progress-recall-badge')?.textContent).toContain(expected);
      expect(progress.querySelector('.step-tool')?.getAttribute('data-kind')).toBe('memory');
      expect(progress.querySelector('.step-tool')?.getAttribute('data-recall-state')).toBe(state);
    }
  });

  it('uses the same memory kind for memory view and transcript recall tools', async () => {
    for (const recallTool of [
      tool('memory', { arguments: '{"command":"view","path":"MEMORY.md"}', output: '1\tIndex' }),
      tool('transcript_search', { output: 'desktop#1' }),
      tool('transcript_read', { output: '1\tA record' }),
    ]) {
      const progress = await render(trace([recallTool]));
      expect(progress.querySelector('.step-tool')?.getAttribute('data-kind')).toBe('memory');
      expect(progress.querySelector('.progress-recall-badge')).not.toBeNull();
    }
  });

  it('keeps ordinary tools and memory writes as ordinary calls and supports mixed steps', async () => {
    const progress = await render(trace([
      tool('memory', { arguments: '{"command":"insert","path":"SHORT-TERM.md"}' }),
      tool('shell', { arguments: '{"command":"echo ok"}' }),
      tool('memory_search', { output: '/memories/procedures/deploy.md' }),
      tool('lookup', { arguments: '{"query":"backup"}' }),
      tool('backup_status', { arguments: '{"date":"today"}' }),
    ]));
    expect(progress.querySelector('.progress-recall-badge')).not.toBeNull();
    expect(progress.querySelectorAll('.step-tool[data-kind="tool"]')).toHaveLength(4);
    expect(progress.querySelectorAll('.step-tool[data-kind="memory"]')).toHaveLength(1);
    expect(progress.querySelector('.step-tool[data-kind="tool"] .step-tool-kind')).toBeNull();
    expect(progress.querySelector('.step-title')?.textContent).toBe('工具调用');
    expect(progress.querySelector('.step-chip[data-kind="memory"]')).not.toBeNull();
  });
});
