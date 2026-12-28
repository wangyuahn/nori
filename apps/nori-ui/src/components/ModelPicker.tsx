import { useState } from 'react';
import { Brain, Cpu, RotateCcw } from 'lucide-react';
import { useCore } from '../core';
import type { ModelSelection } from '../plugin-api';

// Effort levels are shown verbatim in English (low/medium/high/xhigh/max/ultra/persistent...), never translated.
const DEFAULT_EFFORTS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'];

interface Props {
  label?: string;
  profile?: string;
  local?: ModelSelection;
  onLocalChange?: (selection: ModelSelection | null) => Promise<void>;
  disabled?: boolean;
}

export function ModelPicker({label='',profile,local,onLocalChange,disabled}:Props) {
  const { runtime,models,updateSettings } = useCore();
  const [saving,setSaving] = useState(false);
  if (!runtime) return null;
  const settings = runtime.settings;
  const personal = profile && runtime.profiles[profile]?.independent_model ? profile : null;
  const override = personal ? settings.profile_models?.[personal] : local;
  const selection = override ?? settings;
  const model = selection.model ?? runtime.default_model ?? '';
  const option = models.find(m=>m.id===model);
  const efforts = option?.efforts ?? DEFAULT_EFFORTS;
  const effort = selection.reasoning_effort ?? '';
  const title = option ? `${option.label}${option.context ? ` · ${option.context.toLocaleString()} tokens` : ''}${describeModalities(option)}` : '未配置模型';
  const save = async (next: ModelSelection | null) => {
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
  const locked = saving || disabled;
  return <div className="model-picker">
    <label className="composer-model" title={title}><Cpu size={15}/>
      <select aria-label={`${label}模型`} value={model} disabled={locked || !models.length} onChange={e=>{
        const id=e.target.value;
        const allowed=models.find(m=>m.id===id)?.efforts;
        void save({model:id,reasoning_effort:allowed && !allowed.includes(effort) ? null : selection.reasoning_effort});
      }}>
        {!option && <option value={model} disabled>{model ? (model.startsWith('plugin://') ? '模型不可用' : model) : '选择模型'}</option>}
        {models.map(m=><option value={m.id} key={m.id}>{m.label}</option>)}
      </select>
    </label>
    <label className="composer-model" title="思考程度"><Brain size={15}/>
      <select aria-label={`${label}思考程度`} disabled={locked || !model || (!efforts.length && !effort)} value={effort}
        onChange={e=>void save({model:selection.model,reasoning_effort:e.target.value||null})}>
        <option value="">{efforts.length ? '默认思考' : '默认'}</option>
        {effort && !efforts.includes(effort) && <option disabled value={effort}>档位不可用</option>}
        {efforts.map(level=><option key={level} value={level}>{level}</option>)}
      </select>
    </label>
    {override && <button className="btn-icon small" type="button" disabled={locked} title="恢复跟随 Task 默认" aria-label={`${label}恢复跟随 Task 默认`} onClick={()=>void save(null)}><RotateCcw size={14}/></button>}
    {local && !profile && <small className="local-model">仅此活动</small>}
  </div>;
}

const modalities: Record<string,string>={text:'文本',image:'图片',audio:'音频',video:'视频'};
function describeModalities(option?: import('../api').ModelOption) {
  if (!option?.modalities) return '';
  const labels=(values:string[]|null)=>values===null?'未知':values.map(value=>modalities[value]??value).join('、')||'无';
  return ` · 输入：${labels(option.modalities.input)} · 输出：${labels(option.modalities.output)}`;
}
