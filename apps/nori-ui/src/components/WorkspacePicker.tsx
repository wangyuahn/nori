import { useState } from 'react';
import { Folder } from 'lucide-react';
import { DirectoryChooser } from './DirectoryChooser';
import { getDesktopBridge } from '../desktop';

/**
 * The directory a new activity starts in. In the desktop app the system's own folder chooser opens.
 * A browser has no chooser that yields a path, so the app's own directory browser opens instead.
 */
export function WorkspacePicker({ value, fallback, label, onChange }: {
  value?: string;
  fallback?: string;
  label?: string;
  onChange(path: string | undefined): void;
}) {
  const [choosing, setChoosing] = useState(false);
  const current = value ?? fallback;

  const pick = async () => {
    const dialog = getDesktopBridge()?.dialog;
    if (dialog) {
      const chosen = await dialog.open({ directory: true, defaultPath: current, title: '选择项目目录' });
      if (chosen) onChange(chosen);
      return;
    }
    setChoosing(true);
  };

  const name = current?.split(/[\\/]/).filter(Boolean).pop() || current;
  const separator = current?.includes('\\') ? '\\' : '/';
  const caption = label ?? '选择项目目录';
  return <>
    <button type="button" className="directory picker" title={current ? `${label ? `${label}：` : ''}${current}（点击更改）` : caption} onClick={() => void pick()}>
      <Folder size={16}/>{label && <span>{label}</span>}<span className="ellipsis">{name ?? caption}</span><span>{separator}</span>
    </button>
    {choosing && <DirectoryChooser
      initial={current}
      onChoose={path => { setChoosing(false); onChange(path); }}
      onClose={() => setChoosing(false)}
    />}
  </>;
}
