import { useState } from 'react';
import { Folder } from 'lucide-react';
import { DirectoryChooser } from './DirectoryChooser';

interface DialogApi {
  open(options: { directory: boolean; defaultPath?: string; title?: string }): Promise<string | null>;
}

/**
 * The directory a new activity starts in. In the desktop app the system's own folder chooser opens.
 * A browser has no chooser that yields a path, so the app's own directory browser opens instead.
 */
export function WorkspacePicker({ value, fallback, onChange }: {
  value?: string;
  fallback?: string;
  onChange(path: string | undefined): void;
}) {
  const [choosing, setChoosing] = useState(false);
  const current = value ?? fallback;

  const pick = async () => {
    const dialog = (globalThis as { __TAURI__?: { dialog?: DialogApi } }).__TAURI__?.dialog;
    if (dialog) {
      const chosen = await dialog.open({ directory: true, defaultPath: current, title: '选择项目目录' });
      if (chosen) onChange(chosen);
      return;
    }
    setChoosing(true);
  };

  const name = current?.split(/[\\/]/).filter(Boolean).pop() || current;
  return <>
    <button type="button" className="directory picker" title={current ? `${current}（点击更改）` : '选择项目目录'} onClick={() => void pick()}>
      <Folder size={16}/><span className="ellipsis">{name ?? '选择项目目录'}</span><span>/</span>
    </button>
    {choosing && <DirectoryChooser
      initial={current}
      onChoose={path => { setChoosing(false); onChange(path); }}
      onClose={() => setChoosing(false)}
    />}
  </>;
}
