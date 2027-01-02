import { memo, useId, useState, type FormEvent, type KeyboardEvent } from 'react';
import { Archive, ArchiveRestore, Check, FileText, FolderInput, Pencil, Square, Tags, Trash2, X } from 'lucide-react';
import type { BackgroundTaskInfo } from '../api';
import type { Session } from '../plugin-api';

export interface SessionPatch {
  group?: string;
  archived?: boolean;
  skills?: string[];
}

const TIME_FORMAT = new Intl.DateTimeFormat('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });
const STATUS_LABEL: Record<string, string> = { running: '运行中', failed: '失败', idle: '空闲' };

export function formatActivityTime(ms: number): string {
  return TIME_FORMAT.format(ms);
}

export function validGroupName(name: string): boolean {
  const trimmed = name.trim();
  return trimmed.length > 0 && trimmed.length <= 64 && !trimmed.includes('\n') && !trimmed.includes('\r');
}

export interface ActivityItemProps {
  session: Session;
  selected: boolean;
  allGroups: string[];
  busy: boolean;
  onOpen(session: Session): void;
  onSummary(session: Session): void;
  onSkills(session: Session): void;
  onPatch(id: string, patch: SessionPatch): Promise<boolean>;
  onRename(id: string, title: string): Promise<boolean>;
  onDelete(id: string): Promise<void>;
}

function ActivityItemView({ session, selected, allGroups, busy, onOpen, onSummary, onSkills, onPatch, onRename, onDelete }: ActivityItemProps) {
  const listId = useId();
  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState(session.title);
  const [editingGroup, setEditingGroup] = useState(false);
  const [groupDraft, setGroupDraft] = useState(session.group ?? '');
  const [confirming, setConfirming] = useState(false);
  const [saving, setSaving] = useState(false);
  const skills = session.skills ?? [];

  const startTitle = () => {
    setGroupDraft(session.group ?? '');
    setEditingGroup(false);
    setConfirming(false);
    setTitleDraft(session.title);
    setEditingTitle(true);
  };
  const startGroup = () => {
    setEditingTitle(false);
    setConfirming(false);
    setGroupDraft(session.group ?? '');
    setEditingGroup(true);
  };

  const submitTitle = async (event: FormEvent) => {
    event.preventDefault();
    const title = titleDraft.trim();
    if (!title || saving) return;
    setSaving(true);
    const ok = await onRename(session.id, title);
    setSaving(false);
    if (ok) setEditingTitle(false);
  };

  const submitGroup = async (event: FormEvent) => {
    event.preventDefault();
    const group = groupDraft.trim();
    if ((group !== '' && !validGroupName(group)) || saving) return;
    setSaving(true);
    const ok = await onPatch(session.id, { group });
    setSaving(false);
    if (ok) setEditingGroup(false);
  };

  const esc = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      setEditingTitle(false);
      setEditingGroup(false);
    }
  };

  return <div
    className="activity-item activity-card"
    data-selected={selected}
    onContextMenu={event => {
      if (event.target instanceof HTMLInputElement) return;
      event.preventDefault();
      onSummary(session);
    }}
  >
    {editingTitle
      ? <form className="activity-rename activity-item-edit" onSubmit={event => void submitTitle(event)}>
        <input className="text-input" aria-label="会话标题" autoFocus maxLength={200} disabled={saving}
          value={titleDraft} onChange={event => setTitleDraft(event.target.value)} onKeyDown={esc}/>
        <button className="btn-icon small" type="submit" disabled={saving || !titleDraft.trim()} aria-label="保存标题" title="保存标题"><Check size={14}/></button>
        <button className="btn-icon small" type="button" disabled={saving} aria-label="取消重命名" title="取消" onClick={() => setEditingTitle(false)}><X size={14}/></button>
      </form>
      : <div className="activity-item-line1">
        <i className="status-dot" data-status={session.status}/>
        <button type="button" className="activity-title" aria-current={selected ? 'page' : undefined}
          title={session.group ? `${session.title}\n分组：${session.group}` : session.title} onClick={() => onOpen(session)}>
          <strong className="ellipsis">{session.title || '未命名会话'}</strong>
        </button>
        <time dateTime={new Date(session.updated_at_ms).toISOString()}>{formatActivityTime(session.updated_at_ms)}</time>
      </div>}
    {editingGroup
      ? <form className="activity-rename activity-item-edit" onSubmit={event => void submitGroup(event)}>
        <input className="text-input" list={listId} aria-label="所属分组" placeholder="分组名（留空清除）" autoFocus disabled={saving}
          value={groupDraft} onChange={event => setGroupDraft(event.target.value)} onKeyDown={esc}/>
        <datalist id={listId}>{allGroups.map(name => <option key={name} value={name}/>)}</datalist>
        <button className="btn-icon small" type="submit" disabled={saving || (groupDraft.trim() !== '' && !validGroupName(groupDraft))} aria-label="保存分组" title="保存分组"><Check size={14}/></button>
        <button className="btn-icon small" type="button" disabled={saving} aria-label="取消改组" title="取消" onClick={() => setEditingGroup(false)}><X size={14}/></button>
      </form>
      : confirming
        ? <div className="activity-item-line2 activity-confirm-row">
          <span className="activity-kind" data-kind="session">会话</span>
          <span className="activity-confirm-text ellipsis">确认删除该活动？</span>
          <button type="button" className="btn danger confirm" onClick={() => { setConfirming(false); void onDelete(session.id); }}>确认删除</button>
          <button type="button" className="btn-icon small" aria-label="取消删除" title="取消" onClick={() => setConfirming(false)}><X size={14}/></button>
        </div>
        : <div className="activity-item-line2">
          <span className="activity-kind" data-kind="session">会话</span>
          <span className={`activity-meta ellipsis${session.last_error ? ' error' : ''}`} title={session.last_error ?? session.workspace}>
            {session.last_error || session.workspace || STATUS_LABEL[session.status]}
          </span>
          <button type="button" className="skill-capsule" data-active={skills.length > 0}
            title={skills.length ? `已挂载 Skills：${skills.join(', ')}` : '添加 / 编辑 Skills'}
            aria-label={`编辑 Skills ${session.title}`} onClick={() => onSkills(session)}>
            <Tags size={11}/><span>{skills.length ? `${skills.length}技能` : 'Skill'}</span>
          </button>
          <div className="activity-card-actions">
            <button type="button" className="btn-icon small" aria-label={`活动简介 ${session.title}`} title="活动简介" onClick={() => onSummary(session)}><FileText size={13}/></button>
            <button type="button" className="btn-icon small" aria-label={`改组 ${session.title}`} title="修改分组" onClick={startGroup}><FolderInput size={13}/></button>
            <button type="button" className="btn-icon small" disabled={busy} aria-label={`${session.archived ? '恢复' : '归档'} ${session.title}`}
              title={session.archived ? '取消归档' : '归档活动'} onClick={() => void onPatch(session.id, { archived: !session.archived })}>
              {session.archived ? <ArchiveRestore size={13}/> : <Archive size={13}/>}
            </button>
            {session.status !== 'running' && <button type="button" className="btn-icon small" aria-label={`重命名 ${session.title}`} title="重命名" onClick={startTitle}><Pencil size={12}/></button>}
            {session.status !== 'running' && <button type="button" className="btn-icon small" aria-label={`删除 ${session.title}`} title="删除" onClick={() => setConfirming(true)}><Trash2 size={12}/></button>}
          </div>
        </div>}
  </div>;
}

