import { useEffect, useRef, useState } from 'react';
import { Folder } from 'lucide-react';

interface DialogApi {
  open(options: { directory: boolean; defaultPath?: string; title?: string }): Promise<string | null>;
}

/**
 * The directory a new activity starts in. In the desktop app the system's own folder chooser opens;
 * in a browser, which has no chooser that yields a path, the path is typed.
 */
export function WorkspacePicker({ value, fallback, known, onChange }: {
  value?: string;
  fallback?: string;
  /** Directories the other activities already use. */
  known: string[];
  onChange(path: string | undefined): void;
}) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState('');
  const input = useRef<HTMLInputElement>(null);
  const current = value ?? fallback;

  useEffect(() => {
    if (editing) input.current?.focus();
  }, [editing]);

  const commit = () => {
    setEditing(false);
    onChange(text.trim() || undefined);
  };

  const pick = async () => {
    const dialog = (globalThis as { __TAURI__?: { dialog?: DialogApi } }).__TAURI__?.dialog;
    if (dialog) {
      const chosen = await dialog.open({ directory: true, defaultPath: current, title: '选择项目目录' });
      if (chosen) onChange(chosen);
      return;
    }
    setText(current ?? '');
    setEditing(true);
  };

  if (editing) return <>
    <input
      ref={input}
      className="directory-input"
      aria-label="项目目录"
      list="known-workspaces"
      value={text}
      placeholder="项目的绝对路径"
      onChange={event => setText(event.target.value)}
      onKeyDown={event => {
        if (event.key === 'Enter') commit();
        if (event.key === 'Escape') setEditing(false);
      }}
      onBlur={commit}
    />
    <datalist id="known-workspaces">{known.map(path => <option key={path} value={path}/>)}</datalist>
  </>;

  const name = current?.split(/[\\/]/).filter(Boolean).pop() || current;
  return <button type="button" className="directory picker" title={current ? `${current}（点击更改）` : '选择项目目录'} onClick={() => void pick()}>
    <Folder size={16}/><span className="ellipsis">{name ?? '选择项目目录'}</span><span>/</span>
  </button>;
}
