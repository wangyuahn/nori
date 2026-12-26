import React, { useEffect, useState } from 'react';
import { ChevronLeft, ChevronRight, Download, Pencil, Plus, Save, Trash2, X } from 'lucide-react';

const presets = [
  ['OpenAI', 'https://api.openai.com/v1', 'responses'],
  ['Anthropic', 'https://api.anthropic.com/v1', 'anthropic'],
  ['DeepSeek', 'https://api.deepseek.com/v1', 'chat'],
  ['OpenRouter', 'https://openrouter.ai/api/v1', 'chat'],
  ['Gemini', 'https://generativelanguage.googleapis.com/v1beta/openai', 'chat'],
  ['通义千问', 'https://dashscope.aliyuncs.com/compatible-mode/v1', 'chat'],
  ['Ollama', 'http://127.0.0.1:11434/v1', 'chat'],
  ['自定义', '', 'chat'],
];
const protocols = {chat:'OpenAI Chat Completions', responses:'OpenAI Responses', anthropic:'Anthropic Messages'};
const efforts = {none:'关闭', minimal:'极低', low:'低', medium:'中', high:'高', xhigh:'极高'};
const pageSize = 5;
const modalities = {text:'文本',image:'图片',audio:'音频',video:'视频'};

async function config(op, fields={}) {
  const response = await fetch('/api/providers/providers', {
    method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({op,...fields}),
  });
  const data = await response.json();
  if (!response.ok) throw new Error(data.error || '服务商请求失败');
  return data;
}

function template(index) {
  const [name,base,protocol] = presets[index];
  return {name:base ? name : '',base,protocol,models:[],preset:index};
}

