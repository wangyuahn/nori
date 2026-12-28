import { useEffect, useMemo, useRef, useState } from 'react';
import { Brain, Check, ChevronDown, Cpu, RotateCcw, Search } from 'lucide-react';
import { useCore } from '../core';
import type { ModelSelection } from '../plugin-api';
import type { ModelOption } from '../api';

// Effort levels are shown verbatim in English (low/medium/high/xhigh/max/ultra/persistent...), never translated.
const DEFAULT_EFFORTS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'];
const PLUGIN_MODEL_PREFIX = 'plugin://providers/';

interface Props {
  label?: string;
  profile?: string;
  local?: ModelSelection;
  onLocalChange?: (selection: ModelSelection | null) => Promise<void>;
  disabled?: boolean;
}

/** Split a model option into its exact model ID/name and its provider name (for dropdown annotation only). */
function splitModelLabel(m?: ModelOption): { model: string; provider: string } {
  if (!m) return { model: '', provider: '' };
  const label = m.label || m.id;
  const sep = label.lastIndexOf(' · ');
  const provider = sep > 0 ? label.slice(0, sep) : '';
  const fromLabel = sep > 0 ? label.slice(sep + 3) : label;
  let fromId = '';
  if (m.id.startsWith(PLUGIN_MODEL_PREFIX)) {
    const rest = m.id.slice(PLUGIN_MODEL_PREFIX.length);
    const slash = rest.indexOf('/');
    if (slash >= 0) fromId = rest.slice(slash + 1);
  }
  return { model: fromId || fromLabel || m.id, provider };
}

