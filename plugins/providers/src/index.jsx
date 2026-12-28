import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Check, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Download, Pencil, Plus, Save, Search, Trash2, X } from 'lucide-react';

// Offline fallback presets used only when models.dev catalog cannot be fetched and has no cache.
const offlinePresets = [
  { id: 'deepseek', name: 'DeepSeek', base: 'https://api.deepseek.com/v1', protocol: 'chat', env: ['DEEPSEEK_API_KEY'], models: [], popular: true },
  { id: 'openai', name: 'OpenAI', base: 'https://api.openai.com/v1', protocol: 'responses', env: ['OPENAI_API_KEY'], models: [], popular: true },
  { id: 'anthropic', name: 'Anthropic', base: 'https://api.anthropic.com/v1', protocol: 'anthropic', env: ['ANTHROPIC_API_KEY'], models: [], popular: true },
  { id: 'openrouter', name: 'OpenRouter', base: 'https://openrouter.ai/api/v1', protocol: 'chat', env: ['OPENROUTER_API_KEY'], models: [], popular: true },
  { id: 'moonshotai-cn', name: 'Moonshot AI (中国站)', base: 'https://api.moonshot.cn/v1', protocol: 'chat', env: ['MOONSHOT_API_KEY'], models: [], popular: true },
  { id: 'alibaba-cn', name: '通义千问 (阿里云百炼)', base: 'https://dashscope.aliyuncs.com/compatible-mode/v1', protocol: 'chat', env: ['DASHSCOPE_API_KEY'], models: [], popular: true },
];

const protocols = { chat: 'OpenAI Chat Completions', responses: 'OpenAI Responses', anthropic: 'Anthropic Messages' };
const reasoningModes = { auto: '自动（DeepSeek 等开启）', on: '开启（回传 reasoning_content）', off: '关闭（不回传）' };
const efforts = { none: '关闭', minimal: '极低', low: '低', medium: '中', high: '高', xhigh: '极高 (xhigh)', max: 'Max', ultra: 'Ultra' };
const pageSize = 8;
const modalities = { text: '文本', image: '图片', audio: '音频', video: '视频' };

async function config(op, fields = {}) {
  const response = await fetch('/api/providers/providers', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ op, ...fields }),
  });
  const data = await response.json();
  if (!response.ok) throw new Error(data.error || '服务商请求失败');
  return data;
}

function customTemplate() {
  return { name: '', base: '', protocol: 'chat', reasoning_passthrough: 'auto', models: [], preset: 'custom' };
}

function presetDraft(p) {
  return {
    name: p.name || '',
    base: p.base || '',
    protocol: p.protocol || 'chat',
    reasoning_passthrough: p.reasoning_passthrough || 'auto',
    models: (p.models || []).map(m => ({
      ...m,
      efforts: [...(m.efforts || [])],
      effort_source: m.effort_source || 'auto',
      modalities: { ...(m.modalities || {}) },
      modality_sources: { ...(m.modality_sources || {}) },
    })),
    preset: p.id,
  };
}

function formatContext(context) {
  if (!context) return '未知窗口';
  if (context >= 1000000) return `${(context / 1000000).toFixed(2).replace(/\.00$/, '').replace(/(\.\d)0$/, '$1')}M`;
  if (context >= 1000) return `${Math.round(context / 1000)}k`;
  return String(context);
}

function modelSummary(model) {
  const mods = model.modalities?.input;
  const modLabel = Array.isArray(mods) ? mods.map(m => modalities[m] || m).join('+') : '模态自动/未知';
  const effLabel = model.efforts?.length ? `思考 ${model.efforts.length} 档` : '标准';
  return `${formatContext(model.context)} · ${modLabel} · ${effLabel}`;
}

function normalizePresetSearch(text) {
  return String(text || '').toLowerCase().replace(/[-_.()[\]/]/g, ' ');
}

function presetSearchHaystack(p) {
  const models = (p.models || []).slice(0, 40).map(m => (typeof m === 'string' ? m : m?.id || '')).join(' ');
  return normalizePresetSearch([p.name, p.id, p.base, ...(p.aliases || []), models].filter(Boolean).join(' '));
}