function Editor({initial,onClose,onSaved}) {
  const [draft,setDraft] = useState(initial);
  const [manual,setManual] = useState('');
  const [page,setPage] = useState(0);
  const [busy,setBusy] = useState('');
  const [error,setError] = useState('');
  const [notice,setNotice] = useState('');
  const pages = Math.ceil(draft.models.length / pageSize);
  const patch = fields => setDraft({...draft,...fields});
  const change = (id,fields) => patch({models:draft.models.map(m=>m.id===id ? {...m,...fields} : m)});

  function remove(id) {
    const models = draft.models.filter(m=>m.id!==id);
    patch({models});
    setPage(Math.min(page,Math.max(0,Math.ceil(models.length/pageSize)-1)));
    setNotice('');
  }

  async function run(op) {
    setBusy(op);
    setError('');
    setNotice('');
    try {
      const result = await config(op,{id:draft.id,provider:draft});
      if (op==='discover') {
        const models = new Map(draft.models.map(m=>[m.id,m]));
        for (const model of result) {
          const old = models.get(model.id);
          const merged={...model};
          if(old){
            merged.context=old.context??model.context;
            merged.efforts=old.efforts;
            for(const direction of ['input','output']) if(old.modality_sources?.[direction]==='manual'){
              merged.modalities={...merged.modalities,[direction]:old.modalities?.[direction]??[]};
              merged.modality_sources={...merged.modality_sources,[direction]:'manual'};
            }
          }
          models.set(model.id,merged);
        }
        patch({models:[...models.values()]});
        setNotice(`已发现 ${result.length} 个模型，新增 ${models.size-draft.models.length} 个`);
      } else await onSaved();
    } catch(e) { setError(e.message); }
    finally { setBusy(''); }
  }

  function add() {
    const id = manual.trim();
    if (!id) return;
    const found = draft.models.findIndex(m=>m.id===id);
    if (found<0) patch({models:[...draft.models,{id,context:null,efforts:[]}]});
    setPage(Math.floor((found<0 ? draft.models.length : found)/pageSize));
    setNotice('');
    setManual('');
  }

  return <fieldset className="provider-editor" disabled={!!busy}>
    {!draft.id && <label>服务商预设<select value={draft.preset} onChange={e=>{
      setDraft(template(Number(e.target.value))); setPage(0); setError(''); setNotice(''); setManual('');
    }}>{presets.map(([name],i)=><option key={name} value={i}>{name}</option>)}</select></label>}
    <label>名称<input value={draft.name} onChange={e=>patch({name:e.target.value})}/></label>
    <label>协议<select value={draft.protocol} onChange={e=>patch({protocol:e.target.value})}>
      {Object.entries(protocols).map(([key,name])=><option key={key} value={key}>{name}</option>)}</select></label>
    <label>API 根地址<input value={draft.base} placeholder="https://…/v1" spellCheck={false} onChange={e=>patch({base:e.target.value})}/></label>
    <div className="provider-row">
      <label>API 密钥<input type="password" autoComplete="new-password" value={draft.key??''}
        placeholder={draft.has_key && draft.key===undefined ? '已保存，留空不变' : '可选'}
        onChange={e=>patch({key:e.target.value || undefined})}/></label>
      {draft.has_key && <button type="button" className="btn-icon" title="清除已保存密钥" aria-label="清除已保存密钥" onClick={()=>patch({key:''})}><X size={16}/></button>}
    </div>
    <div className="provider-row">
      <input aria-label="手动模型 ID" placeholder="手动添加模型 ID" value={manual} onChange={e=>setManual(e.target.value)}
        onKeyDown={e=>{if(e.key==='Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229){e.preventDefault(); add();}}}/>
      <button className="btn-icon" title="添加模型" aria-label="添加模型" disabled={!manual.trim()} onClick={add}><Plus size={17}/></button>
      <button className="btn" disabled={!draft.base || !draft.name} onClick={()=>run('discover')}><Download size={14}/>{busy==='discover'?'拉取中…':'拉取模型'}</button>
    </div>
    {notice && <small role="status">{notice}</small>}
    {pages>1 && <div className="provider-row provider-pages">
      <span>共 {draft.models.length} 个模型</span>
      <button className="btn-icon small" title="上一页" aria-label="上一页" disabled={!page} onClick={()=>setPage(page-1)}><ChevronLeft size={16}/></button>
      {page+1} / {pages}
      <button className="btn-icon small" title="下一页" aria-label="下一页" disabled={page+1===pages} onClick={()=>setPage(page+1)}><ChevronRight size={16}/></button>
    </div>}
    {draft.models.slice(page*pageSize,(page+1)*pageSize).map(model=>(
      <section className="provider-model" key={model.id} aria-label={model.id}>
        <div className="provider-row">
          <strong>{model.id}</strong>
          <button title="移除模型" aria-label={`移除模型 ${model.id}`} className="btn-icon small" onClick={()=>remove(model.id)}><Trash2 size={15}/></button>
        </div>
        <label>上下文长度<input type="number" min={1} max={100000000} placeholder="未知（tokens）" value={model.context??''}
          onChange={e=>change(model.id,{context:e.target.value ? Number(e.target.value) : null})}/></label>
      <div className="provider-modality" role="group" aria-label={`${model.id}输入模态`}>
        <span className="provider-modality-title">输入模态</span>
        <small data-source={model.modality_sources?.input??'unknown'}>{model.modality_sources?.input==='auto'?'服务商报告':model.modality_sources?.input==='manual'?'手动设置':'未知'}</small>
        {Object.entries(modalities).map(([key,name])=><label key={key}><input type="checkbox" checked={model.modalities?.input?.includes(key)??false}
          onChange={e=>change(model.id,{modalities:{...model.modalities,input:e.target.checked?[...(model.modalities?.input??[]),key]:(model.modalities?.input??[]).filter(v=>v!==key)},modality_sources:{...model.modality_sources,input:'manual'}})}/>{name}</label>)}
      </div>
      <div className="provider-modality" role="group" aria-label={`${model.id}输出模态`}>
        <span className="provider-modality-title">输出模态</span>
        <small data-source={model.modality_sources?.output??'unknown'}>{model.modality_sources?.output==='auto'?'服务商报告':model.modality_sources?.output==='manual'?'手动设置':'未知'}</small>
        {Object.entries(modalities).map(([key,name])=><label key={key}><input type="checkbox" checked={model.modalities?.output?.includes(key)??false}
          onChange={e=>change(model.id,{modalities:{...model.modalities,output:e.target.checked?[...(model.modalities?.output??[]),key]:(model.modalities?.output??[]).filter(v=>v!==key)},modality_sources:{...model.modality_sources,output:'manual'}})}/>{name}</label>)}
      </div>
      <div className="provider-efforts" role="group" aria-label="支持的思考档位"><span>支持的档位</span>
          {Object.entries(efforts).map(([key,name])=><label key={key} title={key}><input type="checkbox" checked={model.efforts.includes(key)}
            onChange={e=>change(model.id,{efforts:e.target.checked?[...model.efforts,key]:model.efforts.filter(v=>v!==key)})}/>{name}</label>)}
        </div>
      </section>
    ))}
    {error && <div className="banner error" role="alert">{error}</div>}
    <div className="provider-buttons">
      {draft.id && <button className="btn danger" onClick={()=>{if(window.confirm(`删除 ${draft.name} 及其模型？`))run('delete');}}><Trash2 size={14}/>删除</button>}
      <button className="btn" onClick={onClose}>取消</button>
      <button className="btn primary" disabled={!draft.base || !draft.name || !!manual.trim()} onClick={()=>run('save')}><Save size={14}/>{busy==='save' ? '保存中…' : draft.models.length ? '保存服务商' : '自动拉取并保存'}</button>
    </div>
  </fieldset>;
}

function Providers() {
  const [rows,setRows]=useState([]);
  const [editing,setEditing]=useState(null);
  const [error,setError]=useState('');
  useEffect(()=>{config('list').then(setRows,e=>setError(e.message));},[]);
  async function saved() {
    window.dispatchEvent(new Event('nori:models-changed'));
    setRows(await config('list'));setEditing(null);setError('');
  }
  return <section className="section provider-settings">
    <style>{styles}</style>
    <h2>模型服务商{!editing && <button className="btn" onClick={()=>setEditing(template(0))}><Plus size={15}/>添加服务商</button>}</h2>
    {error && <div className="banner error">{error}</div>}
    {editing ? <Editor initial={editing} onClose={()=>setEditing(null)} onSaved={saved}/> : rows.map(row=>
      <button className="provider-entry" key={row.id} onClick={()=>setEditing(row)} title="编辑服务商">
        <span className="ellipsis">{row.name}</span><small>{protocols[row.protocol]} · {row.models.length}</small><Pencil size={14}/>
      </button>)}
  </section>;
}

const styles=`
 .provider-settings {min-width:0;font-size:13px;color:var(--text-secondary)}
 .provider-settings h2 {color:var(--text)}
 .provider-entry,.provider-row,.provider-buttons,.provider-efforts {display:flex;align-items:center;gap:8px}
 .provider-entry {width:100%;height:40px;border-bottom:1px solid var(--border);text-align:left}
 .provider-entry:hover {color:var(--accent)}
 .provider-entry small {margin-left:auto;font-size:12px;color:var(--text-muted)}
 .provider-editor {border:0;display:grid;grid-template-columns:minmax(0,1fr);gap:10px;padding:0;margin:0;min-width:0}
 .provider-editor label {display:flex;align-items:center;gap:8px;min-width:0;flex:1}
 .provider-editor input:not([type=checkbox]),.provider-editor select {width:0;min-width:0;flex:1;border:1px solid var(--border-strong);background:var(--bg);color:var(--text);border-radius:6px;height:34px;font:inherit;padding:0 8px}
 .provider-editor>label,.provider-model>label,.provider-row label {display:grid;grid-template-columns:84px minmax(0,1fr)}
 .provider-model {display:grid;grid-template-columns:minmax(0,1fr);gap:8px;padding:10px 0 4px;border-top:1px solid var(--border)}
 .provider-model strong {flex:1;min-width:0;overflow-wrap:anywhere;color:var(--text);font-weight:600}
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
 @media(max-width:480px){.provider-editor>label,.provider-model>label,.provider-row label{grid-template-columns:70px minmax(0,1fr)}.provider-efforts span,.provider-modality-title{width:100%}.provider-entry small{font-size:10px}}
`;

export default {
  manifest:{id:'providers',name:'模型服务商',version:'0.1.0'},
  activate(host) { host.ui.registerSlot('modelSettings',Providers); },
};
