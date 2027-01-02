import { useCallback, useEffect, useId, useMemo, useState } from 'react';
import { ChevronDown, ChevronUp, RefreshCw, Search } from 'lucide-react';
import { useCore } from '../core';
import type { BridgeClient } from '../api';
import type { SkillInfo } from '../plugin-api';
import { ErrorBanner } from './ErrorBanner';

const SKILL_DETAIL_TTL_MS = 30_000;
const detailCache = new Map<string, { detail: SkillInfo & { prompt: string }; expiresAt: number }>();
const detailInflight = new Map<string, Promise<SkillInfo & { prompt: string }>>();

function loadSkillDetail(client: BridgeClient, id: string): Promise<SkillInfo & { prompt: string }> {
  const cached = detailCache.get(id);
  if (cached) {
    if (Date.now() < cached.expiresAt) return Promise.resolve(cached.detail);
    detailCache.delete(id);
  }
  const pending = detailInflight.get(id);
  if (pending) return pending;
  const request = client.getSkill(id).then(detail => {
    detailCache.set(id, { detail, expiresAt: Date.now() + SKILL_DETAIL_TTL_MS });
    detailInflight.delete(id);
    return detail;
  }, reason => {
    detailInflight.delete(id);
    throw reason;
  });
  detailInflight.set(id, request);
  return request;
}

export function useSkillCatalog(enabled = true) {
  const { client } = useCore();
  const [skills, setSkills] = useState<SkillInfo[] | null>(null);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState('');

  const reload = useCallback(async () => {
    if (!enabled) return;
    setLoading(true);
    try {
      const list = await client.listSkills();
      setSkills(Array.isArray(list) ? list : []);
      setError('');
    } catch (reason) {
      setError(message(reason));
    } finally {
      setLoading(false);
    }
  }, [client, enabled]);

  useEffect(() => { if (enabled) void reload(); }, [reload, enabled]);
  return { skills, loading, error, reload };
}

export interface SkillPickerProps {
  selected: string[];
  onChange(next: string[]): void;
  disabled?: boolean;
  running?: boolean;
}