/**
 * Searchable, themed replacement for native <select> over hundreds of providers.
 * - Uses position:fixed inside the owning <dialog> (never portaled to body, which would sit below
 *   a modal dialog's top layer), clamped to the viewport so it never overflows the desktop bottom.
 * - Flips above the trigger when there is more room above; list scrolls internally.
 * - Keyboard friendly (ArrowUp/Down, Enter, Escape) and IME-safe (ignores Enter/Escape while composing).
 */
function PresetSelect({ value, presets, onChange }) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const [pos, setPos] = useState(null);
  const wrapRef = useRef(null);
  const btnRef = useRef(null);
  const listRef = useRef(null);
  const inputRef = useRef(null);

  const customPreset = presets.find(p => p.custom) || { id: 'custom', name: '自定义 OpenAI / Anthropic 兼容' };
  const current = presets.find(p => p.id === value) || (value === 'custom' ? customPreset : null);
  const haystacks = useMemo(() => {
    const map = new Map();
    for (const p of presets) map.set(p.id, presetSearchHaystack(p));
    return map;
  }, [presets]);

  const terms = normalizePresetSearch(query).split(/\s+/).filter(Boolean);
  const matches = p => !terms.length || terms.every(t => (haystacks.get(p.id) || '').includes(t));
  const popular = presets.filter(p => p.popular && !p.custom).filter(matches);
  const othersAll = presets.filter(p => !p.popular && !p.custom).filter(matches);
  // Without a query show the first 80 directory entries to keep DOM small, plus a hint to search the rest.
  const others = terms.length ? othersAll : othersAll.slice(0, 80);
  const hiddenCount = othersAll.length - others.length;
  const flat = useMemo(() => [...popular, ...others], [popular.length, others.length, query, presets]);

  function computePos() {
    const btn = btnRef.current;
    if (!btn) return null;
    const rect = btn.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const width = Math.max(280, Math.min(Math.max(rect.width, 320), vw - 24));
    const left = Math.max(12, Math.min(rect.left, vw - width - 12));
    const gap = 6;
    const belowSpace = vh - rect.bottom - 12 - gap;
    const aboveSpace = rect.top - 12 - gap;
    const preferAbove = belowSpace < 220 && aboveSpace > belowSpace;
    const maxHeight = Math.max(140, Math.min(420, preferAbove ? aboveSpace : belowSpace));
    return preferAbove
      ? { left, width, bottom: vh - rect.top + gap, maxHeight }
      : { left, width, top: rect.bottom + gap, maxHeight };
  }

  function toggle(next) {
    const willOpen = next === undefined ? !open : next;
    if (willOpen) {
      setQuery('');
      setActiveIndex(0);
      setPos(computePos());
    }
    setOpen(willOpen);
  }

  function pick(pid) {
    setOpen(false);
    btnRef.current?.focus({ preventScroll: true });
    onChange(pid);
  }

  useEffect(() => {
    if (!open) return;
    inputRef.current?.focus({ preventScroll: true });
    let raf = 0;
    const reposition = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => setPos(computePos()));
    };
    const onPointerDown = e => {
      if (wrapRef.current && !wrapRef.current.contains(e.target)) setOpen(false);
    };
    const onKeyDown = e => {
      if (e.key === 'Escape' && !e.isComposing && e.keyCode !== 229) {
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
        btnRef.current?.focus({ preventScroll: true });
      }
    };
    // Chromium's CloseWatcher fires dialog `cancel` even when keydown was prevented; capture `cancel`
    // at document level so Escape closes ONLY this dropdown, never the enclosing settings <dialog>.
    const onCancelCapture = e => {
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      btnRef.current?.focus({ preventScroll: true });
    };
    window.addEventListener('resize', reposition);
    window.addEventListener('scroll', reposition, true);
    document.addEventListener('mousedown', onPointerDown, true);
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('cancel', onCancelCapture, true);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener('resize', reposition);
      window.removeEventListener('scroll', reposition, true);
      document.removeEventListener('mousedown', onPointerDown, true);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('cancel', onCancelCapture, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const active = listRef.current?.querySelector('[data-active="true"]');
    active?.scrollIntoView({ block: 'nearest' });
  }, [activeIndex, open, query]);

  function onSearchKeyDown(e) {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActiveIndex(i => (flat.length ? (i + 1) % flat.length : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActiveIndex(i => (flat.length ? (i - 1 + flat.length) % flat.length : 0));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (flat[activeIndex]) pick(flat[activeIndex].id);
    }
  }

  function renderOption(p, index) {
    const selected = p.id === value;
    const active = index === activeIndex;
    return <button
      type="button"
      key={p.id}
      role="option"
      aria-selected={selected}
      data-active={active ? 'true' : 'false'}
      className={`preset-option${selected ? ' selected' : ''}`}
      onMouseEnter={() => setActiveIndex(index)}
      onClick={() => pick(p.id)}
    >
      <span className="preset-option-name">{p.name}</span>
      <small>{p.custom ? '手动填写地址' : p.id}</small>
      {selected && <Check size={14} className="preset-check" />}
    </button>;
  }

  const popStyle = pos
    ? { left: pos.left, width: pos.width, maxHeight: pos.maxHeight, ...(pos.top !== undefined ? { top: pos.top } : { bottom: pos.bottom }) }
    : { visibility: 'hidden' };

  return <div className={`preset-picker${open ? ' open' : ''}`} ref={wrapRef}>
    <button type="button" ref={btnRef} className="preset-trigger" aria-haspopup="listbox" aria-expanded={open} aria-label="服务商预设"
      onClick={() => toggle()}>
      <span className="preset-trigger-name">{current ? current.name : '选择服务商预设'}</span>
      <ChevronDown size={15} className="preset-trigger-chevron" />
    </button>
    {open && <div className="preset-pop" style={popStyle}>
      <div className="preset-search">
        <Search size={14} />
        <input ref={inputRef} value={query} placeholder="搜索名称 / ID / 模型，如 Kimi Coding、DeepSeek…" aria-label="搜索服务商"
          onChange={e => { setQuery(e.target.value); setActiveIndex(0); }}
          onKeyDown={onSearchKeyDown} />
        {query && <button type="button" className="preset-clear" title="清空搜索" aria-label="清空搜索" onClick={() => { setQuery(''); setActiveIndex(0); inputRef.current?.focus({ preventScroll: true }); }}><X size={13} /></button>}
      </div>
      <div className="preset-list" ref={listRef} role="listbox" aria-label="可选服务商">
        {popular.length > 0 && <div className="preset-group">推荐服务商</div>}
        {popular.map((p, i) => renderOption(p, i))}
        {others.length > 0 && <div className="preset-group">更多目录服务商（models.dev）</div>}
        {others.map((p, i) => renderOption(p, popular.length + i))}
        {hiddenCount > 0 && <div className="preset-hint">还有 {hiddenCount} 个目录服务商未展开，输入名称或关键字即可搜索全部。</div>}
        {!flat.length && <div className="preset-empty">没有匹配「{query}」的服务商，可使用下方的自定义兼容接口。</div>}
      </div>
      <div className="preset-custom" onClick={() => pick(customPreset.id)} role="option" aria-selected={customPreset.id === value} tabIndex={0}
        onKeyDown={e => { if (e.key === 'Enter') { e.preventDefault(); pick(customPreset.id); } }}>
        <span>自定义 OpenAI / Anthropic 兼容…</span>
        {customPreset.id === value && <Check size={14} className="preset-check" />}
      </div>
    </div>}
  </div>;
}

