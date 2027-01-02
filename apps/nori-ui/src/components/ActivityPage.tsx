import { memo, useCallback, useEffect, useMemo, useState, type FormEvent, type KeyboardEvent } from 'react';
import { Archive, ArchiveRestore, Check, ChevronDown, ChevronRight, ChevronsDownUp, ChevronsUpDown, FolderPlus, Layers, Pencil, RefreshCw, Save, Search, SquarePen, Ungroup, X } from 'lucide-react';
import { FloatingWindow } from './FloatingWindow';
import { ErrorBanner } from './ErrorBanner';
import { ActivityItem, CommandItem, validGroupName, type SessionPatch } from './ActivityItem';
import { SkillDialog } from './SkillDialog';
import { useCore } from '../core';
import type { RouteProps, Session } from '../plugin-api';
import type { BackgroundTaskInfo } from '../api';

type Filter = 'all' | 'running' | 'failed' | 'idle';
type ViewMode = 'group' | 'timeline';

const FILTERS: { key: Filter; label: string }[] = [
  { key: 'all', label: '全部' },
  { key: 'running', label: '运行中' },
  { key: 'failed', label: '失败' },
  { key: 'idle', label: '空闲' },
];

const UNGROUPED_KEY = '__ungrouped__';
const COMMANDS_KEY = '__commands__';

interface GroupModel {
  key: string;
  name: string;
  named: boolean;
  sessions: Session[];
  allMembers: Session[];
  running: number;
  failed: number;
  idle: number;
  latest: number;
  defaultExpanded: boolean;
}

type TimelineEntry =
  | { kind: 'session'; id: string; ts: number; session: Session }
  | { kind: 'command'; id: string; ts: number; task: BackgroundTaskInfo };

function expandedFor(key: string, fallback: boolean, collapsed: Record<string, boolean>, searching: boolean): boolean {
  if (searching) return true;
  return typeof collapsed[key] === 'boolean' ? !collapsed[key] : fallback;
}

