/// <reference lib="dom" />

// This panel has no desktop bridge. It can only drag the host app and close itself.
const { ipcRenderer }: typeof import('electron') = require('electron');
ipcRenderer.once('permission:icon', (_event, icon: string, name: string) => {
  const image = document.querySelector('img')!;
  image.src = icon;
  image.alt = name;
  document.querySelector('strong')!.textContent = name;
  image.addEventListener('dragstart', (event) => {
    event.preventDefault();
    void ipcRenderer.invoke('permission:drag').catch(() => {
      document.querySelector('small')!.textContent = '请从访达拖入';
    });
  });
});
window.addEventListener('DOMContentLoaded', () => {
  document.querySelector('button')!.addEventListener('click', () => window.close());
});