function Editor({ initial, onClose, onSaved, allPresets }) {
  const [draft, setDraft] = useState(initial);
  const [manual, setManual] = useState('');
  const [page, setPage] = useState(0);
  const [expanded, setExpanded] = useState('');
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const pages = Math.ceil(draft.models.length / pageSize);
  const patch = fields => setDraft({ ...draft, ...fields });
  const change = (id, fields) => patch({ models: draft.models.map(m => m.id === id ? { ...m, ...fields } : m) });

  function remove(id) {
    const models = draft.models.filter(m => m.id !== id);
    patch({ models });
    setPage(Math.min(page, Math.max(0, Math.ceil(models.length / pageSize) - 1)));
    if (expanded === id) setExpanded('');
    setNotice('');
  }

  async function applyPreset(pid) {
    const found = allPresets.find(p => p.id === pid);
    if (pid === 'custom' || !found) {
      setDraft(customTemplate());
      setPage(0);
      setExpanded('');
      setError('');
      setNotice('');
      return;
    }
    setDraft({ ...presetDraft(found), key: draft.key });
    setPage(0);
    setExpanded('');
    setError('');
    setNotice(found.models?.length ? `已预填 ${found.models.length} 个常用模型及参数（来自模型目录）；也可点「拉取模型」按账户权限过滤。` : '已预填服务参数。');
    if (found.env?.length) {
      try {
        const res = await config('env_key', { name: found.env[0] });
        if (res?.value) {
          setDraft(current => current.preset === found.id && !current.key ? { ...current, key: res.value } : current);
          setNotice(`已从环境变量 ${res.name} 自动填入密钥，可直接保存。`);
        }
      } catch { /* env lookup is best-effort */ }
    }
  }

  async function run(op) {
    setBusy(op);
    setError('');
    setNotice('');
    try {
      const result = await config(op, { id: draft.id, provider: draft });
      if (op === 'discover') {
        const models = new Map(draft.models.map(m => [m.id, m]));
        for (const model of result) {
          const old = models.get(model.id);
          const merged = { ...model };
          if (old) {
            merged.context = old.context ?? model.context;
            merged.effort_source = old.effort_source === 'manual' ? 'manual' : 'auto';
            if (merged.effort_source === 'manual') {
              if (old.efforts?.length) merged.efforts = old.efforts;
              if (old.variants) merged.variants = old.variants;
            } else {
              merged.efforts = model.efforts;
              delete merged.variants;
            }
            for (const direction of ['input', 'output']) if (old.modality_sources?.[direction] === 'manual') {
              merged.modalities = { ...(merged.modalities || {}), [direction]: old.modalities?.[direction] ?? merged.modalities?.[direction] };
              merged.modality_sources = { ...merged.modality_sources, [direction]: 'manual' };
            }
          }
          models.set(model.id, merged);
        }
        patch({ models: [...models.values()] });
        setNotice(`已同步 ${result.length} 个模型（新增 ${models.size - draft.models.length} 个），缺失参数已由模型目录自动补齐。`);
      } else await onSaved();
    } catch (e) { setError(e.message); }
    finally { setBusy(''); }
  }

  function resetEffortAuto(id, toAuto) {
    if (!toAuto) {
      change(id, { effort_source: 'manual' });
      return;
    }
    // Update mode immediately (no await before UI feedback); refresh checkbox preview from cache-only presets in background.
    change(id, { effort_source: 'auto' });
    config('presets').then(presets => {
      let effortsFromCatalog = null;
      for (const p of (Array.isArray(presets) ? presets : [])) {
        const found = (p.models || []).find(m => m.id === id);
        if (found?.efforts?.length) { effortsFromCatalog = found.efforts; break; }
      }
      if (effortsFromCatalog) {
        setDraft(current => ({
          ...current,
          models: current.models.map(m => (m.id === id && m.effort_source !== 'manual') ? { ...m, efforts: effortsFromCatalog } : m),
        }));
      }
    }, () => {});
  }

  function add() {
    const id = manual.trim();
    if (!id) return;
    const found = draft.models.findIndex(m => m.id === id);
    if (found < 0) patch({ models: [...draft.models, { id, context: null, efforts: [], modalities: { input: null, output: null }, modality_sources: { input: 'unknown', output: 'unknown' } }] });
    setPage(Math.floor((found < 0 ? draft.models.length : found) / pageSize));
    setExpanded(id);
    setNotice('新模型已添加；保存时会自动尝试补齐它的默认参数。');
    setManual('');
  }

  return <fieldset className="provider-editor" disabled={!!busy}>
    {!draft.id && <div className="provider-preset-field">
      <span className="provider-field-label">服务商预设</span>
      <PresetSelect value={draft.preset || 'custom'} presets={allPresets} onChange={pid => void applyPreset(pid)} />
    </div>}
    <label>名称<input value={draft.name} placeholder="服务商显示名" onChange={e => patch({ name: e.target.value })} /></label>
    <label>API 根地址<input value={draft.base} placeholder="https://…/v1" spellCheck={false} onChange={e => patch({ base: e.target.value })} /></label>
    <div className="provider-row">
      <label>API 密钥<input type="password" autoComplete="new-password" value={draft.key ?? ''}
        placeholder={draft.has_key && draft.key === undefined ? '已保存，留空不变' : '粘贴 API 密钥（或配置 *_API_KEY 环境变量自动识别）'}
        onChange={e => patch({ key: e.target.value || undefined })} /></label>
      {draft.has_key && <button type="button" className="btn-icon" title="清除已保存密钥" aria-label="清除已保存密钥" onClick={() => patch({ key: '' })}><X size={16} /></button>}
    </div>

    <details className="provider-advanced">
      <summary>高级设置（协议与思考链回传）</summary>
      <label>协议<select value={draft.protocol} onChange={e => patch({ protocol: e.target.value })}>
        {Object.entries(protocols).map(([key, name]) => <option key={key} value={key}>{name}</option>)}</select></label>
      {draft.protocol === 'chat' && <label>思考链回传<select value={draft.reasoning_passthrough || 'auto'} title="把历史 assistant 思考内容作为 reasoning_content 发回模型（DeepSeek 工具思考模式需要；OpenAI 官方等不支持的接口保持自动或关闭）">
        {Object.entries(reasoningModes).map(([key, name]) => <option key={key} value={key}>{name}</option>)}</select></label>}
    </details>

    <div className="provider-model-toolbar">
      <strong>模型 <small>{draft.models.length} 个</small></strong>
      <span className="provider-model-hint">参数已由目录补齐，点「参数」可单个覆盖</span>
    </div>
    <div className="provider-row">
      <input aria-label="手动模型 ID" placeholder="手动添加模型 ID（保存时自动补参数）" value={manual} onChange={e => setManual(e.target.value)}
        onKeyDown={e => { if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) { e.preventDefault(); add(); } }} />
      <button type="button" className="btn-icon" title="添加模型" aria-label="添加模型" disabled={!manual.trim()} onClick={add}><Plus size={17} /></button>
      <button type="button" className="btn" disabled={!draft.base || !draft.name} onClick={() => run('discover')}><Download size={14} />{busy === 'discover' ? '拉取中…' : '拉取模型'}</button>
    </div>

    {notice && <small role="status">{notice}</small>}
    {pages > 1 && <div className="provider-row provider-pages">
      <span>共 {draft.models.length} 个模型</span>
      <button type="button" className="btn-icon small" title="上一页" aria-label="上一页" disabled={!page} onClick={() => setPage(page - 1)}><ChevronLeft size={16} /></button>
      {page + 1} / {pages}
      <button type="button" className="btn-icon small" title="下一页" aria-label="下一页" disabled={page + 1 >= pages} onClick={() => setPage(page + 1)}><ChevronRight size={16} /></button>
    </div>}

    {draft.models.slice(page * pageSize, (page + 1) * pageSize).map(model => (
      <section className="provider-model" key={model.id} aria-label={model.id}>
        <div className="provider-model-head">
          <strong className="ellipsis" title={model.id}>{model.id}</strong>
          <small className="provider-model-summary">{modelSummary(model)}</small>
          <button type="button" className="btn small" onClick={() => setExpanded(expanded === model.id ? '' : model.id)}>
            {expanded === model.id ? <ChevronUp size={13} /> : <ChevronDown size={13} />}{expanded === model.id ? '收起' : '参数'}
          </button>
          <button type="button" className="btn-icon small" title={`移除模型 ${model.id}`} aria-label={`移除模型 ${model.id}`} onClick={() => remove(model.id)}><Trash2 size={14} /></button>
        </div>
        {expanded === model.id && <div className="provider-model-body">
          <label>上下文长度<input type="number" min={1} max={100000000} placeholder="未知（tokens）" value={model.context ?? ''}
            onChange={e => change(model.id, { context: e.target.value ? Number(e.target.value) : null })} /></label>
          <div className="provider-modality" role="group" aria-label={`${model.id}输入模态`}>
            <span className="provider-modality-title">输入模态</span>
            <small data-source={model.modality_sources?.input ?? 'unknown'}>{model.modality_sources?.input === 'auto' ? '目录/上游补齐' : model.modality_sources?.input === 'manual' ? '手动设置' : '未知（尝试发送）'}</small>
            {Object.entries(modalities).map(([key, name]) => <label key={key}><input type="checkbox" checked={model.modalities?.input?.includes(key) ?? false}
              onChange={e => change(model.id, { modalities: { ...model.modalities, input: e.target.checked ? [...(model.modalities?.input ?? []), key] : (model.modalities?.input ?? []).filter(v => v !== key) }, modality_sources: { ...model.modality_sources, input: 'manual' } })} />{name}</label>)}
          </div>
          <div className="provider-modality" role="group" aria-label={`${model.id}输出模态`}>
            <span className="provider-modality-title">输出模态</span>
            <small data-source={model.modality_sources?.output ?? 'unknown'}>{model.modality_sources?.output === 'auto' ? '目录/上游补齐' : model.modality_sources?.output === 'manual' ? '手动设置' : '未知'}</small>
            {Object.entries(modalities).map(([key, name]) => <label key={key}><input type="checkbox" checked={model.modalities?.output?.includes(key) ?? false}
              onChange={e => change(model.id, { modalities: { ...model.modalities, output: e.target.checked ? [...(model.modalities?.output ?? []), key] : (model.modalities?.output ?? []).filter(v => v !== key) }, modality_sources: { ...model.modality_sources, output: 'manual' } })} />{name}</label>)}
          </div>
          <div className="provider-efforts" role="group" aria-label="支持的思考档位">
            <span>支持的档位</span>
            <button type="button" className="btn small" title={model.effort_source === 'manual'
              ? '当前为手动指定档位（不随目录自动变化）。点击立即切回自动，跟随 models.dev / 上游最新档位。'
              : '当前已开启自动跟随（跟随 models.dev / 上游最新声明，不是正在加载中）。手动勾选任意档位会切换为手动。'}
              onClick={() => resetEffortAuto(model.id, model.effort_source !== 'manual')}>
              {model.effort_source === 'manual' ? '手动指定 · 点此自动' : '自动：跟随目录'}
            </button>
            {(() => {
              const current = model.efforts || [];
              // Show common suggestions plus every variant/level this model's catalog or variants declares,
              // so catalog-native levels (e.g. max, xhigh, or future names) always appear and never vanish.
              const candidates = [...new Set([...Object.keys(efforts), ...current, ...Object.keys(model.variants || {})])];
              return candidates.map(key => <label key={key} title={key}><input type="checkbox" checked={current.includes(key)}
                onChange={e => change(model.id, { efforts: e.target.checked ? [...current, key] : current.filter(v => v !== key), effort_source: 'manual' })} />{efforts[key] || key}</label>);
            })()}
          </div>
        </div>}
      </section>
    ))}
    {error && <div className="banner error" role="alert">{error}</div>}
    <div className="provider-buttons">
      {draft.id && <button type="button" className="btn danger" onClick={() => { if (window.confirm(`删除 ${draft.name} 及其模型？`)) run('delete'); }}><Trash2 size={14} />删除</button>}
      <button type="button" className="btn" onClick={onClose}>取消</button>
      <button type="button" className="btn primary" disabled={!draft.base || !draft.name || !!manual.trim()} onClick={() => run('save')}><Save size={14} />{busy === 'save' ? '保存中…' : draft.models.length ? '保存服务商' : '自动拉取并保存'}</button>
    </div>
  </fieldset>;
}

