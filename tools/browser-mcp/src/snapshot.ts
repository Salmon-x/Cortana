import type { Locator } from 'playwright-core';
import type { TabEntry } from './tabState.js';

type Reference = { target?: string, ref?: string };

export function reference({ target, ref }: Reference): string | undefined {
  if (target !== undefined && ref !== undefined && target !== ref)
    throw new Error('target and ref must match when both are provided.');
  const id = target ?? ref;
  if (id !== undefined && !/^[a-zA-Z0-9_-]+$/.test(id))
    throw new Error('Expected an element reference from browser_snapshot.');
  return id;
}

export function locator(tab: TabEntry, args: Reference): Locator {
  const id = reference(args);
  if (!id) throw new Error('Provide target or ref from browser_snapshot.');
  return tab.page.getByRef(id);
}

export async function snapshot(tab: TabEntry, signal: AbortSignal, args: Reference & { depth?: number } = {}) {
  const id = reference(args);
  const source = id ? tab.page.getByRef(id) : tab.page;
  const yaml = await source.ariaSnapshot({ mode: 'ai', depth: args.depth, signal });
  return { rev: ++tab.snapshotRev, yaml };
}