export function ModelPicker({label='',profile,local,onLocalChange,disabled}:Props) {
  const { runtime,models,updateSettings } = useCore();
  const [saving,setSaving] = useState(false);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const [pos, setPos] = useState<{left:number; width:number; maxHeight:number; top?:number; bottom?:number}|null>(null);
  const [hoverTip, setHoverTip] = useState<{ text: string; left: number; top?: number; bottom?: number } | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  // Never early-return before hooks: runtime transitions null -> loaded on mount, and hook order must be stable.
  const settings = runtime?.settings ?? null;
  const personal = profile && runtime?.profiles[profile]?.independent_model ? profile : null;
  const override = personal ? settings?.profile_models?.[personal] : local;
  const selection = override ?? settings;
  const model = (selection?.model ?? runtime?.default_model ?? '') || '';
  const option = models.find(m=>m.id===model);
  const efforts = option?.efforts ?? DEFAULT_EFFORTS;
  const effort = selection?.reasoning_effort ?? '';
  const currentParts = option ? splitModelLabel(option) : { model: model ? model.replace(PLUGIN_MODEL_PREFIX, '').split('/').slice(1).join('/') || model : '', provider: '' };
  const modelTitle = option
    ? `${option.label}${option.context ? ` · ${option.context.toLocaleString()} tokens` : ''}${describeModalities(option)}`
    : model ? `当前模型 ID：${model}（不在当前服务商模型列表中）` : '未配置模型';
  const locked = saving || disabled;

  // Concise explanation shown ONLY on hover over a disabled effort control (nothing shown otherwise).
  const effortDisabledReason = saving
    ? '正在保存设置，请稍候…'
    : locked
      ? '正在生成回复，本轮结束后可修改思考强度'
      : !model
        ? '尚未选择模型：请先选择模型再设置思考强度'
        : (!efforts.length && !effort)
          ? '当前模型未配置思考档位：可在「设置 → 模型服务商 → 模型参数」中勾选'
          : '';
  const effortDisabled = Boolean(effortDisabledReason);

  // Hide hover tooltip if control becomes enabled / selection changes.
  useEffect(() => { setHoverTip(null); }, [model, effortDisabled]);

  function showEffortHoverTip(e: React.MouseEvent<HTMLElement>) {
    if (!effortDisabled) return;
    const r = e.currentTarget.getBoundingClientRect();
    const vw = window.innerWidth, vh = window.innerHeight;
    const left = Math.max(12, Math.min(r.left, vw - 312));
    if (r.top > 120) setHoverTip({ text: effortDisabledReason, left, bottom: vh - r.top + 6 });
    else setHoverTip({ text: effortDisabledReason, left, top: r.bottom + 6 });
  }

  function computePos() {
    const btn = triggerRef.current;
    if (!btn) return null;
    const rect = btn.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const width = Math.max(280, Math.min(Math.max(rect.width, 360), vw - 24));
    const left = Math.max(12, Math.min(rect.left, vw - width - 12));
    const gap = 6;
    const belowSpace = vh - rect.bottom - 12 - gap;
    const aboveSpace = rect.top - 12 - gap;
    const preferAbove = belowSpace < 220 && aboveSpace > belowSpace;
    const maxHeight = Math.max(160, Math.min(420, preferAbove ? aboveSpace : belowSpace));
    return preferAbove
      ? { left, width, bottom: vh - rect.top + gap, maxHeight }
      : { left, width, top: rect.bottom + gap, maxHeight };
  }

  const filteredModels = useMemo(() => {
    const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (!terms.length) return models;
    return models.filter(m => {
      const parts = splitModelLabel(m);
      const hay = `${parts.model} ${parts.provider} ${m.id}`.toLowerCase();
      return terms.every(t => hay.includes(t));
    });
  }, [models, query]);

  useEffect(() => {
    if (!pickerOpen) return;
    searchRef.current?.focus({ preventScroll: true });
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) setPickerOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing && e.keyCode !== 229) {
        e.preventDefault();
        e.stopPropagation();
        setPickerOpen(false);
        triggerRef.current?.focus({ preventScroll: true });
      }
    };
    // Prevent an enclosing settings <dialog> from also closing on Escape.
    const onCancelCapture = (e: Event) => {
      e.preventDefault();
      e.stopPropagation();
      setPickerOpen(false);
      triggerRef.current?.focus({ preventScroll: true });
    };
    const reposition = () => setPos(computePos());
    window.addEventListener('scroll', reposition, true);
    window.addEventListener('resize', reposition);
    document.addEventListener('mousedown', onPointerDown, true);
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('cancel', onCancelCapture, true);
    return () => {
      window.removeEventListener('scroll', reposition, true);
      window.removeEventListener('resize', reposition);
      document.removeEventListener('mousedown', onPointerDown, true);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('cancel', onCancelCapture, true);
    };
  }, [pickerOpen]);

  useEffect(() => {
    if (!pickerOpen) return;
    listRef.current?.querySelector(`[data-index="${activeIndex}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [activeIndex, pickerOpen, query]);

  const pickModel = async (id: string) => {
    setPickerOpen(false);
    triggerRef.current?.focus({ preventScroll: true });
    const allowed = models.find(m=>m.id===id)?.efforts;
    await save({ model: id, reasoning_effort: allowed && !allowed.includes(effort) ? null : selection?.reasoning_effort ?? null });
  };

  const save = async (next: ModelSelection | null) => {
    if (!settings) return;
    setSaving(true);
    try {
      if (personal) {
        const values = {...settings.profile_models};
        if (next) values[personal] = next; else delete values[personal];
        await updateSettings({profile_models:values});
      } else if (onLocalChange && !profile) await onLocalChange(next);
      else if (next) await updateSettings(next);
    } finally { setSaving(false); }
  };

  const popStyle = pos
    ? { left: pos.left, width: pos.width, maxHeight: pos.maxHeight, ...(pos.top !== undefined ? { top: pos.top } : { bottom: pos.bottom }) }
    : { visibility: 'hidden' as const };

  if (!runtime || !settings) return null;
  return <div className="model-picker" ref={rootRef}>
    <div className="composer-model model-field" title={modelTitle}>
      <Cpu size={15}/>
      <button type="button" ref={triggerRef} className="model-trigger" aria-haspopup="listbox" aria-expanded={pickerOpen}
        aria-label={`${label}模型`} onClick={() => {
          if (locked) return;
          const next = !pickerOpen;
          if (next) { setQuery(''); setActiveIndex(Math.max(0, models.findIndex(m => m.id === model))); setPos(computePos()); }
          setPickerOpen(next);
        }}>
        <span className="model-trigger-name">{currentParts.model || '选择模型'}</span>
        <ChevronDown size={14} className="model-trigger-chevron"/>
      </button>
      {pickerOpen && <div className="model-pop" style={popStyle}>
        <div className="model-pop-search">
          <Search size={13}/>
          <input ref={searchRef} value={query} placeholder="搜索模型名或厂商…" aria-label="搜索模型"
            onChange={e => { setQuery(e.target.value); setActiveIndex(0); }}
            onKeyDown={e => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === 'ArrowDown') { e.preventDefault(); setActiveIndex(i => filteredModels.length ? (i + 1) % filteredModels.length : 0); }
              else if (e.key === 'ArrowUp') { e.preventDefault(); setActiveIndex(i => filteredModels.length ? (i - 1 + filteredModels.length) % filteredModels.length : 0); }
              else if (e.key === 'Enter') { e.preventDefault(); if (filteredModels[activeIndex]) void pickModel(filteredModels[activeIndex].id); }
            }}/>
        </div>
        <div className="model-pop-list" ref={listRef} role="listbox" aria-label={`${label}可选模型`}>
          {!filteredModels.length && <div className="model-pop-empty">{models.length ? '没有匹配的模型' : '还没有可用模型。请到「设置 → 模型服务商」添加服务商并拉取模型。'}</div>}
          {filteredModels.map((m, i) => {
            const parts = splitModelLabel(m);
            return <button type="button" key={m.id} role="option" aria-selected={m.id === model} data-index={i}
              data-active={i === activeIndex ? 'true' : 'false'}
              className={`model-option${m.id === model ? ' selected' : ''}`}
              onMouseEnter={() => setActiveIndex(i)} onClick={() => void pickModel(m.id)}>
              <span className="model-option-name">{parts.model}</span>
              {parts.provider && <small className="model-option-provider" title={parts.provider}>{parts.provider}</small>}
              {m.id === model && <Check size={13} className="model-option-check"/>}
            </button>;
          })}
        </div>
      </div>}
    </div>

    <div className="composer-model effort-field" style={effortDisabled ? { cursor: 'not-allowed' } : undefined}
      onMouseEnter={showEffortHoverTip} onMouseLeave={() => setHoverTip(null)}>
      <Brain size={15}/>
      <select aria-label={`${label}思考程度`} disabled={effortDisabled} value={effort}
        title={effortDisabled ? undefined : '思考程度（如 low / medium / high / max）'}
        style={effortDisabled ? { pointerEvents: 'none' } : undefined}
        onChange={e=>void save({model:selection?.model ?? null,reasoning_effort:e.target.value||null})}>
        <option value="">{efforts.length ? '默认思考' : '默认'}</option>
        {effort && !efforts.includes(effort) && <option disabled value={effort}>{effort}（不可用）</option>}
        {efforts.map(level=><option key={level} value={level}>{level}</option>)}
      </select>
    </div>

    {override && <button className="btn-icon small" type="button" disabled={locked} title="恢复跟随 Task 默认" aria-label={`${label}恢复跟随 Task 默认`} onClick={()=>void save(null)}><RotateCcw size={14}/></button>}
    {local && !profile && <small className="local-model">仅此活动</small>}
    {hoverTip && effortDisabled && <div className="effort-hover-tip" role="tooltip" style={{ left: hoverTip.left, ...(hoverTip.top !== undefined ? { top: hoverTip.top } : { bottom: hoverTip.bottom }) }}>{hoverTip.text}</div>}
  </div>;
}

const modalities: Record<string,string>={text:'文本',image:'图片',audio:'音频',video:'视频'};
function describeModalities(option?: import('../api').ModelOption) {
  if (!option?.modalities) return '';
  const labels=(values:string[]|null)=>values===null?'未知':values.map(value=>modalities[value]??value).join('、')||'无';
  return ` · 输入：${labels(option.modalities.input)} · 输出：${labels(option.modalities.output)}`;
}