function Providers() {
  const [rows, setRows] = useState([]);
  const [presets, setPresets] = useState(offlinePresets);
  const [editing, setEditing] = useState(null);
  const [error, setError] = useState('');
  useEffect(() => {
    config('list').then(setRows, e => setError(e.message));
    config('presets').then(p => { if (Array.isArray(p) && p.length) setPresets(p); }, () => {});
  }, []);
  async function saved() {
    window.dispatchEvent(new Event('nori:models-changed'));
    setRows(await config('list'));
    setEditing(null);
    setError('');
  }
  const allPresets = [...presets, { id: 'custom', name: '自定义 OpenAI / Anthropic 兼容', custom: true }];
  function startAdd() {
    const preferred = presets.find(p => p.id === 'deepseek') || presets[0];
    setEditing(preferred ? presetDraft(preferred) : customTemplate());
  }
  return <section className="section provider-settings">
    <style>{styles}</style>
    <h2>模型服务商{!editing && <button type="button" className="btn" onClick={startAdd}><Plus size={15} />添加服务商</button>}</h2>
    {error && <div className="banner error">{error}</div>}
    {editing ? <Editor initial={editing} onClose={() => setEditing(null)} onSaved={saved} allPresets={allPresets} /> : rows.map(row =>
      <button type="button" className="provider-entry" key={row.id} onClick={() => setEditing(row)} title="编辑服务商">
        <span className="ellipsis">{row.name}</span><small>{protocols[row.protocol]} · {row.models.length}</small><Pencil size={14} />
      </button>)}
  </section>;
}