function sameSession(a: Session, b: Session): boolean {
  return a.id === b.id
    && a.title === b.title
    && a.status === b.status
    && a.updated_at_ms === b.updated_at_ms
    && a.summary === b.summary
    && a.workspace === b.workspace
    && a.last_error === b.last_error
    && a.group === b.group
    && Boolean(a.archived) === Boolean(b.archived)
    && (a.skills ?? []).join('\u0000') === (b.skills ?? []).join('\u0000');
}

export const ActivityItem = memo(ActivityItemView, (prev, next) =>
  prev.selected === next.selected
  && prev.busy === next.busy
  && prev.allGroups === next.allGroups
  && prev.onOpen === next.onOpen
  && prev.onSummary === next.onSummary
  && prev.onSkills === next.onSkills
  && prev.onPatch === next.onPatch
  && prev.onRename === next.onRename
  && prev.onDelete === next.onDelete
  && sameSession(prev.session, next.session));

export const CommandItem = memo(function CommandItemView({ task, selected, onOpen, onStop }: {
  task: BackgroundTaskInfo;
  selected: boolean;
  onOpen(id: string): void;
  onStop(id: string): void;
}) {
  return <div className="activity-item activity-card activity-command-card" data-selected={selected}>
    <div className="activity-item-line1">
      <i className="status-dot" data-status="running"/>
      <button type="button" className="activity-title" aria-current={selected ? 'page' : undefined}
        title={task.label ? `${task.label}\n${task.command}` : task.command} onClick={() => onOpen(task.id)}>
        <strong className="ellipsis">{task.label || task.command}</strong>
      </button>
      <time dateTime={new Date(task.started_ms).toISOString()}>{formatActivityTime(task.started_ms)}</time>
    </div>
    <div className="activity-item-line2">
      <span className="activity-kind" data-kind="command">命令</span>
      <span className="activity-meta ellipsis" title={task.command}>{task.label ? task.command : task.workspace}</span>
      <div className="activity-card-actions">
        <button type="button" className="btn-icon small" aria-label={`停止命令 ${task.label || task.id}`} title="停止命令" onClick={() => onStop(task.id)}><Square size={12}/></button>
      </div>
    </div>
  </div>;
});
