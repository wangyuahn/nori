import { useEffect, useState } from 'react';
import { Minus, Square, X } from 'lucide-react';
import { getDesktopBridge } from '../desktop';

/**
 * The window's own controls, at the right end of the top bar. The desktop app has no system title
 * bar, so these are how it is minimized, maximized and closed with the mouse. A browser has no
 * window of its own here and shows nothing, and macOS draws its own traffic lights on the left.
 */
export function WindowControls() {
  const [appWindow] = useState(() => getDesktopBridge()?.window);
  const [platform] = useState(() => getDesktopBridge()?.platform);
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!appWindow) return;
    let active = true;
    if (appWindow.isMaximized) {
      void appWindow.isMaximized().then(value => { if (active) setMaximized(value); }, () => {});
    }
    const unsubscribe = appWindow.onMaximizedChange?.(value => { if (active) setMaximized(value); });
    return () => {
      active = false;
      if (typeof unsubscribe === 'function') unsubscribe();
    };
  }, [appWindow]);

  if (!appWindow || platform === 'darwin') return null;

  const toggleMaximize = async () => {
    const next = await appWindow.toggleMaximize();
    if (typeof next === 'boolean') setMaximized(next);
    else if (appWindow.isMaximized) setMaximized(await appWindow.isMaximized());
  };
  const label = maximized ? '还原' : '最大化';
  return <div className="window-controls">
    <button type="button" aria-label="最小化" title="最小化" onClick={() => void appWindow.minimize()}><Minus size={15}/></button>
    <button type="button" aria-label={label} title={label} onClick={() => void toggleMaximize().catch(() => {})}>
      {maximized
        ? <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.1" aria-hidden="true"><path d="M3.5 3.5V2a1 1 0 0 1 1-1H10a1 1 0 0 1 1 1v5.5a1 1 0 0 1-1 1H8.5"/><rect x="1" y="3.5" width="7.5" height="7.5" rx="1"/></svg>
        : <Square size={12}/>}
    </button>
    <button type="button" className="close" aria-label="关闭" title="关闭" onClick={() => void appWindow.close()}><X size={16}/></button>
  </div>;
}
