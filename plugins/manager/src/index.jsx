import React, { useCallback, useEffect, useState } from 'react';

const TO_OPTIONS = [
  { value: 'task', label: '普通活动（Task）' },
  { value: 'manager', label: 'Manager' },
  { value: 'all', label: '所有会话' },
  { value: 'none', label: '不常驻（仅被规则注入）' },
];

const styles = `
.chat-view[data-profile="manager"] .message-agent .capsule {
  --bubble: var(--bubble-manager-reply);
}
.chat-view .message-manager .capsule {
  --bubble: var(--bubble-manager-reply);
}
.mgr-rules { display: flex; flex-direction: column; gap: 14px; }
.mgr-rules-bar { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
.mgr-rules-subtabs { display: flex; gap: 6px; }
.mgr-rules-subtabs button { padding: 5px 12px; border-radius: 7px; font-size: 13px; color: var(--text-secondary); background: var(--surface); }
.mgr-rules-subtabs button.active { background: var(--accent-dim); color: var(--accent); font-weight: 600; }
.mgr-rules-form { display: flex; flex-direction: column; gap: 10px; padding: 12px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); }
.mgr-rules-grid { display: grid; grid-template-columns: minmax(120px, 1fr) 170px 90px; gap: 8px; align-items: center; }
.mgr-rules-grid input, .mgr-rules-grid select, .mgr-rules-form textarea { width: 100%; box-sizing: border-box; }
.mgr-rules-check { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; color: var(--text-secondary); white-space: nowrap; }
.mgr-rules-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.mgr-rules-item { display: flex; flex-direction: column; gap: 6px; padding: 11px 12px; border: 1px solid var(--border); border-radius: 8px; }
.mgr-rules-item-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.mgr-rules-item-head code { font-size: 11px; color: var(--text-muted); }
.mgr-rules-tag { font-size: 11px; padding: 1px 7px; border-radius: 5px; background: var(--control); color: var(--text-secondary); }
.mgr-rules-tag.off { opacity: .6; }
.mgr-rules-item-text { margin: 0; font-size: 13px; color: var(--text-secondary); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 120px; overflow: auto; }
.mgr-rules-path { font: 12px/1.5 var(--mono); color: var(--text-muted); overflow-wrap: anywhere; }
.mgr-rules-code { width: 100%; box-sizing: border-box; min-height: 380px; resize: vertical; font: 12.5px/1.6 var(--mono); padding: 12px; border: 1px solid var(--border-strong); border-radius: 8px; background: var(--surface); color: var(--text); outline: none; tab-size: 4; }
.mgr-rules-code:focus { border-color: var(--focus); }
.mgr-rules-hint { margin: 0; font-size: 12px; color: var(--text-muted); line-height: 1.7; }
.mgr-rules-banner { padding: 8px 11px; border-radius: 7px; font-size: 12.5px; white-space: pre-wrap; overflow-wrap: anywhere; }
.mgr-rules-banner.err { background: color-mix(in srgb, var(--danger) 10%, var(--raised)); color: var(--danger); }
.mgr-rules-banner.ok { background: var(--accent-dim); color: var(--accent); }
.mgr-rules-list { display: flex; flex-direction: column; gap: 8px; }
`;

const emptyForm = { id: '', name: '', text: '', to: 'task', priority: 0, enabled: true };

async function rpc(op, params = {}) {
  const res = await fetch('/api/plugins/manager/call', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ method: op, params }),
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `请求失败（${res.status}）`);
  return body;
}

function toLabel(to) {
  const found = TO_OPTIONS.find(o => o.value === to);
  if (found) return found.label;
  return Array.isArray(to) ? to.join('、') : String(to);
}

