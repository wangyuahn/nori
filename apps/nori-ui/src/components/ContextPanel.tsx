import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { Braces, CircleAlert, Check, FileJson, RefreshCw, Save, WrapText } from 'lucide-react';
import type { AgentApi, ContextItem } from '../plugin-api';
import { ContextEditor, type CaretInfo, type ContextEditorHandle } from './ContextEditor';

export interface ContextPanelProps {
  agent: AgentApi;
  sessionId: string | null;
  dirtyRef: RefObject<boolean>;
}

const WRAP_STORAGE_KEY = 'nori.context.wrap';

/** The session's context file, exactly as it is stored, with the ability to change it. */
export function ContextPanel({ agent, sessionId, dirtyRef }: ContextPanelProps) {
  const [loaded, setLoaded] = useState('');
  const [path, setPath] = useState('');
  const [count, setCount] = useState(0);
  const [dirty, setDirty] = useState(false);
  const [caret, setCaret] = useState<CaretInfo | null>(null);
  const [notice, setNotice] = useState<{ kind: 'ok' | 'error'; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [ready, setReady] = useState(false);
  // Off by default: logical lines are cheaper to lay out, preference remembered once toggled.
  const [wrap, setWrap] = useState(() => {
    try { return localStorage.getItem(WRAP_STORAGE_KEY) === '1'; } catch { return false; }
  });
  const editorRef = useRef<ContextEditorHandle | null>(null);
  const loadedRef = useRef('');
  const savingRef = useRef(false);

  const updateDirty = useCallback((next: boolean) => {
    dirtyRef.current = next;
    setDirty(prev => (prev === next ? prev : next));
  }, [dirtyRef]);

  const handleCaretInfo = useCallback((info: CaretInfo | null) => {
    setCaret(prev => {
      if (!info && !prev) return prev;
      if (info && prev && prev.line === info.line && prev.col === info.col && prev.selected === info.selected) return prev;
      return info;
    });
  }, []);

  const onEdit = useCallback(() => {
    // Never run React work heavier than flipping a boolean during editing/IME composition.
    updateDirty(true);
  }, [updateDirty]);

  useLayoutEffect(() => {
    if (!ready || !editorRef.current) return;
    editorRef.current.setText(loadedRef.current, { scroll: 'bottom', focus: false });
  }, [ready, sessionId]);

  useEffect(() => () => { dirtyRef.current = false; }, [dirtyRef, sessionId]);

  const load = useCallback(async (initial: boolean) => {
    if (initial) setReady(false);
    if (!sessionId) {
      loadedRef.current = '';
      setLoaded('');
      setPath('');
      setCount(0);
      setNotice(null);
      updateDirty(false);
      return;
    }
    try {
      const file = await agent.readContext(sessionId);
      const raw = file.raw ?? '{\n  "items": []\n}';
      loadedRef.current = raw;
      setLoaded(raw);
      setPath(file.path);
      setCount(file.items.length);
      setNotice(null);
      updateDirty(false);
      if (!initial && editorRef.current) {
        // Background refresh of a clean file: keep scroll and focus, don't steal the cursor.
        editorRef.current.setText(raw, { scroll: 'preserve', focus: false });
      }
      setReady(true);
    } catch (reason) {
      setNotice({ kind: 'error', text: message(reason) });
    }
  }, [agent, sessionId, updateDirty]);

  useEffect(() => {
    void load(true);
  }, [load]);

  // The agent rewrites the file during a turn; follow it unless the user is editing or saving.
  useEffect(() => {
    if (!sessionId) return;
    return agent.subscribe(event => {
      if (event.session_id !== sessionId || dirtyRef.current || savingRef.current) return;
      if (event.type === 'turn_started' || event.type === 'turn_finished' || event.type === 'turn_failed'
        || event.type === 'context_edited' || event.type === 'stream_reset' || event.type === 'stream_lagged') {
        void load(false);
      }
    });
  }, [agent, sessionId, load, dirtyRef]);

  const parse = (text: string): unknown[] | null => {
    try {
      const value: unknown = JSON.parse(text);
      const items = value && typeof value === 'object' && !Array.isArray(value) ? (value as { items?: unknown }).items : value;
      if (!Array.isArray(items)) throw new Error('需要是数组，或带有 items 数组的对象');
      return items;
    } catch (reason) {
      setNotice({ kind: 'error', text: `这个文件不是有效的上下文：${message(reason)}` });
      return null;
    }
  };

  const format = () => {
    const current = editorRef.current ? editorRef.current.getText() : loadedRef.current;
    const items = parse(current);
    if (!items) return;
    const next = JSON.stringify({ items }, null, 2);
    editorRef.current?.setText(next, { scroll: 'top', focus: true, caret: 'start' });
    setNotice(null);
    updateDirty(next !== loadedRef.current);
  };

  const save = async () => {
    if (!sessionId) return;
    const current = editorRef.current ? editorRef.current.getText() : loadedRef.current;
    const items = parse(current);
    if (!items) return;
    setBusy(true);
    savingRef.current = true;
    try {
      await agent.writeContext(sessionId, items as ContextItem[]);
      loadedRef.current = current;
      setLoaded(current);
      setCount(items.length);
      updateDirty(false);
      setNotice({ kind: 'ok', text: '已保存，下一轮发送的就是这个版本' });
    } catch (reason) {
      setNotice({ kind: 'error', text: message(reason) });
    } finally {
      savingRef.current = false;
      setBusy(false);
    }
  };

  const toggleWrap = () => {
    const next = !wrap;
    setWrap(next);
    try { localStorage.setItem(WRAP_STORAGE_KEY, next ? '1' : '0'); } catch { /* ignore */ }
  };

  return <section className="context-panel">
    {sessionId && <>
      <span className="panel-path" title={path}>{path}</span>
      <div className="panel-actions">
        <span className="panel-stat">{dirty ? '未保存' : `${count} 条 · ${loaded.length} 字符`}</span>
        {caret && <span className="panel-cursor" aria-live="off">第 {caret.line} 行 · 第 {caret.col} 列{caret.selected > 0 ? ` · 选中 ${caret.selected}` : ''}</span>}
        <button className={`btn-icon${wrap ? ' active' : ''}`} onClick={toggleWrap} disabled={!ready || busy} aria-label={wrap ? '关闭自动换行' : '开启自动换行'} aria-pressed={wrap} title={wrap ? '自动换行已开启（点击关闭）' : '自动换行已关闭（点击开启）'}><WrapText size={16}/></button>
        <button className="btn-icon" onClick={format} disabled={!ready || busy} aria-label="格式化" title="格式化"><Braces size={16}/></button>
        <button className="btn-icon" onClick={() => { if (!dirty || window.confirm('放弃修改并重新读取？')) void load(true); }} disabled={busy} aria-label="重新读取" title="重新读取"><RefreshCw size={15}/></button>
        <button className="btn primary" onClick={() => void save()} disabled={!ready || !dirty || busy}><Save size={15}/>保存</button>
      </div>
    </>}
    {notice && <div className={`banner ${notice.kind}`} role="status">
      {notice.kind === 'error' ? <CircleAlert size={14}/> : <Check size={14}/>}
      <span>{notice.text}</span>
    </div>}
    {sessionId && ready
      ? <ContextEditor handleRef={editorRef} wrap={wrap} onEdit={onEdit} onCaretInfo={handleCaretInfo}/>
      : <div className="panel-empty"><FileJson size={28}/>{sessionId ? notice ? '读取失败' : '加载中…' : '还没有会话上下文'}</div>}
  </section>;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
