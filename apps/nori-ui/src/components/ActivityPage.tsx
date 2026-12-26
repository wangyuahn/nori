import { useCallback, useEffect, useState } from 'react';
import { Check, FileText, Pencil, RefreshCw, Save, Search, Square, SquarePen, Trash2, X } from 'lucide-react';
import { FloatingWindow } from './FloatingWindow';
import { useCore } from '../core';
import type { RouteProps, Session } from '../plugin-api';
import type { BackgroundTaskInfo } from '../api';

type Filter = 'all' | 'running' | 'failed' | 'idle';

const FILTERS: { key: Filter; label: string }[] = [
  { key: 'all', label: '全部' },
  { key: 'running', label: '运行中' },
  { key: 'failed', label: '失败' },
  { key: 'idle', label: '空闲' },
];

const STATUS_LABEL: Record<string, string> = { running: '运行中', failed: '失败', idle: '空闲' };

/** Every session and what it is doing. Opening one goes to its conversation. */
export function ActivityPage({ host, navigate, sessionId, onSessionChange }: RouteProps) {
  const core = useCore();
  const { sessions, refreshSessions, client, viewingCommand } = core;
  const [bgTasks, setBgTasks] = useState<BackgroundTaskInfo[]>([]);
  const [query,setQuery] = useState('');
  const [filter, setFilter] = useState<Filter>('all');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [editing, setEditing] = useState<{ id: string; title: string } | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [selected, setSelected] = useState<Session | null>(null);

  const refresh = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      await refreshSessions();
      const commands = await client.listBackground();
      setBgTasks(commands);
      setError('');
    } catch (reason) {
      setError(message(reason));
    } finally {
      setLoading(false);
    }
  }, [refreshSessions, client]);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => void refresh(true), 2000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const open = (session: Session) => {
    onSessionChange(session);
    navigate('conversation');
  };

  const rename = async (id: string, title: string) => {
    try {
      await host.agent.renameSession(id, title);
      setEditing(null);
      setError('');
      await refresh();
    } catch (reason) {
      setError(message(reason));
    }
  };

  const remove = async (id: string) => {
    try {
      await host.agent.deleteSession(id);
      setConfirming(null);
      setError('');
      core.onSessionRemoved(id);
      await refresh();
    } catch (reason) {
      setError(message(reason));
    }
  };

  const q = query.trim().toLowerCase();
  const rows = sessions
    .filter(session => !session.profile && [session.title,session.summary,session.workspace].join(' ').toLowerCase().includes(q))
    .filter(session => filter === 'all' || session.status === filter)
    .sort((a, b) => b.updated_at_ms - a.updated_at_ms);
  const commandRows = bgTasks
    .filter(() => filter === 'all' || filter === 'running')
    .filter(task => [task.label || '', task.command, task.workspace].join(' ').toLowerCase().includes(q));

  const stopCommand = async (id: string) => {
    try {
      await client.cancelBackground(id);
      window.setTimeout(() => void refresh(true), 400);
    } catch (reason) {
      setError(message(reason));
    }
  };

  return <section className="page activity-page" onKeyDown={event => {
    if (selected && event.key === 'Escape') event.stopPropagation();
  }}>
    <div className="activity-search">
      <label className="session-search"><Search size={15}/><input type="search" aria-label="搜索活动" placeholder="搜索活动" value={query} onChange={e=>setQuery(e.target.value)}/></label>
      <button className="btn-icon" title="新建活动" aria-label="新建活动" onClick={core.newActivity}><SquarePen size={17}/></button>
    </div>
    <div className="activity-filters" role="group" aria-label="按状态筛选">
      <div className="segmented">
        {FILTERS.map(item => <button key={item.key} type="button" aria-pressed={filter === item.key} onClick={() => setFilter(item.key)}>{item.label}</button>)}
      </div>
      <button className="btn-icon" type="button" onClick={() => void refresh()} disabled={loading} aria-label="刷新" title="刷新"><RefreshCw size={15} className={loading ? 'spin' : undefined}/></button>
    </div>
    <div className="activity-rows">
      {rows.length === 0 && commandRows.length === 0 && <p className="empty">{error || (loading ? '加载中…' : '暂无活动')}</p>}
      {(rows.length > 0 || commandRows.length > 0) && error && <div className="banner error" role="alert">{error}</div>}
      {commandRows.map(task => <div className="activity-item" key={task.id} data-selected={viewingCommand === task.id}>
        <button
          type="button"
          className="activity-row"
          aria-current={viewingCommand === task.id ? 'page' : undefined}
          onClick={() => core.openCommand(task.id)}
        >
          <strong className="ellipsis">{task.label || task.command}</strong>
          <small className="ellipsis" title={task.command}>{task.label ? task.command : task.workspace}</small>
        </button>
        <div className="activity-actions">
          <span className="activity-kind" data-kind="command">命令</span>
          <i className="status-dot" data-status="running"/><span>运行中</span>
          <time>{new Date(task.started_ms).toLocaleString('zh-CN',{month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit'})}</time>
          <button className="btn-icon small" type="button" aria-label={`停止命令 ${task.label || task.id}`} title="停止命令" onClick={() => void stopCommand(task.id)}><Square size={12}/></button>
        </div>
      </div>)}
      {rows.map(session => <div className="activity-item" key={session.id} data-selected={session.id === sessionId && !viewingCommand}
        onContextMenu={event => {
          if (event.target instanceof HTMLInputElement) return;
          event.preventDefault();
          setSelected(session);
        }}>
        {editing?.id === session.id
          ? <form className="activity-rename" onSubmit={event => { event.preventDefault(); void rename(session.id, editing.title); }}>
            <input
              className="text-input"
              aria-label="会话标题"
              autoFocus
              value={editing.title}
              onChange={event => setEditing({ id: session.id, title: event.target.value })}
              onKeyDown={event => { if (event.key === 'Escape') { event.stopPropagation(); setEditing(null); } }}
            />
            <button className="btn-icon small" type="submit" disabled={!editing.title.trim()} aria-label="保存标题" title="保存标题"><Check size={14}/></button>
            <button className="btn-icon small" type="button" aria-label="取消" title="取消" onClick={() => setEditing(null)}><X size={14}/></button>
          </form>
          : <button
            type="button"
            className="activity-row"
            aria-current={session.id === sessionId}
            onClick={() => open(session)}
          >
            <strong className="ellipsis">{session.title || '未命名会话'}</strong>
            <small className="ellipsis" title={session.last_error ?? session.workspace}>{session.last_error ?? session.workspace}</small>
          </button>}
        <div className="activity-actions">
          <span className="activity-kind" data-kind="session">会话</span>
          <i className="status-dot" data-status={session.status}/>{STATUS_LABEL[session.status] ?? session.status}
          <time dateTime={new Date(session.updated_at_ms).toISOString()}>{new Date(session.updated_at_ms).toLocaleString('zh-CN',{month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit'})}</time>
          <button className="btn-icon small" aria-label={`活动简介 ${session.title}`} title="活动简介" onClick={() => setSelected(session)}><FileText size={14}/></button>
          {session.status !== 'running' && editing?.id !== session.id && <button className="btn-icon small" type="button" aria-label={`重命名 ${session.title}`} title="重命名" onClick={() => setEditing({ id: session.id, title: session.title })}><Pencil size={13}/></button>}
          {session.status === 'running' || editing?.id === session.id
            ? null
            : confirming === session.id
              ? <><button className="btn danger confirm" type="button" onClick={() => void remove(session.id)}>确认删除</button><button className="btn-icon small" title="取消" onClick={() => setConfirming(null)}><X size={14}/></button></>
              : <button className="btn-icon small" type="button" aria-label={`删除 ${session.title}`} title="删除" onClick={() => setConfirming(session.id)}><Trash2 size={13}/></button>}
        </div>
      </div>)}
    </div>
    {selected && <SummaryEditor session={selected} onClose={() => setSelected(null)}/>}
  </section>;
}

function SummaryEditor({ session, onClose }: { session: Session; onClose(): void }) {
  const { client, sessions, refreshSessions } = useCore();
  const current = sessions.find(item => item.id === session.id);
  const [base, setBase] = useState(session.summary ?? '');
  const [text, setText] = useState(base);
  const [error, setError] = useState('');
  const [saving, setSaving] = useState(false);
  const changed = current && (current.summary ?? '') !== base;
  const running = current?.status === 'running';
  const save = async () => {
    setSaving(true);
    try {
      await client.updateSummary(session.id, text, base);
      await refreshSessions();
      onClose();
    } catch (e) { setError(message(e)); }
    finally { setSaving(false); }
  };
  return <FloatingWindow title="活动简介" onClose={onClose}>
    <form className="summary-editor" onSubmit={event => { event.preventDefault(); void save(); }}>
      <strong>{current?.title ?? session.title}</strong>
      <small>{session.workspace}</small>
      <textarea aria-label="活动简介" placeholder="暂无简介" rows={8} value={text} readOnly={saving || !current}
        onChange={event => setText(event.target.value)}/>
      {changed && <div className="banner" role="status"><span>简介已更新</span>
        <button className="btn" type="button" onClick={() => {
          setBase(current.summary ?? ''); setText(current.summary ?? ''); setError('');
        }}>载入最新简介</button></div>}
      {error && <div className="banner error" role="alert">{error}</div>}
      <footer>
        <span>{!current ? '活动已删除' : running ? '活动结束后可保存' : `${[...text].length} / 2000`}</span>
        <button type="button" className="btn" onClick={onClose}>取消</button>
        <button type="submit" className="btn primary" disabled={!current || changed || running || saving || text === base || [...text].length > 2000}><Save size={14}/>保存</button>
      </footer>
    </form>
  </FloatingWindow>;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
