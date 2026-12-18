// No Node environment is exposed to the sandboxed renderer.
export const isWindows = typeof process !== 'undefined' ? process.platform === 'win32'
  : typeof navigator !== 'undefined' && /\bWindows\b/i.test(navigator.userAgent);
export const shortcut = (key: string) => (isWindows ? 'Ctrl+' : '⌘') + key;
export const ariaShortcut = (key: string) => (isWindows ? 'Control+' : 'Meta+') + key;
export const revealLabel = isWindows ? '在文件夹中显示' : '在访达中显示';
export const commandKey = (event: KeyboardEvent) => isWindows
  ? event.ctrlKey && !event.metaKey
  : event.metaKey && !event.ctrlKey;

/** Cortana persists a fixed offset. Do not silently change it after setup. */
export function localOffset(now = new Date()) {
  const offset = -now.getTimezoneOffset();
  const digits = (value: number) => String(value).padStart(2, '0');
  return (offset < 0 ? '-' : '+') + digits(Math.floor(Math.abs(offset) / 60)) + ':' + digits(Math.abs(offset) % 60);
}