function compareText(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function bgTaskSig(tasks: BackgroundTaskInfo[]): string {
  return tasks.map(task => `${task.id}:${task.status}:${task.started_ms}:${task.label ?? ''}:${task.command}`).join('|');
}

function groupRank(group: GroupModel): number {
  return group.running > 0 ? 0 : group.failed > 0 ? 1 : 2;
}

/** Every session and what it is doing. Opening one goes to its conversation. */
export function ActivityPage({ host, navigate, sessionId, onSessionChange }: RouteProps) {
  const core = useCore();
  const { sessions, refreshSessions, client, viewingCommand, upsertSession, openCommand, onSessionRemoved } = core;
  const [bgTasks, setBgTasks] = useState<BackgroundTaskInfo[]>([]);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<Filter>('all');
  const [showArchived, setShowArchived] = useState(false);
  const [viewMode, setViewMode] = useState<ViewMode>('group');
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [creatingGroup, setCreatingGroup] = useState(false);
  const [newGroupName, setNewGroupName] = useState('');
  const [newGroupTarget, setNewGroupTarget] = useState('');
  const [loading, setLoading] = useState(false);
  const [batchBusy, setBatchBusy] = useState(false);
  const [error, setError] = useState('');
  const [selected, setSelected] = useState<Session | null>(null);
  const [skillTarget, setSkillTarget] = useState<Session | null>(null);

  const refresh = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      await refreshSessions();
      const commands = await client.listBackground();
      setBgTasks(prev => bgTaskSig(prev) === bgTaskSig(commands) ? prev : commands);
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

  const groupNamesKey = useMemo(() => [...new Set(
    sessions.filter(s => !s.profile && (s.group ?? '').trim()).map(s => (s.group ?? '').trim()),
  )].sort(compareText).join('\n'), [sessions]);
  const allGroups = useMemo(() => groupNamesKey ? groupNamesKey.split('\n') : [], [groupNamesKey]);

  const data = useMemo(() => {
    const q = query.trim().toLowerCase();
    const searching = q !== '';
    const nonProfile = sessions.filter(s => !s.profile);
    const archivedTotal = nonProfile.reduce((count, s) => count + (s.archived ? 1 : 0), 0);
    const allByGroup = new Map<string, Session[]>();
    for (const s of nonProfile) {
      const g = (s.group ?? '').trim();
      if (!g) continue;
      const list = allByGroup.get(g);
      if (list) list.push(s); else allByGroup.set(g, [s]);
    }

    const rows = nonProfile
      .filter(s => showArchived ? Boolean(s.archived) : !s.archived)
      .filter(s => filter === 'all' || s.status === filter)
      .filter(s => !q || [s.title || '', s.summary ?? '', s.workspace || '', s.group ?? '', (s.skills ?? []).join(' ')].some(v => v.toLowerCase().includes(q)))
      .sort((a, b) => b.updated_at_ms - a.updated_at_ms || compareText(a.id, b.id));

    const commandRows = (showArchived ? [] : bgTasks)
      .filter(() => filter === 'all' || filter === 'running')
      .filter(task => !q || [task.label || '', task.command, task.workspace].some(v => v.toLowerCase().includes(q)))
      .slice()
      .sort((a, b) => b.started_ms - a.started_ms || compareText(a.id, b.id));

    const buildGroup = (key: string, name: string, named: boolean, members: Session[], allMembers: Session[], defaultExpanded: boolean): GroupModel => ({
      key, name, named,
      sessions: members,
      allMembers,
      running: members.filter(m => m.status === 'running').length,
      failed: members.filter(m => m.status === 'failed').length,
      idle: members.filter(m => m.status === 'idle').length,
      latest: members.reduce((max, m) => Math.max(max, m.updated_at_ms), 0),
      defaultExpanded,
    });

    const ungroupedList = rows.filter(s => !(s.group ?? '').trim());
    const ungrouped = ungroupedList.length > 0
      ? buildGroup(UNGROUPED_KEY, '', false, ungroupedList,
        nonProfile.filter(s => !(s.group ?? '').trim() && (showArchived ? Boolean(s.archived) : !s.archived)), true)
      : null;

    const namedMap = new Map<string, Session[]>();
    for (const s of rows) {
      const g = (s.group ?? '').trim();
      if (!g) continue;
      const list = namedMap.get(g);
      if (list) list.push(s); else namedMap.set(g, [s]);
    }
    const namedGroups = [...namedMap.entries()].map(([name, members]) =>
      buildGroup(name, name, true, members, allByGroup.get(name) ?? members, showArchived || members.some(m => m.status === 'running' || m.status === 'failed')));
    namedGroups.sort((a, b) => groupRank(a) - groupRank(b) || b.latest - a.latest || compareText(a.name, b.name));

    const timeline: TimelineEntry[] = [
      ...rows.map(session => ({ kind: 'session' as const, id: session.id, ts: session.updated_at_ms, session })),
      ...commandRows.map(task => ({ kind: 'command' as const, id: task.id, ts: task.started_ms, task })),
    ].sort((a, b) => b.ts - a.ts || compareText(a.id, b.id));

    return { rows, commandRows, ungrouped, namedGroups, archivedTotal, timeline, searching };
  }, [sessions, bgTasks, query, filter, showArchived]);

  const openItem = useCallback((session: Session) => {
    onSessionChange(session);
    navigate('conversation');
  }, [onSessionChange, navigate]);

  const openSummary = useCallback((session: Session) => setSelected(session), []);
  const openSkills = useCallback((session: Session) => setSkillTarget(session), []);

  const patchOne = useCallback(async (id: string, patch: SessionPatch): Promise<boolean> => {
    try {
      const updated = await client.patchSession(id, patch);
      upsertSession?.(updated);
      setError('');
      return true;
    } catch (reason) {
      setError(message(reason));
      return false;
    }
  }, [client, upsertSession]);

  const rename = useCallback(async (id: string, title: string): Promise<boolean> => {
    try {
      const updated = await host.agent.renameSession(id, title);
      upsertSession?.(updated);
      setError('');
      return true;
    } catch (reason) {
      setError(message(reason));
      return false;
    }
  }, [host, upsertSession]);

  const remove = useCallback(async (id: string): Promise<void> => {
    try {
      await host.agent.deleteSession(id);
      onSessionRemoved(id);
      setError('');
    } catch (reason) {
      setError(message(reason));
    }
  }, [host, onSessionRemoved]);

  const stopCommand = useCallback(async (id: string) => {
    try {
      await client.cancelBackground(id);
      window.setTimeout(() => void refresh(true), 400);
    } catch (reason) {
      setError(message(reason));
    }
  }, [client, refresh]);

  const batchPatch = useCallback(async (targets: Session[], patch: SessionPatch): Promise<boolean> => {
    const seen = new Set<string>();
    const unique = targets.filter(item => { if (seen.has(item.id)) return false; seen.add(item.id); return true; });
    if (!unique.length) return true;
    setBatchBusy(true);
    const results = await Promise.allSettled(unique.map(item => client.patchSession(item.id, patch)));
    setBatchBusy(false);
    const failures: string[] = [];
    for (let i = 0; i < results.length; i++) {
      const result = results[i];
      if (result.status === 'fulfilled') upsertSession?.(result.value);
      else failures.push(`${unique[i].title || unique[i].id}: ${message(result.reason)}`);
    }
    if (failures.length) {
      setError(`批量操作部分失败（${failures.length}/${unique.length}）：${failures[0]}${failures.length > 1 ? ` 等 ${failures.length} 项` : ''}`);
      return false;
    }
    setError('');
    return true;
  }, [client, upsertSession]);

  const renameGroup = useCallback(async (group: GroupModel, nextRaw: string): Promise<boolean> => {
    const next = nextRaw.trim();
    if (!validGroupName(next)) {
      setError('分组名需为 1–64 个字符，且不能包含换行');
      return false;
    }
    if (next === group.name) return true;
    const ok = await batchPatch(group.allMembers, { group: next });
    if (ok) {
      setCollapsed(prev => {
        const nextMap = { ...prev };
        delete nextMap[group.key];
        nextMap[next] = false;
        return nextMap;
      });
    }
    return ok;
  }, [batchPatch]);

  const toggleGroup = useCallback((key: string, currentExpanded: boolean) => {
    setCollapsed(prev => ({ ...prev, [key]: currentExpanded }));
  }, []);

  const newGroupCandidates = data.rows.length ? data.rows : sessions.filter(s => !s.profile);
  const effectiveNewGroupTarget = newGroupCandidates.some(s => s.id === newGroupTarget) ? newGroupTarget : (newGroupCandidates[0]?.id ?? '');

  const submitNewGroup = async (event: FormEvent) => {
    event.preventDefault();
    const name = newGroupName.trim();
    if (!validGroupName(name) || !effectiveNewGroupTarget || batchBusy) {
      if (!validGroupName(name)) setError('分组名需为 1–64 个字符，且不能包含换行');
      return;
    }
    setBatchBusy(true);
    const ok = await patchOne(effectiveNewGroupTarget, { group: name });
    setBatchBusy(false);
    if (ok) {
      setCreatingGroup(false);
      setNewGroupName('');
      setNewGroupTarget('');
      setCollapsed(prev => ({ ...prev, [name]: false }));
      setViewMode('group');
      setShowArchived(false);
    }
  };

  const restoreAllArchived = async () => {
    const archived = sessions.filter(s => !s.profile && s.archived);
    await batchPatch(archived, { archived: false });
  };

  const collapsibleStates = useMemo(() => {
    const list: { key: string; expanded: boolean }[] = [];
    if (data.ungrouped) list.push({ key: UNGROUPED_KEY, expanded: expandedFor(UNGROUPED_KEY, data.ungrouped.defaultExpanded, collapsed, data.searching) });
    for (const group of data.namedGroups) list.push({ key: group.key, expanded: expandedFor(group.key, group.defaultExpanded, collapsed, data.searching) });
    if (data.commandRows.length > 0) list.push({ key: COMMANDS_KEY, expanded: expandedFor(COMMANDS_KEY, true, collapsed, data.searching) });
    return list;
  }, [data.ungrouped, data.namedGroups, data.commandRows.length, collapsed, data.searching]);

  const allCollapsed = collapsibleStates.length > 0 && collapsibleStates.every(item => !item.expanded);
  const toggleAllCollapsed = () => {
    const collapse = !allCollapsed;
    setCollapsed(prev => {
      const next = { ...prev };
      for (const item of collapsibleStates) next[item.key] = collapse;
      return next;
    });
  };

  const renderSession = useCallback((session: Session) => <ActivityItem
    key={session.id}
    session={session}
    selected={session.id === sessionId && !viewingCommand}
    allGroups={allGroups}
    busy={batchBusy}
    onOpen={openItem}
    onSummary={openSummary}
    onSkills={openSkills}
    onPatch={patchOne}
    onRename={rename}
    onDelete={remove}
  />, [sessionId, viewingCommand, allGroups, batchBusy, openItem, openSummary, openSkills, patchOne, rename, remove]);

  const renderCommand = useCallback((task: BackgroundTaskInfo) => <CommandItem
    key={task.id}
    task={task}
    selected={viewingCommand === task.id}
    onOpen={openCommand}
    onStop={stopCommand}
  />, [viewingCommand, openCommand, stopCommand]);

  const renderGroup = (group: GroupModel) => {
    const expanded = expandedFor(group.key, group.defaultExpanded, collapsed, data.searching);
    return <div className="activity-group" key={group.key}>
      <GroupHeader group={group} expanded={expanded} archivedView={showArchived} busy={batchBusy}
        onToggle={toggleGroup} onRenameGroup={renameGroup} onBatchPatch={batchPatch}/>
      {expanded && <div className="activity-group-items">{group.sessions.map(renderSession)}</div>}
    </div>;
  };

  const commandsExpanded = expandedFor(COMMANDS_KEY, true, collapsed, data.searching);
  const isEmpty = data.rows.length === 0 && data.commandRows.length === 0;
  const newGroupValid = validGroupName(newGroupName) && Boolean(effectiveNewGroupTarget);

  return <section className="page activity-page" onKeyDown={event => {
    if ((selected || skillTarget) && event.key === 'Escape') event.stopPropagation();
  }}>
    <div className="activity-search">
      <label className="session-search"><Search size={15}/><input type="search" aria-label="搜索活动" placeholder="搜索活动" value={query} onChange={event => setQuery(event.target.value)}/></label>
      <button className="btn-icon small" type="button" aria-label="新建分组" title="新建分组" aria-pressed={creatingGroup} onClick={() => setCreatingGroup(v => !v)}><FolderPlus size={15}/></button>
      <button className="btn-icon small" type="button" onClick={() => void refresh()} disabled={loading} aria-label="刷新" title="刷新"><RefreshCw size={14} className={loading ? 'spin' : undefined}/></button>
      <button className="btn-icon small" type="button" title="新建活动" aria-label="新建活动" onClick={core.newActivity}><SquarePen size={15}/></button>
    </div>
    {creatingGroup && <form className="activity-new-group" onSubmit={event => void submitNewGroup(event)} onKeyDown={event => {
      if (event.key === 'Escape') { event.stopPropagation(); setCreatingGroup(false); }
    }}>
      <div className="activity-rename">
        <input className="text-input" aria-label="新分组名称" placeholder="新分组名称（≤64 字符）" maxLength={64} autoFocus value={newGroupName}
          onChange={event => setNewGroupName(event.target.value)}/>
        <button className="btn-icon small" type="submit" disabled={!newGroupValid || batchBusy} aria-label="确认新建分组" title="确认新建分组"><Check size={14}/></button>
        <button className="btn-icon small" type="button" aria-label="取消新建分组" title="取消" onClick={() => setCreatingGroup(false)}><X size={14}/></button>
      </div>
      {newGroupCandidates.length > 0
        ? <label className="activity-new-group-target"><span>归入活动</span>
          <select className="activity-group-select" aria-label="归入新组的活动" value={effectiveNewGroupTarget} onChange={event => setNewGroupTarget(event.target.value)}>
            {newGroupCandidates.map(item => <option key={item.id} value={item.id}>{item.title || '未命名会话'}</option>)}
          </select>
        </label>
        : <small className="activity-new-group-hint">暂无可归入的活动，请先新建活动</small>}
    </form>}
    <div className="activity-filters">
      <div className="segmented activity-filter-tabs" role="group" aria-label="按状态筛选">
        {FILTERS.map(item => <button key={item.key} type="button" aria-pressed={filter === item.key} onClick={() => setFilter(item.key)}>{item.label}</button>)}
      </div>
      <div className="activity-view-tools">
        <button className="btn-icon small" type="button" aria-pressed={showArchived} aria-label={showArchived ? '返回活跃活动' : '查看已归档'}
          title={showArchived ? '返回活跃活动' : '查看已归档'} onClick={() => setShowArchived(v => !v)}><Archive size={14}/></button>
        <button className="btn-icon small" type="button" aria-pressed={viewMode === 'timeline'} aria-label="分组视图 / 时间线平铺"
          title="分组视图 / 时间线平铺" onClick={() => setViewMode(v => v === 'group' ? 'timeline' : 'group')}><Layers size={14}/></button>
        {viewMode === 'group' && <button className="btn-icon small" type="button" aria-label="全部折叠/展开" title="全部折叠/展开" onClick={toggleAllCollapsed}>
          {allCollapsed ? <ChevronsUpDown size={14}/> : <ChevronsDownUp size={14}/>}
        </button>}
      </div>
    </div>
    {showArchived && <div className="activity-archived-bar">
      <span>已归档 ({data.archivedTotal})</span>
      <button type="button" className="btn" disabled={batchBusy || data.archivedTotal === 0} onClick={() => void restoreAllArchived()}>全部恢复</button>
    </div>}
    {batchBusy && <div className="activity-batch-status" role="status"><RefreshCw size={12} className="spin"/>正在批量更新…</div>}
    <div className="activity-rows">
      {error && <ErrorBanner error={error} onClose={() => setError('')}/>}
      {isEmpty && <p className="empty">{loading ? '加载中…' : showArchived ? '暂无已归档活动' : '暂无活动'}</p>}
      {!isEmpty && (viewMode === 'timeline'
        ? data.timeline.map(entry => entry.kind === 'session' ? renderSession(entry.session) : renderCommand(entry.task))
        : data.namedGroups.length === 0
          ? <>{data.rows.map(renderSession)}{data.commandRows.map(renderCommand)}</>
          : <>
            {data.ungrouped && renderGroup(data.ungrouped)}
            {data.namedGroups.map(renderGroup)}
            {data.commandRows.length > 0 && <div className="activity-group activity-commands-group">
              <div className="activity-group-header">
                <button type="button" className="activity-group-toggle" aria-expanded={commandsExpanded} onClick={() => toggleGroup(COMMANDS_KEY, commandsExpanded)}>
                  {commandsExpanded ? <ChevronDown size={13}/> : <ChevronRight size={13}/>}
                  <strong className="ellipsis">命令</strong>
                  <span className="activity-group-count">({data.commandRows.length})</span>
                </button>
                <div className="activity-group-badges"><span className="act-badge" data-tone="running">{data.commandRows.length} 运行中</span></div>
              </div>
              {commandsExpanded && <div className="activity-group-items">{data.commandRows.map(renderCommand)}</div>}
            </div>}
          </>)}
    </div>
    {selected && <SummaryEditor session={selected} onClose={() => setSelected(null)}/>}
    {skillTarget && <SkillDialog key={skillTarget.id} session={sessions.find(s => s.id === skillTarget.id) ?? skillTarget} onClose={() => setSkillTarget(null)}/>}
  </section>;
}

interface GroupHeaderProps {
  group: GroupModel;
  expanded: boolean;
  archivedView: boolean;
  busy: boolean;
  onToggle(key: string, expanded: boolean): void;
  onRenameGroup(group: GroupModel, nextName: string): Promise<boolean>;
  onBatchPatch(targets: Session[], patch: SessionPatch): Promise<boolean>;
}

const GroupHeader = memo(function GroupHeader({ group, expanded, archivedView, busy, onToggle, onRenameGroup, onBatchPatch }: GroupHeaderProps) {
  const [renaming, setRenaming] = useState(false);
  const [draft, setDraft] = useState(group.name);
  const [saving, setSaving] = useState(false);

  const submitRename = async (event: FormEvent) => {
    event.preventDefault();
    if (saving) return;
    setSaving(true);
    const ok = await onRenameGroup(group, draft);
    setSaving(false);
    if (ok) setRenaming(false);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      setRenaming(false);
    }
  };

  if (renaming) {
    return <form className="activity-rename activity-group-rename" onSubmit={event => void submitRename(event)}>
      <input className="text-input" aria-label={`重命名分组 ${group.name}`} placeholder="新分组名称" maxLength={64} autoFocus disabled={saving}
        value={draft} onChange={event => setDraft(event.target.value)} onKeyDown={onKeyDown}/>
      <button className="btn-icon small" type="submit" disabled={saving || !validGroupName(draft)} aria-label="保存分组名" title="保存分组名"><Check size={14}/></button>
      <button className="btn-icon small" type="button" disabled={saving} aria-label="取消重命名分组" title="取消" onClick={() => setRenaming(false)}><X size={14}/></button>
    </form>;
  }

  return <div className="activity-group-header">
    <button type="button" className="activity-group-toggle" aria-expanded={expanded} onClick={() => onToggle(group.key, expanded)}>
      {expanded ? <ChevronDown size={13}/> : <ChevronRight size={13}/>}
      <strong className="ellipsis">{group.named ? group.name : '未分组'}</strong>
      <span className="activity-group-count">({group.sessions.length})</span>
    </button>
    <div className="activity-group-badges">
      {group.running > 0 && <span className="act-badge" data-tone="running">{group.running} 运行中</span>}
      {group.failed > 0 && <span className="act-badge" data-tone="failed">{group.failed} 失败</span>}
      {group.idle > 0 && <span className="act-badge" data-tone="idle">{group.idle} 空闲</span>}
    </div>
    <div className="activity-group-actions">
      {group.named && <button className="btn-icon small" type="button" disabled={busy} aria-label={`重命名分组 ${group.name}`} title="重命名分组"
        onClick={() => { setDraft(group.name); setRenaming(true); }}><Pencil size={12}/></button>}
      <button className="btn-icon small" type="button" disabled={busy}
        aria-label={`${archivedView ? '恢复' : '归档'}分组 ${group.named ? group.name : '未分组'}`}
        title={archivedView ? '取消整组归档' : '整组归档'}
        onClick={() => void onBatchPatch(group.allMembers, { archived: !archivedView })}>
        {archivedView ? <ArchiveRestore size={12}/> : <Archive size={12}/>}
      </button>
      {group.named && <button className="btn-icon small" type="button" disabled={busy} aria-label={`解散分组 ${group.name}`} title="解散分组（移出分组）"
        onClick={() => void onBatchPatch(group.allMembers, { group: '' })}><Ungroup size={12}/></button>}
    </div>
  </div>;
});

function SummaryEditor({ session, onClose }: { session: Session; onClose(): void }) {
  const { client, sessions, refreshSessions, upsertSession } = useCore();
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
      const updated = await client.updateSummary(session.id, text, base);
      upsertSession?.(updated);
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
      {error && <ErrorBanner error={error} />}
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
