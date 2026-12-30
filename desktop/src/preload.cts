import type { DesktopBridge, DesktopUpdate } from './shared/desktop.js';

const { contextBridge, ipcRenderer, webUtils }: typeof import('electron') = require('electron');
if (!process.sandboxed || !process.contextIsolated) {
  throw new Error('Cortana’s preload requires a sandboxed, isolated context.');
}
const api: DesktopBridge = {
  snapshot: () => ipcRenderer.invoke('desktop:snapshot'),
  subscribe(listener) {
    const handler = (_event: Electron.IpcRendererEvent, updates: DesktopUpdate[]) => {
      for (const update of updates) listener(update);
    };
    ipcRenderer.on('desktop:update', handler);
    return () => ipcRenderer.removeListener('desktop:update', handler);
  },
  request: (method, ...[params]) => ipcRenderer.invoke('desktop:request', method, params),
  restart: () => ipcRenderer.invoke('desktop:restart'),
  configuration: (request) => ipcRenderer.invoke('desktop:configuration', request),
  pickDirectory: () => ipcRenderer.invoke('desktop:pick-directory'),
  logs: () => ipcRenderer.invoke('desktop:logs'),
  preferences: (patch) => ipcRenderer.invoke('desktop:preferences', patch),
  macPermissions: () => ipcRenderer.invoke('desktop:mac-permissions'),
  dragPermissionApp: () => ipcRenderer.invoke('desktop:drag-permission-app'),
  permissionAction: (action) => ipcRenderer.invoke('desktop:permission-action', action),
  mcpCatalog: () => ipcRenderer.invoke('desktop:mcp-catalog'),
  memoryList: (query) => ipcRenderer.invoke('desktop:memory-list', query),
  memoryRead: (path) => ipcRenderer.invoke('desktop:memory-read', path),
  pathForFile: (file) => webUtils.getPathForFile(file),
  pickFiles: () => ipcRenderer.invoke('desktop:pick-files'),
  inspectFiles: (paths) => ipcRenderer.invoke('desktop:inspect-files', paths),
  attachmentPreview: (path) => ipcRenderer.invoke('desktop:attachment-preview', path),
  revealAttachment: (path) => ipcRenderer.invoke('desktop:reveal-attachment', path),
  previewFile: (target, basePath) => ipcRenderer.invoke('desktop:preview-file', target, basePath),
  closeFilePreview: (token) => ipcRenderer.invoke('desktop:close-file-preview', token),
  openLocalFile: (path) => ipcRenderer.invoke('desktop:open-local-file', path),
  revealLocalFile: (path) => ipcRenderer.invoke('desktop:reveal-local-file', path),
  reveal: (item) => ipcRenderer.invoke('desktop:reveal', item),
  openConfig: () => ipcRenderer.invoke('desktop:open-config'),
  openExternal: (url) => ipcRenderer.invoke('desktop:open-external', url),
  copy: (text) => ipcRenderer.invoke('desktop:copy', text),
};
contextBridge.exposeInMainWorld('cortana', api);
