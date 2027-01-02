import { useMemo, useState, type FormEvent } from 'react';
import { Archive, ArchiveRestore, Eraser, Save } from 'lucide-react';
import { FloatingWindow } from './FloatingWindow';
import { ErrorBanner } from './ErrorBanner';
import { WorkspacePicker } from './WorkspacePicker';
import { ModelPicker } from './ModelPicker';
import { SkillPicker } from './SkillPicker';
import { validGroupName } from './ActivityItem';
import { useCore } from '../core';
import type { Session } from '../plugin-api';

export function SessionControlDialog({ session, onClose }: { session: Session; onClose(): void }) {
  const { client, sessions, runtime, models, upsertSession, refreshSessions } = useCore();
  const [groupInput, setGroupInput] = useState(session.group ?? '');
  const [skillsInput, setSkillsInput] = useState<string[]>(() => [...(session.skills ?? [])]);
  const [titleInput, setTitleInput] = useState(session.title ?? '');
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [error, setError] = useState('');
  const [savedNote, setSavedNote] = useState('');

  const groupOptions = useMemo(() => [...new Set(
    sessions.filter(s => !s.profile && (s.group ?? '').trim()).map(s => (s.group ?? '').trim()),
  )].sort((a, b) => a.localeCompare(b)), [sessions]);

  const currentModelId = session.model_override?.model ?? runtime?.settings.model ?? runtime?.default_model ?? '';
  const currentModelLabel = models.find(model => model.id === currentModelId)?.label || currentModelId || '默认模型';

  const runPatch = async (key: string, patch: Parameters<typeof client.patchSession>[1], after?: (updated: Session) => void): Promise<boolean> => {
    if (busyKey) return false;
    setBusyKey(key);
    setError('');
    setSavedNote('');
    try {
      const updated = await client.patchSession(session.id, patch);
      upsertSession?.(updated);
      after?.(updated);
      setSavedNote('已保存');
      return true;
    } catch (reason) {
      setError(message(reason));
      return false;
    } finally {
      setBusyKey(null);
    }
  };

  const saveGroup = (value: string) => {
    const group = value.trim();
    if (group !== '' && !validGroupName(group)) {
      setError('分组名需为 1–64 个字符，且不能包含换行');
      return;
    }
    void runPatch('group', { group }, updated => setGroupInput(updated.group ?? ''));
  };

  const saveTitle = (event: FormEvent) => {
    event.preventDefault();
    const title = titleInput.trim();
    if (!title || session.status === 'running') return;
    void runPatch('title', { title }, updated => setTitleInput(updated.title ?? ''));
  };

  const toggleArchive = () => {
    void runPatch('archive', { archived: !session.archived });
  };

  const changeWorkspace = async (path: string | undefined) => {
    if (!path || busyKey) return;
    setBusyKey('workspace');
    setError('');
    try {
      const updated = await client.updateWorkspace(session.id, path);
      upsertSession?.(updated);
      setSavedNote('已保存');
    } catch (reason) {
      setError(message(reason));
    } finally {
      setBusyKey(null);
    }
  };

  return <FloatingWindow title="会话控制" className="session-control-dialog" onClose={onClose}>
    <div className="sc-body">
      <div className="sc-subtitle ellipsis" title={session.title}>{session.title || '未命名会话'}</div>
      {error && <ErrorBanner error={error} onClose={() => setError('')}/>}
      {savedNote && !error && <div className="sc-saved-note" role="status">{savedNote}</div>}

      <section className="sc-section" aria-label="分组控制">
        <div className="sc-section-head"><h2>所属分组</h2><span>当前：{session.group || '未分组'}</span></div>
        <form className="sc-inline-form" onSubmit={event => { event.preventDefault(); saveGroup(groupInput); }}>
          <input className="text-input" list="sc-group-options" aria-label="会话分组" placeholder="输入分组名（留空清除）"
            value={groupInput} maxLength={128} disabled={busyKey !== null}
            onChange={event => setGroupInput(event.target.value)}/>
          <datalist id="sc-group-options">{groupOptions.map(name => <option key={name} value={name}/>)}</datalist>
          <button type="submit" className="btn primary" disabled={busyKey !== null}><Save size={14}/>保存分组</button>
          <button type="button" className="btn" disabled={busyKey !== null} onClick={() => { setGroupInput(''); void runPatch('group', { group: '' }); }}>
            <Eraser size={14}/>清除分组
          </button>
        </form>
      </section>

      <section className="sc-section" aria-label="标题控制">
        <div className="sc-section-head"><h2>会话标题</h2>{session.status === 'running' && <span>运行中不可修改标题</span>}</div>
        <form className="sc-inline-form" onSubmit={saveTitle}>
          <input className="text-input" aria-label="修改会话标题" value={titleInput} maxLength={200}
            disabled={busyKey !== null || session.status === 'running'} onChange={event => setTitleInput(event.target.value)}/>
          <button type="submit" className="btn" disabled={busyKey !== null || session.status === 'running' || !titleInput.trim()}>保存标题</button>
        </form>
      </section>

      <section className="sc-section" aria-label="Skills 装配">
        <div className="sc-section-head"><h2>Skills 装配</h2><span>当前挂载 {(session.skills ?? []).length} 项</span></div>
        <SkillPicker selected={skillsInput} onChange={setSkillsInput} disabled={busyKey !== null} running={session.status === 'running'}/>
        <div className="sc-section-actions">
          <button type="button" className="btn primary" disabled={busyKey !== null}
            onClick={() => void runPatch('skills', { skills: skillsInput }, updated => setSkillsInput([...(updated.skills ?? [])]))}>
            保存 Skills
          </button>
        </div>
      </section>

      <section className="sc-section" aria-label="归档控制">
        <div className="sc-section-head"><h2>归档状态</h2><span>{session.archived ? '已归档' : '活跃中'}</span></div>
        <div className="sc-section-actions">
          <button type="button" className="btn" disabled={busyKey !== null} onClick={toggleArchive}>
            {session.archived ? <><ArchiveRestore size={14}/>取消归档</> : <><Archive size={14}/>归档会话</>}
          </button>
          {session.archived && <small className="sc-hint">归档后可在「活动」面板的「已归档」视图中恢复。</small>}
        </div>
      </section>

      <section className="sc-section" aria-label="工作区与模型">
        <div className="sc-section-head"><h2>工作区与模型</h2></div>
        <div className="sc-kv">
          <span className="sc-kv-label">工作区</span>
          <div className="sc-kv-value">
            <WorkspacePicker value={session.workspace} onChange={path => void changeWorkspace(path)}/>
            {busyKey === 'workspace' && <small className="sc-hint">保存工作区…</small>}
          </div>
        </div>
        <div className="sc-kv">
          <span className="sc-kv-label">当前模型</span>
          <div className="sc-kv-value sc-model-value">
            <span className="sc-model-id ellipsis" title={currentModelId}>{currentModelLabel}</span>
            <ModelPicker label="会话" local={session.model_override} disabled={busyKey !== null}
              onLocalChange={async next => {
                setBusyKey('model');
                setError('');
                try {
                  const updated = await client.setSessionModel(session.id, next);
                  upsertSession?.(updated);
                  await refreshSessions().catch(() => undefined);
                } catch (reason) {
                  setError(message(reason));
                } finally {
                  setBusyKey(null);
                }
              }}/>
          </div>
        </div>
        {session.model_override?.model && <small className="sc-hint">此活动已单独指定模型；点右侧重置图标可恢复跟随默认模型。</small>}
      </section>

      <div className="sc-footer">
        <button type="button" className="btn" onClick={onClose}>完成</button>
      </div>
    </div>
  </FloatingWindow>;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
