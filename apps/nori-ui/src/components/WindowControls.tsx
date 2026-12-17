import { useState } from 'react';
import { Minus, Square, X } from 'lucide-react';

/** The desktop window as the page sees it once Tauri has injected its API. */
interface DesktopWindow {
  minimize(): Promise<void>;
  toggleMaximize(): Promise<void>;
  close(): Promise<void>;
}

interface TauriGlobal {
  window?: { getCurrentWindow?: () => DesktopWindow };
}

function desktopWindow(): DesktopWindow | null {
  const tauri = (globalThis as { __TAURI__?: TauriGlobal }).__TAURI__;
  return tauri?.window?.getCurrentWindow?.() ?? null;
}

/**
 * The window's own controls, at the right end of the top bar. The desktop app has no system title
 * bar, so these are how it is minimized, maximized and closed with the mouse. A browser has no
 * window of its own here and shows nothing.
 */
export function WindowControls() {
  const [appWindow] = useState(desktopWindow);
  if (!appWindow) return null;
  return <div className="window-controls">
    <button type="button" aria-label="最小化" title="最小化" onClick={() => void appWindow.minimize()}><Minus size={15}/></button>
    <button type="button" aria-label="最大化" title="最大化" onClick={() => void appWindow.toggleMaximize()}><Square size={12}/></button>
    <button type="button" className="close" aria-label="关闭" title="关闭" onClick={() => void appWindow.close()}><X size={16}/></button>
  </div>;
}
