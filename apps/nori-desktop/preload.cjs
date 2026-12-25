const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('noriDesktop', {
  window: {
    minimize: () => ipcRenderer.invoke('nori-window:minimize'),
    toggleMaximize: () => ipcRenderer.invoke('nori-window:toggle-maximize'),
    close: () => ipcRenderer.invoke('nori-window:close'),
  },
  dialog: {
    open: options => ipcRenderer.invoke('nori-dialog:open', options),
  },
});

window.addEventListener('DOMContentLoaded', () => {
  const style = document.createElement('style');
  style.textContent = '[data-drag-region] { -webkit-app-region: drag; } button, input, select, a, textarea { -webkit-app-region: no-drag; }';
  document.head.appendChild(style);
});
