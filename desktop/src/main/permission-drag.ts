import { app, BrowserWindow, nativeImage, screen, type NativeImage, type WebContents } from 'electron';
import { readFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { appPath } from './permissions.js';

let icon: NativeImage | undefined;
let panel: BrowserWindow | undefined;

/** Load before dragstart. The native session needs the image during the gesture. */
export async function permissionIcon(): Promise<string | undefined> {
  if (!appPath.endsWith('.app')) return;
  if (!icon) {
    try {
      icon = app.isPackaged
        ? nativeImage.createFromBuffer(readFileSync(new URL('./permission-icon.png', import.meta.url)), { scaleFactor: 2 })
        : await app.getFileIcon(appPath);
    } catch { return; }
  }
  return icon.isEmpty() ? undefined : icon.toDataURL({ scaleFactor: 2 });
}

/** Only the running .app can leave either window. No renderer-supplied path or URL. */
export function dragPermissionApp(contents: WebContents) {
  if (!icon || icon.isEmpty() || !appPath.endsWith('.app')) throw new Error('无法拖动应用。');
  contents.startDrag({ file: appPath, icon });
}

/** Keep the drag source reachable while System Settings covers the main window. */
export function showPermissionPanel(owner: BrowserWindow, dist: string) {
  if (!icon || icon.isEmpty()) return;
  panel?.destroy();
  const { workArea } = screen.getDisplayMatching(owner.getBounds());
  const helper = new BrowserWindow({
    x: workArea.x + 18, y: workArea.y + Math.round((workArea.height - 142) / 2),
    width: 148, height: 142, type: 'panel', show: false, frame: false,
    alwaysOnTop: true, skipTaskbar: true, resizable: false, fullscreenable: false,
    focusable: false, acceptFirstMouse: true, vibrancy: 'popover', transparent: true,
    webPreferences: {
      preload: join(dist, 'permission-drag.cjs'), sandbox: true, contextIsolation: true,
      nodeIntegration: false, webviewTag: false, focusOnNavigation: false,
    },
  });
  panel = helper;
  const close = () => { if (!helper.isDestroyed()) helper.destroy(); };
  owner.once('focus', close).once('hide', close).once('closed', close).once('minimize', close);
  helper.once('closed', () => {
    if (panel === helper) panel = undefined;
    owner.off('focus', close).off('hide', close).off('closed', close).off('minimize', close);
  });
  const contents = helper.webContents;
  contents.setWindowOpenHandler(() => ({ action: 'deny' }));
  contents.on('will-navigate', (event) => event.preventDefault());
  contents.ipc.handle('permission:drag', (event) => {
    if (event.senderFrame !== contents.mainFrame) throw new Error('无效的拖动请求。');
    dragPermissionApp(contents);
  });
  void helper.loadFile(join(dist, 'renderer/permission-drag.html')).then(() => {
    if (helper.isDestroyed() || !icon) return;
    contents.send('permission:icon', icon.toDataURL({ scaleFactor: 2 }), basename(appPath, '.app'));
    helper.showInactive();
  }).catch(close);
}
