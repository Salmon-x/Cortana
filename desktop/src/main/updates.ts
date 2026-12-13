import type { DesktopUpdate } from '../shared/desktop.js';

/**
 * Deliver incremental text in short batches so a single render can consume a
 * burst from several turns. Preserve event order, including resets and stops.
 */
export function batchUpdates(deliver: (updates: DesktopUpdate[]) => void) {
  let pending: DesktopUpdate[] = [];
  let length = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const flush = () => {
    if (timer) clearTimeout(timer);
    timer = undefined;
    const batch = pending;
    pending = [];
    length = 0;
    if (batch.length) deliver(batch);
  };
  return (update: DesktopUpdate) => {
    if (update.type !== 'event' || (update.event.event !== 'text' && update.event.event !== 'reasoning')) {
      flush();
      deliver([update]);
      return;
    }
    pending.push(update);
    length += update.event.delta.length;
    if (pending.length >= 128 || length >= 64 * 1024) flush();
    else timer ??= setTimeout(flush, 16);
  };
}