function RulesPanel() {
  const [tab, setTab] = useState('prompts');
  const [data, setData] = useState(null);
  const [form, setForm] = useState(emptyForm);
  const [code, setCode] = useState('');
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState(null);

  const applyData = useCallback((next, keepCode) => {
    setData(next);
    if (!keepCode) {
      setCode(next.rules_code || '');
      setDirty(false);
    }
  }, []);

  const refresh = useCallback(async (keepCode = false) => {
    try {
      const next = await rpc('overview');
      applyData(next, keepCode);
    } catch (err) {
      setNotice({ kind: 'err', text: err.message || String(err) });
    }
  }, [applyData]);

  useEffect(() => { void refresh(); }, [refresh]);

  const run = async (fn, keepCode = false, okText) => {
    if (busy) return;
    setBusy(true);
    setNotice(null);
    try {
      const next = await fn();
      applyData(next, keepCode);
      if (okText) setNotice({ kind: 'ok', text: okText });
      return true;
    } catch (err) {
      setNotice({ kind: 'err', text: err.message || String(err) });
      return false;
    } finally {
      setBusy(false);
    }
  };

  const saveForm = async () => {
    if (!form.name.trim() || !form.text.trim()) {
      setNotice({ kind: 'err', text: '名称和内容都要填写。' });
      return;
    }
    const ok = await run(() => rpc('prompts_save', {
      ...form,
      priority: Number(form.priority) || 0,
    }), true, form.id ? '提示词已更新。' : '提示词已添加。');
    if (ok) setForm(emptyForm);
  };

  return <section className="section mgr-rules">
    <style>{styles}</style>
    <h2>提示词规则（Manager 内置）<button type="button" className="btn" onClick={() => void refresh(dirty)} disabled={busy}>刷新</button></h2>
    <div className="mgr-rules-bar">
      <div className="mgr-rules-subtabs">
        <button type="button" className={tab === 'prompts' ? 'active' : ''} onClick={() => setTab('prompts')}>提示词列表</button>
        <button type="button" className={tab === 'code' ? 'active' : ''} onClick={() => setTab('code')}>规则代码</button>
      </div>
      <span className="mgr-rules-hint">与 Manager 的 prompt_rules / rules_code 工具读写同一份数据</span>
    </div>
    {data?.error && <div className="mgr-rules-banner err">{data.error}</div>}
    {notice && <div className={`mgr-rules-banner ${notice.kind}`}>{notice.text}</div>}

    {tab === 'prompts' && <div className="mgr-rules-list">
      <div className="mgr-rules-form">
        <div className="mgr-rules-grid">
          <input className="text-input" placeholder="名称（显示在系统提示标题）" value={form.name} onChange={e => setForm({ ...form, name: e.target.value })}/>
          <select className="text-input" value={form.to} onChange={e => setForm({ ...form, to: e.target.value })}>
            {TO_OPTIONS.map(o => <option key={o.value} value={o.value}>{o.label}</option>)}
          </select>
          <input className="text-input" type="number" title="优先级（小的在前）" placeholder="优先级" value={form.priority} onChange={e => setForm({ ...form, priority: e.target.value })}/>
        </div>
        <textarea className="text-input" rows={3} placeholder="提示词内容；规则注入时可用 {used} {window} {percent} 占位符" value={form.text} onChange={e => setForm({ ...form, text: e.target.value })}/>
        <div className="mgr-rules-actions">
          <label className="mgr-rules-check"><input type="checkbox" checked={form.enabled} onChange={e => setForm({ ...form, enabled: e.target.checked })}/>启用</label>
          <button type="button" className="btn primary" onClick={saveForm} disabled={busy}>{form.id ? '更新提示词' : '添加提示词'}</button>
          {form.id && <button type="button" className="btn" onClick={() => setForm(emptyForm)}>取消编辑</button>}
        </div>
      </div>
      {!data && <p className="mgr-rules-hint">加载中…</p>}
      {data && data.prompts.length === 0 && <p className="mgr-rules-hint">还没有表单提示词。可以在这里添加，也可以让 Manager 用 prompt_rules 工具添加。</p>}
      {(data?.prompts || []).map(p => <div className="mgr-rules-item" key={p.id}>
        <div className="mgr-rules-item-head">
          <strong>{p.name}</strong>
          <span className={`mgr-rules-tag${p.enabled ? '' : ' off'}`}>{toLabel(p.to)}</span>
          <span className="mgr-rules-tag">优先级 {p.priority}</span>
          <code>{p.id}</code>
          <span style={{ flex: 1 }}/>
          <label className="mgr-rules-check"><input type="checkbox" checked={p.enabled} onChange={e => void run(() => rpc('prompts_save', { ...p, enabled: e.target.checked }), true)}/>启用</label>
          <button type="button" className="btn" onClick={() => { setForm({ ...p }); setTab('prompts'); }}>编辑</button>
          <button type="button" className="btn" disabled={busy} onClick={() => { if (window.confirm(`删除提示词「${p.name}」？`)) void run(() => rpc('prompts_remove', { id: p.id }), true, '已删除。'); }}>删除</button>
        </div>
        <p className="mgr-rules-item-text">{p.text}</p>
      </div>)}
    </div>}

    {tab === 'code' && <div className="mgr-rules-list">
      <p className="mgr-rules-path">文件：{data?.rules_path || '…'}（外部直接编辑这个文件也会在下次事件时热重载）</p>
      <details>
        <summary className="mgr-rules-hint" style={{ cursor: 'pointer' }}>查看 SDK 用法（prompt / inject / on / when_context 与 11 种事件）</summary>
        <p className="mgr-rules-hint">
          from sdk import *<br/>
          prompt(名字, 文本, to='task', priority=0)：定义代码提示词（to 可为 task / manager / all / none / profile id）<br/>
          inject(提示词或id/名称, to='self')：注入一次；to 可为 self / task / manager / all / 会话 id，表单提示词也能按名称注入<br/>
          @on('事件名')：支持 session_created, session_deleted, turn_started, before_model, model_responded, context_usage, before_tool, after_tool, context_edited, turn_finished, turn_failed<br/>
          @when_context(80)：上下文占用达到 80% 时触发；事件参数用 (event, session)，event.text / event.ratio 等直接取字段
        </p>
      </details>
      <textarea className="mgr-rules-code" spellCheck={false} value={code} onChange={e => { setCode(e.target.value); setDirty(true); }}/>
      <div className="mgr-rules-actions">
        <button type="button" className="btn primary" disabled={busy || !data} onClick={() => void run(() => rpc('rules_write', { code }), false, '规则已保存并重载生效。')}>保存并重载</button>
        <button type="button" className="btn" disabled={busy || !data} onClick={() => { if (!dirty || window.confirm('放弃未保存的修改并从磁盘重新读取？')) void refresh(false); }}>重新读取</button>
        <button type="button" className="btn" disabled={busy || !data} onClick={() => { if (window.confirm('恢复默认规则（80% 上下文整理提醒）？当前 rules.py 内容会被替换。')) void run(() => rpc('rules_reset'), false, '已恢复默认规则。'); }}>恢复默认规则</button>
        {dirty && <span className="mgr-rules-hint">有未保存修改</span>}
      </div>
    </div>}
  </section>;
}

export default {
  manifest: {
    id: 'manager',
    name: 'Manager',
    version: '0.1.0',
    description: 'Manager 会话颜色与内置提示词规则管理',
  },
  activate(host) {
    host.ui.registerBubbleColor({ id: 'manager-reply', label: 'Manager 回复', dark: '#458ff2', light: '#458ff2' });
    host.ui.registerSlot('workspace', () => <style>{styles}</style>);
    host.ui.registerSlot('settings', RulesPanel);
  },
};