export function SkillPicker({ selected, onChange, disabled = false, running = false }: SkillPickerProps) {
  const { client } = useCore();
  const { skills, loading, error: catalogError, reload } = useSkillCatalog();
  const [loadError, setLoadError] = useState(catalogError);
  useEffect(() => { setLoadError(catalogError); }, [catalogError]);
  const [query, setQuery] = useState('');
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  const [details, setDetails] = useState<Record<string, SkillInfo & { prompt: string }>>({});
  const [detailLoading, setDetailLoading] = useState<Record<string, boolean>>({});
  const [detailErrors, setDetailErrors] = useState<Record<string, string>>({});
  const [actionError, setActionError] = useState('');
  const listId = useId();

  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const resident = useMemo(() => (skills ?? []).filter(skill => skill.default_enabled), [skills]);
  const residentChars = useMemo(() => resident.reduce((sum, skill) => sum + (skill.prompt_chars || 0), 0), [resident]);
  const options = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (skills ?? [])
      .filter(skill => !skill.default_enabled)
      .filter(skill => !q || [skill.name, skill.description, skill.id].some(value => (value ?? '').toLowerCase().includes(q)))
      .sort((a, b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  }, [skills, query]);

  const promptChars = useMemo(() => {
    const byId = new Map((skills ?? []).map(skill => [skill.id, skill]));
    return selected.reduce((sum, id) => sum + (byId.get(id)?.prompt_chars ?? 0), 0);
  }, [skills, selected]);

  const toggle = (id: string) => {
    if (disabled) return;
    if (selectedSet.has(id)) onChange(selected.filter(item => item !== id));
    else onChange([...selected, id]);
  };

  const togglePreview = async (id: string) => {
    setActionError('');
    if (expanded.has(id)) {
      setExpanded(prev => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
      return;
    }
    setExpanded(prev => new Set(prev).add(id));
    if (detailLoading[id]) return;
    setDetailLoading(prev => ({ ...prev, [id]: true }));
    setDetailErrors(prev => ({ ...prev, [id]: '' }));
    try {
      const detail = await loadSkillDetail(client, id);
      setDetails(prev => ({ ...prev, [id]: detail }));
    } catch (reason) {
      setDetailErrors(prev => ({ ...prev, [id]: message(reason) }));
    } finally {
      setDetailLoading(prev => ({ ...prev, [id]: false }));
    }
  };

  return <div className="skill-picker">
    {resident.length > 0 && <div className="skill-resident" role="note">
      常驻 Skill（{resident.map(skill => skill.name || skill.id).join('、')}）默认自动生效，无需勾选
      {residentChars > 0 ? ` · 常驻提示词约 ${residentChars} 字符` : ''}
    </div>}
    {running && <div className="skill-runtime-hint" role="status">当前会话运行中：Skills 修改将在下一次模型调用生效</div>}
    <label className="session-search skill-search">
      <Search size={14}/>
      <input type="search" aria-label="搜索 Skill" placeholder="搜索 Skill 名称、描述或 ID" value={query} onChange={event => setQuery(event.target.value)}/>
    </label>
    {(loadError || actionError) && <ErrorBanner error={loadError || actionError} onClose={() => { setLoadError(''); setActionError(''); }}/>}
    {!loading && skills === null && <button type="button" className="btn small" onClick={() => void reload()}><RefreshCw size={13}/>重试</button>}
    <div className="skill-list" role="group" aria-label="按需 Skills">
      {loading && <p className="empty">加载 Skills…</p>}
      {!loading && !loadError && skills !== null && options.length === 0 && <p className="empty">暂无匹配的按需 Skill</p>}
      {options.map(skill => {
        const isOpen = expanded.has(skill.id);
        const detail = details[skill.id];
        const panelId = `${listId}-${skill.id.replace(/[^a-zA-Z0-9_-]/g, '_')}`;
        return <div className="skill-option" key={skill.id}>
          <div className="skill-option-row">
            <label className="skill-option-check">
              <input type="checkbox" checked={selectedSet.has(skill.id)} disabled={disabled} onChange={() => toggle(skill.id)}/>
              <div className="skill-option-main">
                <div className="skill-option-head">
                  <strong className="ellipsis">{skill.name || skill.id.split(':').pop()}</strong>
                  <code className="ellipsis" title={skill.id}>{skill.id}</code>
                </div>
                {skill.description && <small className="skill-desc" title={skill.description}>{skill.description}</small>}
                <small className="skill-tools ellipsis" title={skill.tools.join(', ')}>
                  {skill.tools.length} 个工具{skill.tools.length ? `：${skill.tools.join(', ')}` : ''} · 提示词约 {skill.prompt_chars ?? 0} 字符
                </small>
              </div>
            </label>
            <button type="button" className="btn small skill-preview-btn" aria-expanded={isOpen} aria-controls={panelId}
              disabled={disabled || detailLoading[skill.id]} onClick={() => void togglePreview(skill.id)}>
              {detailLoading[skill.id] ? <RefreshCw size={12} className="spin"/> : isOpen ? <ChevronUp size={13}/> : <ChevronDown size={13}/>}
              {isOpen ? '收起正文' : '查看正文'}
            </button>
          </div>
          {isOpen && <div className="skill-prompt-panel" id={panelId}>
            {detailLoading[skill.id] && <p className="empty">加载 Skill 正文…</p>}
            {detailErrors[skill.id] && <ErrorBanner error={detailErrors[skill.id]} onClose={() => setDetailErrors(prev => ({ ...prev, [skill.id]: '' }))}/>}
            {!detailLoading[skill.id] && !detailErrors[skill.id] && detail && <>
              <div className="skill-prompt-tools">注入工具（{detail.tools.length}）：{detail.tools.length ? detail.tools.join(', ') : '无'}</div>
              <pre className="skill-prompt-pre">{detail.prompt}</pre>
            </>}
          </div>}
        </div>;
      })}
    </div>
    <div className="skill-picker-summary" role="status">
      已选 {selected.length} 项按需 Skill · 提示词规模约 {promptChars} 字符
    </div>
  </div>;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
