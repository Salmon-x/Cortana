import type { StepToolTrace } from '../../shared/protocol.js';

export type RecallState = 'running' | 'found' | 'empty' | 'error' | 'interrupted' | 'done';

export interface RecallInfo {
  state: RecallState;
  label: string;
  hint?: string;
  procedural: boolean;
  transcript: boolean;
}

type RecallKind = 'memory_search' | 'memory' | 'transcript_search' | 'transcript_read';

function parsedArguments(tool: StepToolTrace): Record<string, unknown> | undefined {
  if (tool.arguments === undefined || !tool.arguments.trim()) return undefined;
  try {
    const value: unknown = JSON.parse(tool.arguments);
    return value && typeof value === 'object' && !Array.isArray(value)
      ? value as Record<string, unknown> : undefined;
  } catch {
    return undefined;
  }
}

export function recallKind(tool: StepToolTrace): RecallKind | undefined {
  if (tool.name === 'memory_search' || tool.name === 'transcript_search' || tool.name === 'transcript_read') {
    return tool.name;
  }
  if (tool.name !== 'memory') return undefined;
  const args = parsedArguments(tool);
  return args?.command === undefined || args.command === 'view' ? 'memory' : undefined;
}

export function isRecallTool(tool: StepToolTrace): boolean {
  return recallKind(tool) !== undefined;
}

function emptyOutput(kind: RecallKind, output: string): boolean {
  const text = output.trim();
  if (!text) return true;
  if (kind === 'memory_search') return text === 'No matching memory notes.';
  if (kind === 'transcript_search') return text === 'No matching transcript entries.';
  if (kind === 'transcript_read') return text === 'No transcript entries in range.';
  return text === '/memories' || text.endsWith('does not exist yet.') || text.endsWith('is empty.');
}

function proceduralPath(tool: StepToolTrace, output: string) {
  if (output.includes('/memories/procedures/')) return true;
  const args = parsedArguments(tool);
  return typeof args?.path === 'string' && (
    args.path === '/memories/procedures' || args.path.startsWith('/memories/procedures/') ||
    args.path === 'procedures' || args.path.startsWith('procedures/')
  );
}

function resultLabel(kind: RecallKind, output: string): string {
  if (kind === 'memory_search') {
    const count = output.split(/\r?\n/).filter((line) => line.startsWith('/memories/')).length;
    return count > 0 ? `命中 ${count} 条记忆` : '已找到记忆';
  }
  if (kind === 'memory') return '已读取记忆';
  return kind === 'transcript_search' ? '已找到记录' : '已读取记录';
}

export function recallInfo(tool: StepToolTrace): RecallInfo | undefined {
  const kind = recallKind(tool);
  if (!kind) return undefined;
  const transcript = kind === 'transcript_search' || kind === 'transcript_read';
  const procedural = proceduralPath(tool, tool.output ?? '');
  if (tool.status === 'error' || tool.is_error) {
    return { state: 'error', label: '回忆失败', procedural, transcript };
  }
  if (tool.status === 'interrupted') {
    return { state: 'interrupted', label: '回忆中断', procedural, transcript };
  }
  if (tool.status === 'running') {
    return { state: 'running', label: '正在回忆', hint: '正在检索相关记忆…', procedural, transcript };
  }
  if (tool.output === undefined) {
    return { state: 'done', label: '已回忆', procedural, transcript };
  }
  if (emptyOutput(kind, tool.output)) {
    return {
      state: 'empty',
      label: transcript ? '未找到记录' : '未找到记忆',
      hint: transcript ? '未检索到匹配的记录。' : '未检索到匹配的记忆内容。',
      procedural,
      transcript,
    };
  }
  return { state: 'found', label: resultLabel(kind, tool.output), procedural, transcript };
}

const recallStatePriority: RecallState[] = ['running', 'found', 'error', 'done', 'empty', 'interrupted'];

export function summarizeRecall(tools: StepToolTrace[]): RecallInfo | undefined {
  const recalls = tools.map(recallInfo).filter((info): info is RecallInfo => info !== undefined);
  if (!recalls.length) return undefined;
  const state = recallStatePriority.find((candidate) => recalls.some((info) => info.state === candidate))!;
  const selected = recalls.find((info) => info.state === state)!;
  return {
    ...selected,
    procedural: recalls.some((info) => info.procedural && info.state === 'found'),
  };
}
