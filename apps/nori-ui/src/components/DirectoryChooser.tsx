import { useCallback, useEffect, useState } from 'react';
import { CornerLeftUp, Folder } from 'lucide-react';
import { useCore } from '../core';
import type { DirectoryListing } from '../api';
import { FloatingWindow } from './FloatingWindow';

/**
 * A window that browses the machine's directories, for choosing where a new activity runs. It starts
 * at `initial`, or at the server's own workspace when there is none or it cannot be read.
 */
export function DirectoryChooser({ initial, onChoose, onClose }: {
  initial?: string;
  onChoose(path: string): void;
  onClose(): void;
}) {
  const { client } = useCore();
  const [listing, setListing] = useState<DirectoryListing | null>(null);
  const [error, setError] = useState('');
  /** What the path field shows: the directory on screen, or what is being typed. */
  const [text, setText] = useState(initial ?? '');

  const open = useCallback(async (path?: string) => {
    try {
      const listing = await client.listDirectories(path);
      setListing(listing);
      setText(listing.path);
      setError('');
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    }
  }, [client]);

  useEffect(() => {
    void open(initial);
  }, [open, initial]);

  return <FloatingWindow title="选择项目目录" onClose={onClose}>
    <div className="dir-chooser">
      <input
        className="dir-current"
        aria-label="项目目录的绝对路径"
        title="输入绝对路径后按回车"
        value={text}
        spellCheck={false}
        onChange={event => setText(event.target.value)}
        onFocus={event => event.currentTarget.select()}
        onKeyDown={event => {
          if (event.key !== 'Enter') return;
          if (event.nativeEvent.isComposing || event.keyCode === 229) return;
          event.preventDefault();
          void open(text.trim() || undefined);
        }}
        onBlur={() => setText(listing?.path ?? '')}
      />
      {error && <div className="banner error" role="alert">
        <span>{error}</span>
        <button className="btn" type="button" onClick={() => void open()}>打开默认目录</button>
      </div>}
      <div className="dir-list">
        {listing?.parent && <button type="button" className="dir-entry" onClick={() => void open(listing.parent ?? undefined)}><CornerLeftUp size={15}/>上一级</button>}
        {listing?.entries.map(entry => <button type="button" className="dir-entry" key={entry.path} onClick={() => void open(entry.path)}>
          <Folder size={15}/><span className="ellipsis">{entry.name}</span>
        </button>)}
        {listing && !listing.entries.length && <p className="dir-empty">没有子目录</p>}
      </div>
      <div className="dir-actions">
        <button className="btn" type="button" onClick={onClose}>取消</button>
        <button className="btn primary" type="button" disabled={!listing} onClick={() => listing && onChoose(listing.path)}>选择此目录</button>
      </div>
    </div>
  </FloatingWindow>;
}