const styles = `
  .provider-settings {min-width:0;font-size:13px;color:var(--text-secondary)}
  .provider-settings h2 {color:var(--text)}
  .provider-entry,.provider-row,.provider-buttons,.provider-efforts {display:flex;align-items:center;gap:8px}
  .provider-entry {width:100%;height:40px;border-bottom:1px solid var(--border);text-align:left}
  .provider-entry:hover {color:var(--accent)}
  .provider-entry small {margin-left:auto;font-size:12px;color:var(--text-muted)}
  .provider-editor {border:0;display:grid;grid-template-columns:minmax(0,1fr);gap:10px;padding:0;margin:0;min-width:0}
  .provider-editor label {display:flex;align-items:center;gap:8px;min-width:0;flex:1}
  .provider-editor input:not([type=checkbox]),.provider-editor select {width:0;min-width:0;flex:1;border:1px solid var(--border-strong);background:var(--bg);color:var(--text);border-radius:6px;height:34px;font:inherit;padding:0 8px}
  .provider-editor>label,.provider-model-body>label,.provider-advanced>label,.provider-row label {display:grid;grid-template-columns:84px minmax(0,1fr)}
  .provider-advanced {border:1px solid var(--border);border-radius:8px;padding:8px 10px;display:grid;gap:8px}
  .provider-advanced summary {cursor:pointer;color:var(--text-muted);font-size:12px}
  .provider-model-toolbar {display:flex;align-items:baseline;gap:10px;margin-top:4px;color:var(--text)}
  .provider-model-toolbar small {color:var(--text-muted);font-weight:normal}
  .provider-model-hint {font-size:11px;color:var(--text-muted)}
  .provider-model {border:1px solid var(--border);border-radius:8px;padding:6px 10px;display:grid;gap:8px}
  .provider-model-head {display:flex;align-items:center;gap:8px;flex-wrap:wrap}
  .provider-model-head strong {flex:0 1 auto;min-width:0;overflow-wrap:anywhere;color:var(--text);font-weight:600}
  .provider-model-summary {color:var(--text-muted);font-size:12px;margin-left:auto}
  .provider-model-body {display:grid;gap:8px;padding-top:6px;border-top:1px solid var(--border)}
  .provider-pages span {margin-right:auto}
  .provider-editor label input:not([type=checkbox]),.provider-editor label select {width:100%}
  .provider-efforts {flex-wrap:wrap}
  .provider-efforts label {gap:3px;flex:none;accent-color:var(--accent)}
  .provider-efforts span {min-width:84px}
  .provider-modality {display:flex;align-items:center;gap:10px;flex-wrap:wrap;border-top:1px solid var(--border);padding-top:7px}
  .provider-modality-title {min-width:84px}
  .provider-modality label {display:flex;align-items:center;gap:4px;flex:none;accent-color:var(--accent)}
  .provider-modality small {font-size:11px;color:var(--text-muted);padding:1px 5px;border:1px solid var(--border);border-radius:4px}
  .provider-modality small[data-source=auto] {color:var(--success);border-color:color-mix(in srgb,var(--success) 40%,var(--border))}
  .provider-buttons {justify-content:flex-end;margin-top:6px;flex-wrap:wrap}
  .provider-buttons .danger {margin-right:auto}
  .provider-preset-field {display:grid;grid-template-columns:84px minmax(0,1fr);align-items:center;gap:8px}
  .provider-field-label {color:var(--text-secondary);font-size:13px}
  .preset-picker {position:relative;min-width:0;width:100%}
  .preset-trigger {width:100%;height:34px;display:flex;align-items:center;justify-content:space-between;gap:8px;border:1px solid var(--border-strong);background:var(--bg);color:var(--text);border-radius:6px;padding:0 10px;font:inherit;font-size:13px;text-align:left;cursor:pointer}
  .preset-trigger:hover {background:var(--hover)}
  .preset-picker.open .preset-trigger,.preset-trigger:focus-visible {border-color:var(--focus);outline:none}
  .preset-trigger-name {min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .preset-trigger-chevron {flex:none;color:var(--text-muted)}
  .preset-pop {position:fixed;z-index:1000;display:flex;flex-direction:column;background:var(--raised,var(--surface));border:1px solid var(--border-strong);border-radius:10px;box-shadow:0 16px 40px rgba(0,0,0,.45);overflow:hidden;color:var(--text);font-size:13px}
  .preset-search {flex:none;display:flex;align-items:center;gap:8px;padding:8px 10px;border-bottom:1px solid var(--border);color:var(--text-muted)}
  .provider-settings .preset-search input {flex:1;min-width:0;width:auto;height:26px;padding:0;border:0;background:transparent;color:var(--text);font-size:13px;font-family:inherit;outline:none}
  .provider-settings .preset-search input:focus {border:0;box-shadow:none}
  .preset-clear {display:flex;align-items:center;justify-content:center;width:22px;height:22px;border-radius:4px;color:var(--text-muted);cursor:pointer;flex:none}
  .preset-clear:hover {background:var(--hover);color:var(--text)}
  .preset-list {flex:1;min-height:0;overflow-y:auto;padding:4px;overscroll-behavior:contain}
  .preset-group {padding:8px 10px 4px;font-size:11px;color:var(--text-muted)}
  .preset-option {width:100%;display:flex;align-items:center;gap:8px;padding:7px 10px;border:0;background:transparent;color:var(--text);border-radius:6px;cursor:pointer;text-align:left;font:inherit;font-size:13px;line-height:1.3}
  .preset-option[data-active=true],.preset-option:hover {background:var(--hover)}
  .preset-option.selected .preset-option-name {color:var(--accent);font-weight:550}
  .preset-option-name {min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .preset-option small {margin-left:auto;flex:0 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--text-muted);font-size:11px}
  .preset-check {flex:none;color:var(--accent)}
  .preset-hint,.preset-empty {padding:8px 10px;font-size:12px;color:var(--text-muted)}
  .preset-custom {flex:none;display:flex;align-items:center;justify-content:space-between;gap:8px;padding:10px 14px;border-top:1px solid var(--border);background:var(--surface);color:var(--text);font-size:12.5px;cursor:pointer}
  .preset-custom:hover {background:var(--hover)}
  @media(max-width:480px){.provider-preset-field{grid-template-columns:70px minmax(0,1fr)}.provider-editor>label,.provider-model-body>label,.provider-row label{grid-template-columns:70px minmax(0,1fr)}.provider-efforts span,.provider-modality-title{width:100%}.provider-entry small{font-size:10px}.provider-model-summary{margin-left:0;width:100%}}
`;

export default {
  manifest: { id: 'providers', name: '模型服务商', version: '0.2.0' },
  activate(host) { host.ui.registerSlot('modelSettings', Providers); },
};
