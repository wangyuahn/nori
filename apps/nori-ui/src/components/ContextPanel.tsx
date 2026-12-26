import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { Braces, CircleAlert, Check, FileJson, RefreshCw, Save, WrapText } from 'lucide-react';
import type { AgentApi, ContextItem } from '../plugin-api';

export interface ContextPanelProps {
  agent: AgentApi;
  sessionId: string | null;
  dirtyRef: RefObject<boolean>;
}

/** The session's context file, exactly as it is stored, with the ability to change it. */
export function ContextPanel({ agent, sessionId, dirtyRef }: ContextPanelProps) {
  const [text, setText] = useState('');
  const [loaded, setLoaded] = useState('');
  const [path, setPath] = useState('');
  const [count, setCount] = useState(0);
  const [notice, setNotice] = useState<{ kind: 'ok' | 'error'; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [ready, setReady] = useState(false);
  const dirty = text !== loaded;
  const [wrap, setWrap] = useState(true);
  const editorRef = useRef<HTMLTextAreaElement>(null);
  const shellRef = useRef<HTMLDivElement>(null);
  const lines = text.split('\n');

  useLayoutEffect(() => {
    if (!ready) return;
    if (wrap && shellRef.current) shellRef.current.scrollTop = shellRef.current.scrollHeight;
    else if (editorRef.current) editorRef.current.scrollTop = editorRef.current.scrollHeight;
  }, [ready, sessionId, wrap]);

  useEffect(() => {
    dirtyRef.current = dirty;
    return () => { dirtyRef.current = false; };
  }, [dirty, dirtyRef]);

  const load = useCallback(async () => {
    setReady(false);
    if (!sessionId) {
      setText('');
      setLoaded('');
      setPath('');
      setCount(0);
      setNotice(null);
      return;
    }
    try {
      const file = await agent.readContext(sessionId);
      const raw = file.raw ?? '{\n  "items": []\n}';
      setText(raw);
      setLoaded(raw);
      setPath(file.path);
      setCount(file.items.length);
      setNotice(null);
      setReady(true);
    } catch (reason) {
      setNotice({ kind: 'error', text: message(reason) });
    }
  }, [agent, sessionId]);

  useEffect(() => {
    void load();
  }, [load]);

  // The agent rewrites the file during a turn; follow it unless the user is editing.
  useEffect(() => {
    if (!sessionId) return;
    return agent.subscribe(event => {
      if (event.session_id !== sessionId || dirtyRef.current) return;
      if (event.type === 'turn_started' || event.type === 'turn_finished' || event.type === 'turn_failed'
        || event.type === 'context_edited' || event.type === 'stream_reset' || event.type === 'stream_lagged') {
        void load();
      }
    });
  }, [agent, sessionId, load]);

  const parse = (): unknown[] | null => {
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
    const items = parse();
    if (items) setText(JSON.stringify({ items }, null, 2));
  };

  const save = async () => {
    if (!sessionId) return;
    const items = parse();
    if (!items) return;
    setBusy(true);
    try {
      await agent.writeContext(sessionId, items as ContextItem[]);
      setLoaded(text);
      setCount(items.length);
      setNotice({ kind: 'ok', text: '已保存，下一轮发送的就是这个版本' });
    } catch (reason) {
      setNotice({ kind: 'error', text: message(reason) });
    } finally {
      setBusy(false);
    }
  };

  return <section className="context-panel">
    {sessionId && <>
      <span className="panel-path" title={path}>{path}</span>
      <div className="panel-actions">
        <span className="panel-stat">{dirty ? '未保存' : `${count} 条 · ${text.length} 字符`}</span>
        <button className={`btn-icon${wrap ? ' active' : ''}`} onClick={() => setWrap(v => !v)} disabled={!ready || busy} aria-label={wrap ? '关闭自动换行' : '开启自动换行'} aria-pressed={wrap} title={wrap ? '自动换行已开启（点击关闭）' : '自动换行已关闭（点击开启）'}><WrapText size={16}/></button>
        <button className="btn-icon" onClick={format} disabled={!ready || busy} aria-label="格式化" title="格式化"><Braces size={16}/></button>
        <button className="btn-icon" onClick={() => { if (!dirty || window.confirm('放弃修改并重新读取？')) void load(); }} disabled={busy} aria-label="重新读取" title="重新读取"><RefreshCw size={15}/></button>
        <button className="btn primary" onClick={() => void save()} disabled={!ready || !dirty || busy}><Save size={15}/>保存</button>
      </div>
    </>}
    {notice && <div className={`banner ${notice.kind}`} role="status">
      {notice.kind === 'error' ? <CircleAlert size={14}/> : <Check size={14}/>}
      <span>{notice.text}</span>
    </div>}
    {sessionId && ready
      ? wrap
        ? <div className="context-editor-shell" ref={shellRef}>
          <div className="context-editor-grid">
            <div className="context-backdrop" aria-hidden="true">
              {lines.map((line, i) => <div className="cl-line" key={i}><span className="cl-gutter">{i + 1}</span><span className="cl-body">{line.length ? line : ' '}</span></div>)}
              <div className="cl-line cl-spacer"><span className="cl-gutter"/><span className="cl-body"> </span></div>
            </div>
            <textarea
              ref={editorRef}
              className="context-overlay-input"
              aria-label="上下文文件内容"
              spellCheck={false}
              wrap="soft"
              value={text}
              onChange={event => { setNotice(null); setText(event.target.value); }}
            />
          </div>
        </div>
        : <textarea
          ref={editorRef}
          className="context-editor"
          aria-label="上下文文件内容"
          spellCheck={false}
          wrap="off"
          value={text}
          onChange={event => { setNotice(null); setText(event.target.value); }}
        />
      : <div className="panel-empty"><FileJson size={28}/>{sessionId ? notice ? '读取失败' : '加载中…' : '还没有会话上下文'}</div>}
  </section>;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
