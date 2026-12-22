import React, { useCallback, useEffect, useState } from 'react';

async function call(op, params) {
  const res = await fetch('/api/plugins/changes/call', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ method: op, params }),
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `请求失败（${res.status}）`);
  return body;
}

const selection = { sessionId: null, seq: null, path: null };
const selectionListeners = new Set();

function selectFile(sessionId, seq, path) {
  selection.sessionId = sessionId;
  selection.seq = seq;
  selection.path = path;
  selectionListeners.forEach(fn => fn());
}

function useSelection() {
  const [, bump] = useState(0);
  useEffect(() => {
    const fn = () => bump(v => v + 1);
    selectionListeners.add(fn);
    return () => selectionListeners.delete(fn);
  }, []);
  return selection;
}

function isUserItem(item) {
  return item.role === 'user' && !item.name && typeof item.content === 'string' && !item.content.startsWith('[harness]');
}

function alignTurns(contextItems, records) {
  const texts = contextItems.filter(isUserItem).map(item => item.content);
  const recTexts = records.map(r => r.user_text || '');
  const n = texts.length;
  const m = recTexts.length;
  const result = new Array(n).fill(null);
  if (!n || !m) return result;
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i -= 1) {
    for (let j = m - 1; j >= 0; j -= 1) {
      dp[i][j] = texts[i] === recTexts[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  let i = 0, j = 0;
  while (i < n) {
    if (j < m && texts[i] === recTexts[j] && dp[i][j] === dp[i + 1][j + 1] + 1) {
      result[i] = records[j];
      i += 1;
      j += 1;
    } else if (j < m && dp[i][j + 1] >= dp[i + 1][j]) {
      j += 1;
    } else {
      i += 1;
    }
  }
  return result;
}

const sessionStores = new Map();

function storeFor(host, sessionId) {
  let st = sessionStores.get(sessionId);
  if (!st) {
    st = { aligned: [], listeners: new Set(), inFlight: null, timer: 0, off: null };
    sessionStores.set(sessionId, st);
  }
  return st;
}

function refreshStore(host, sessionId, st) {
  if (st.inFlight) return st.inFlight;
  st.inFlight = Promise.all([call('turns', { session_id: sessionId }), host.agent.readContext(sessionId)])
    .then(([tres, ctx]) => {
      st.aligned = alignTurns(ctx.items || [], tres.turns || []);
      st.listeners.forEach(fn => fn());
    })
    .catch(() => {})
    .finally(() => { st.inFlight = null; });
  return st.inFlight;
}

function useTurnRecord(host, sessionId, turn, live) {
  const [, bump] = useState(0);
  useEffect(() => {
    if (!sessionId || live) return;
    const st = storeFor(host, sessionId);
    const notify = () => bump(v => v + 1);
    st.listeners.add(notify);
    void refreshStore(host, sessionId, st);
    if (!st.off) {
      st.off = host.agent.subscribe(event => {
        if (event.session_id !== sessionId) return;
        if (event.type === 'turn_finished' || event.type === 'turn_failed' || event.type === 'context_edited' || event.type === 'stream_reset') {
          window.clearTimeout(st.timer);
          st.timer = window.setTimeout(() => void refreshStore(host, sessionId, st), 60);
        }
      });
    }
    return () => { st.listeners.delete(notify); };
  }, [host, sessionId, live]);
  if (live || !sessionId) return undefined;
  return storeFor(host, sessionId).aligned[turn];
}

function DiffIcon({ size = 18 }) {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/><path d="M9 15h6"/><path d="M12 12v6"/>
  </svg>;
}

function PencilIcon() {
  return <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    <path d="M12 20h9"/><path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z"/>
  </svg>;
}

function ChangesCard({ rec, onPick }) {
  const [expanded, setExpanded] = useState(false);
  if (!rec || !rec.count) return null;
  const files = expanded ? rec.files : rec.files.slice(0, 3);
  const rest = rec.count - 3;
  const totalLines = rec.total_added + rec.total_deleted;
  const addPct = totalLines ? (rec.total_added / totalLines) * 100 : 50;

  return <div className="chg-card">
    <div className="chg-head">
      <span className="chg-title"><PencilIcon/>{rec.count} 个文件已修改</span>
      <span className="chg-stats">
        {rec.total_added > 0 && <span className="chg-add-num">+{rec.total_added}</span>}
        {rec.total_deleted > 0 && <span className="chg-del-num">-{rec.total_deleted}</span>}
        <span className="chg-bar" aria-hidden="true"><i className="add" style={{ width: `${addPct}%` }}/><i className="del" style={{ width: `${100 - addPct}%` }}/></span>
      </span>
    </div>
    <div className="chg-files">
      {files.map(f => <button type="button" key={f.path} className="chg-file" title={`查看这一轮 ${f.path} 的 diff`} onClick={() => onPick(f.path)}>
        <span className="chg-file-label"><span className="chg-file-name">{f.name}</span><span className="chg-file-dir">{f.dir}</span></span>
        <span className="chg-file-nums">
          {f.added > 0 && <span className="chg-add-num">+{f.added}</span>}
          {f.deleted > 0 && <span className="chg-del-num">-{f.deleted}</span>}
        </span>
      </button>)}
    </div>
    {rest > 0 || (expanded && rec.count > 3)
      ? <button type="button" className="chg-more" onClick={() => setExpanded(v => !v)}>
        {expanded ? '收起' : `还有 ${rest} 个文件`} <span className={`chg-chev${expanded ? ' up' : ''}`}>⌄</span>
      </button>
      : null}
  </div>;
}

function ChangesTurnFooter({ host, sessionId, turn, live }) {
  const rec = useTurnRecord(host, sessionId, turn, live);
  if (!rec || !rec.count) return null;
  return <ChangesCard rec={rec} onPick={filePath => { selectFile(sessionId, rec.seq, filePath); host.ui.openPanel('changes-diff'); }}/>;
}

function DiffPanel({ host, sessionId }) {
  const sel = useSelection();
  const [turns, setTurns] = useState([]);
  const [seq, setSeq] = useState(null);
  const [path, setPath] = useState(null);
  const [diff, setDiff] = useState(null);

  const loadTurns = useCallback(async () => {
    if (!sessionId) { setTurns([]); return; }
    try {
      const res = await call('turns', { session_id: sessionId });
      setTurns((res.turns || []).filter(t => t.count > 0));
    } catch { /* keep list */ }
  }, [sessionId]);

  useEffect(() => {
    setSeq(null);
    setPath(null);
    setDiff(null);
    void loadTurns();
  }, [sessionId, loadTurns]);

  useEffect(() => {
    if (!sessionId) return;
    const off = host.agent.subscribe(event => {
      if (event.session_id === sessionId && (event.type === 'turn_finished' || event.type === 'turn_failed')) void loadTurns();
    });
    return () => off();
  }, [host, sessionId, loadTurns]);

  useEffect(() => {
    if (sel.sessionId === sessionId && sel.seq !== null && sel.seq !== undefined) setSeq(sel.seq);
    if (sel.sessionId === sessionId && sel.path) setPath(sel.path);
  }, [sel.sessionId, sel.seq, sel.path, sessionId]);

  const curTurn = turns.find(t => t.seq === seq) || null;

  useEffect(() => {
    if (seq === null && turns.length > 0) setSeq(turns[0].seq);
  }, [seq, turns]);

  useEffect(() => {
    if (curTurn && !curTurn.files.some(f => f.path === path)) setPath(curTurn.files[0]?.path || null);
  }, [curTurn, path]);

  useEffect(() => {
    if (!sessionId || seq === null || !path) { setDiff(null); return; }
    let alive = true;
    call('diff', { session_id: sessionId, seq, path })
      .then(d => { if (alive) setDiff(d); })
      .catch(() => { if (alive) setDiff(null); });
    return () => { alive = false; };
  }, [sessionId, seq, path]);

  return <div className="chg-diff-panel">
    <div className="chg-diff-toolbar">
      <select className="chg-diff-select" value={seq ?? ''} onChange={e => { setSeq(Number(e.target.value)); setPath(null); }} aria-label="选择回合">
        {turns.length === 0 && <option value="">无回合改动</option>}
        {turns.map((t, idx) => <option key={t.seq} value={t.seq}>第 {idx + 1} 轮改动（{t.count} 个文件）</option>)}
      </select>
      <button type="button" className="btn-icon small" title="刷新" aria-label="刷新 diff" onClick={() => void loadTurns()}>↻</button>
    </div>
    {curTurn && <div className="chg-diff-toolbar" style={{ paddingTop: 2 }}>
      <select className="chg-diff-select" value={path || ''} onChange={e => setPath(e.target.value)} aria-label="选择要查看的文件">
        {curTurn.files.map(f => <option key={f.path} value={f.path}>{f.name}（+{f.added} -{f.deleted}）</option>)}
      </select>
    </div>}
    {path && <div className="chg-diff-pathbar">
      <span className="chg-diff-fullpath" title={path}>{path}</span>
      {diff && <span className="chg-file-nums">
        {diff.added > 0 && <span className="chg-add-num">+{diff.added}</span>}
        {diff.deleted > 0 && <span className="chg-del-num">-{diff.deleted}</span>}
      </span>}
    </div>}
    <div className="chg-diff-scroll">
      {diff && diff.rows.length > 0
        ? <div className="chg-diff-body">
          {diff.rows.map((r, i) => r.type === 'hunk'
            ? <div key={i} className="chg-line chg-hunk">{r.text}</div>
            : <div key={i} className={`chg-line ${r.type}`}>
              <span className="chg-gutter">{r.old_no || ''}</span>
              <span className="chg-gutter">{r.new_no || ''}</span>
              <span className="chg-sign">{r.type === 'add' ? '+' : r.type === 'del' ? '-' : ''}</span>
              <code className="chg-code">{r.text || ' '}</code>
            </div>)}
        </div>
        : <div className="chg-diff-empty">还没有可查看的回合 diff。</div>}
    </div>
  </div>;
}

const styles = `
.chg-card { border: 1px solid var(--border-strong); border-radius: 10px; background: var(--raised); margin: 2px 0 12px; overflow: hidden; font-size: 13px; box-shadow: var(--input-shadow); animation: chg-card-in .16s ease-out; }
@keyframes chg-card-in { from { opacity: 0; } }
.chg-head { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 14px; }
.chg-title { display: flex; align-items: center; gap: 8px; font-weight: 600; color: var(--text); }
.chg-title svg { color: var(--text-muted); }
.chg-stats { display: flex; align-items: center; gap: 8px; font-variant-numeric: tabular-nums; }
.chg-bar { display: inline-flex; width: 44px; height: 5px; border-radius: 3px; overflow: hidden; }
.chg-bar i { display: block; height: 100%; }
.chg-bar i.add { background: #3fb950; }
.chg-bar i.del { background: #f85149; }
.chg-add-num { color: #2ea043; font-weight: 550; }
.chg-del-num { color: #e5484d; font-weight: 550; }
[data-theme="dark"] .chg-add-num { color: #4ade80; }
[data-theme="dark"] .chg-del-num { color: #ff7b72; }
.chg-files { display: flex; flex-direction: column; }
.chg-file { display: flex; align-items: center; justify-content: space-between; gap: 12px; width: 100%; padding: 8px 14px; border-top: 1px solid var(--border); text-align: left; background: transparent; }
.chg-file:hover { background: var(--hover); }
.chg-file-label { display: flex; align-items: baseline; gap: 8px; min-width: 0; overflow: hidden; }
.chg-file-name { font-weight: 600; color: var(--text); flex: none; }
.chg-file-dir { color: var(--text-muted); font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.chg-file-nums { display: flex; gap: 8px; flex: none; font-variant-numeric: tabular-nums; font-size: 12.5px; }
.chg-more { display: flex; align-items: center; gap: 6px; width: 100%; padding: 8px 14px; border-top: 1px solid var(--border); color: var(--text-secondary); font-size: 12.5px; text-align: left; background: transparent; }
.chg-more:hover { background: var(--hover); color: var(--text); }
.chg-chev { display: inline-block; transition: transform .14s ease; }
.chg-chev.up { transform: rotate(180deg); }

.chg-diff-panel { display: flex; flex-direction: column; flex: 1; min-height: 0; height: 100%; }
.chg-diff-toolbar { display: flex; align-items: center; gap: 6px; padding: 10px 12px 4px; }
.chg-diff-select { flex: 1; min-width: 0; height: 30px; border: 1px solid var(--border-strong); border-radius: 6px; background: var(--surface); color: var(--text); font-size: 12.5px; padding: 0 8px; }
.chg-diff-pathbar { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 8px 12px 10px; border-bottom: 1px solid var(--border); }
.chg-diff-fullpath { font: 11.5px/1.5 var(--mono); color: var(--text-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.chg-diff-scroll { flex: 1; min-height: 0; overflow: auto; background: var(--bg); }
.chg-diff-body { width: max-content; min-width: 100%; font-family: var(--mono); }
.chg-line { display: grid; grid-template-columns: 38px 38px 16px max-content; align-items: stretch; min-height: 22px; font-size: 12px; line-height: 22px; }
.chg-line.ctx { background: var(--bg); }
.chg-line.add { background: rgba(46, 160, 67, .17); }
.chg-line.del { background: rgba(248, 81, 73, .16); }
.chg-line.chg-hunk { display: block; padding: 3px 12px; margin: 4px 0; background: var(--surface); color: var(--text-muted); font-size: 11.5px; border-top: 1px solid var(--border); border-bottom: 1px solid var(--border); }
.chg-gutter { color: var(--text-muted); opacity: .7; text-align: right; padding-right: 8px; user-select: none; font-size: 11px; }
.chg-sign { text-align: center; user-select: none; color: var(--text-muted); }
.chg-line.add .chg-sign { color: #2ea043; font-weight: 700; }
.chg-line.del .chg-sign { color: #e5484d; font-weight: 700; }
.chg-code { font-family: var(--mono); font-size: 12px; padding-right: 18px; white-space: pre; color: var(--text); }
.chg-diff-empty { padding: 20px 14px; color: var(--text-muted); font-size: 13px; }
`;

export default {
  manifest: { id: 'changes', name: '变更预览', version: '0.1.0', description: '每轮工作结束后在该轮内容下方显示文件改动卡片并在右侧边栏查看 diff' },
  activate(host) {
    host.ui.registerSlot('workspace', () => <style>{styles}</style>);
    host.ui.registerTurnFooter(ChangesTurnFooter);
    host.ui.registerPanel({ id: 'changes-diff', label: 'Diff', icon: DiffIcon, component: DiffPanel });
    return () => {
      for (const st of sessionStores.values()) {
        window.clearTimeout(st.timer);
        st.off?.();
      }
      sessionStores.clear();
    };
  },
};
