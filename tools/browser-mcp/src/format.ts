import type { TabEntry } from './tabState.js';
import type { snapshot } from './snapshot.js';

export function line(value: string) {
  return value.replace(/[\r\n\u2028\u2029]+/g, ' ');
}

// Keep untrusted page text from introducing sections into Cortana's report.
export function fenced(value: string, language = '') {
  let fence = '```';
  for (const [ticks] of value.matchAll(/`{3,}/g))
    if (ticks.length >= fence.length) fence = ticks + '`';
  return `${fence}${language}\n${value}\n${fence}`;
}

export function openTabs(tabs: TabEntry[]) {
  const rows = tabs.map(tab => {
    const title = line(tab.lastTitle).replace(/[\\[\]]/g, '\\$&');
    const opener = tab.openerTabId ? ` [opener: ${tab.openerTabId}]` : '';
    const crashed = tab.crashed ? ' [crashed]' : '';
    return `- ${tab.tabId}: [${title}](${line(tab.page.url())})${opener}${crashed}`;
  });
  return '### Open tabs\n' + (rows.join('\n') || 'No open tabs.');
}

export function modalState(tab: TabEntry) {
  const states = tab.modalStates.map(state => {
    if (state.type === 'fileChooser') return '- [File chooser] (handle with browser_file_upload)';
    const { dialog } = state;
    return `- [JavaScript ${dialog.type()}]: ${line(dialog.message())} (handle with browser_handle_dialog)`;
  });
  return states.length ? '### Modal state\n' + states.join('\n') : '';
}

export function pageReport(tab: TabEntry, tabs: TabEntry[], snap?: Awaited<ReturnType<typeof snapshot>>) {
  const errors = tab.pageErrors.length + tab.consoleMessages.filter(m => m.type === 'error').length;
  const warnings = tab.consoleMessages.filter(m => m.type === 'warning').length;
  const page = [
    '### Page',
    `- Tab ID: ${tab.tabId}`,
    `- Page URL: ${line(tab.page.url())}`,
    `- Page Title: ${line(tab.lastTitle)}`,
    `- Console: ${errors} errors, ${warnings} warnings`,
  ].join('\n');
  return [
    page,
    modalState(tab),
    snap && !tab.dialog && `### Snapshot r${snap.rev}\n${fenced(snap.yaml, 'yaml')}`,
    openTabs(tabs),
  ].filter(Boolean).join('\n\n');
}
