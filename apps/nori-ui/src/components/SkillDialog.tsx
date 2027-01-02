import { useEffect, useMemo, useState } from 'react';
import { RefreshCw, Save, Search } from 'lucide-react';
import { FloatingWindow } from './FloatingWindow';
import { ErrorBanner } from './ErrorBanner';
import { useCore } from '../core';
import type { Session, SkillInfo } from '../plugin-api';

export function SkillDialog({ session, onClose }: { session: Session; onClose(): void }) {
  const { client, upsertSession } = useCore();
  const [skills, setSkills] = useState<SkillInfo[] | null>(null);
  const [loading, setLoading] = useState(true);
  const [query, setQuery] = useState('');
  const [checked, setChecked] = useState<Set<string>>(() => new Set((session.skills ?? []).filter(Boolean)));
  const [error, setError] = useState('');
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let active = true;
    client.listSkills().then(list => {
      if (!active) return;
      setSkills(Array.isArray(list) ? list : []);
      setError('');
    }, reason => {
      if (active) setError(message(reason));
    }).finally(() => {
      if (active) setLoading(false);
    });
    return () => { active = false; };
  }, [client]);

  const resident = useMemo(() => (skills ?? []).filter(skill => skill.default_enabled), [skills]);
  const options = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (skills ?? [])
      .filter(skill => !skill.default_enabled)
      .filter(skill => !q || [skill.name, skill.description, skill.id].some(value => (value ?? '').toLowerCase().includes(q)))
      .sort((a, b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  }, [skills, query]);

  const toggle = (id: string) => {
    setChecked(prev => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id); else next.add(id);
      return next;
    });
  };

  const save = async () => {
    if (saving) return;
    setSaving(true);
    setError('');
    try {
      const updated = await client.patchSession(session.id, { skills: [...checked] });
      upsertSession?.(updated);
      onClose();
    } catch (reason) {
      setError(message(reason));
      setSaving(false);
    }
  };

  return <FloatingWindow title={`Skills · ${session.title || '未命名会话'}`} className="skill-dialog" onClose={onClose}>
    <div className="skill-dialog-body">
      <div className="skill-dialog-sub ellipsis" title={session.workspace}>{session.workspace}</div>
      {resident.length > 0 && <div className="skill-resident" role="note">
        常驻 Skill 默认对所有活动生效：{resident.map(skill => skill.name || skill.id).join('、')}
      </div>}
      <label className="session-search skill-search">
        <Search size={14}/>
        <input type="search" aria-label="搜索 Skill" placeholder="搜索 Skill 名称、描述或 ID" value={query} onChange={event => setQuery(event.target.value)}/>
      </label>
      {error && <ErrorBanner error={error} onClose={() => setError('')}/>}
      <div className="skill-list" role="group" aria-label="按需 Skills">
        {loading && <p className="empty">加载 Skills…</p>}
        {!loading && options.length === 0 && <p className="empty">暂无匹配的按需 Skill</p>}
        {options.map(skill => <label className="skill-option" key={skill.id}>
          <input type="checkbox" checked={checked.has(skill.id)} disabled={saving} onChange={() => toggle(skill.id)}/>
          <div className="skill-option-main">
            <div className="skill-option-head">
              <strong className="ellipsis">{skill.name || skill.id.split(':').pop()}</strong>
              <code className="ellipsis" title={skill.id}>{skill.id}</code>
            </div>
            {skill.description && <small className="ellipsis" title={skill.description}>{skill.description}</small>}
            {skill.tools.length > 0 && <small className="skill-tools ellipsis" title={skill.tools.join(', ')}>{skill.tools.length} 个工具：{skill.tools.join(', ')}</small>}
          </div>
        </label>)}
      </div>
      <footer className="skill-dialog-footer">
        <span>已选 {checked.size} 项</span>
        <button type="button" className="btn" onClick={onClose} disabled={saving}>取消</button>
        <button type="button" className="btn primary" onClick={() => void save()} disabled={saving || loading || !skills}>
          {saving ? <RefreshCw size={14} className="spin"/> : <Save size={14}/>}保存
        </button>
      </footer>
    </div>
  </FloatingWindow>;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
