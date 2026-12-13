import { afterEach, expect, it, vi } from 'vitest';
import { batchUpdates } from '../src/main/updates';
import type { DesktopUpdate } from '../src/shared/desktop';
import { initialConversation, visibleHistory } from '../src/renderer/conversation';

afterEach(() => vi.useRealTimers());

it('preserves concurrent stream order and flushes deltas before a reset, interruption or navigation', () => {
  vi.useFakeTimers();
  const batches: DesktopUpdate[][] = [];
  const emit = batchUpdates((batch) => batches.push(batch));
  const input: DesktopUpdate[] = [
    { type: 'event', generation: 1, sequence: 1, event: { event: 'text', turn: 'a', step: 1, delta: '甲' } },
    { type: 'event', generation: 1, sequence: 2, event: { event: 'reasoning', turn: 'b', step: 2, delta: '乙' } },
    { type: 'event', generation: 1, sequence: 3, event: { event: 'text', turn: 'a', step: 1, delta: '丙' } },
    { type: 'event', generation: 1, sequence: 4, event: { event: 'step_reset', turn: 'a', step: 1 } },
    { type: 'event', generation: 1, sequence: 5, event: { event: 'text', turn: 'b', step: 2, delta: '丁' } },
    { type: 'event', generation: 1, sequence: 6,
      event: { event: 'turn_finished', turn: 'b', cancelled: true, error: null, text: null } },
    { type: 'navigate', key: 'turn:b' },
  ];
  input.slice(0, 3).forEach(emit);
  expect(batches).toHaveLength(0);
  vi.advanceTimersByTime(16);
  expect(batches).toEqual([input.slice(0, 3)]);
  input.slice(3).forEach(emit);
  expect(batches.flat()).toEqual(input);
  vi.runAllTimers();
  expect(batches.flat()).toEqual(input);
});

it('bounds a burst even if the timer has not run', () => {
  vi.useFakeTimers();
  const batches: DesktopUpdate[][] = [];
  const emit = batchUpdates((batch) => batches.push(batch));
  const delta = (sequence: number, text = 'a') => emit({
    type: 'event', generation: 1, sequence, event: { event: 'text', turn: 'a', delta: text },
  });
  for (let i = 0; i < 128; i++) delta(i);
  delta(128, 'a'.repeat(65_536));
  delta(129);
  expect(batches.map((batch) => batch.length)).toEqual([128, 1]);
  vi.advanceTimersByTime(16);
  expect(batches.map((batch) => batch.length)).toEqual([128, 1, 1]);
});

it('retains saved rows across streaming updates and still removes a delivered duplicate', () => {
  const history = { more: false, items: [{ id: 5, role: 'owner' as const, text: '保留', at: 12 }] };
  const turn = { type: 'turn' as const, key: 'turn:x', id: 'x', text: '回答', at: 14, steps: [], state: 'running' as const };
  expect(visibleHistory(history, initialConversation.items)).toBe(history.items);
  expect(visibleHistory(history, [{ ...turn, historyId: 6 }])).toBe(history.items);
  expect(visibleHistory(history, [{ type: 'owner', key: 'owner:x', id: 'x', at: 12, text: '保留',
    historyId: 5, state: 'started' }])).toHaveLength(0);
});
