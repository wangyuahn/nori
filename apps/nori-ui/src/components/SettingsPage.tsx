import { useState } from 'react';
import { Monitor, Moon, RotateCcw, Sun } from 'lucide-react';
import { useCore } from '../core';
import { applyAppearance, colorOf, loadAppearance, resolveTheme, saveAppearance, type Appearance, type ThemeChoice } from '../settings';
import type { RouteProps } from '../plugin-api';
import { ModelPicker } from './ModelPicker';

const THEMES: { key: ThemeChoice; label: string }[] = [
  { key: 'system', label: '跟随系统' },
  { key: 'dark', label: '深色' },
  { key: 'light', label: '浅色' },
];

export function SettingsPage(_props: RouteProps) {
  const { health, pluginHost,runtime,updateSettings,renderSlot } = useCore();
  const [appearance, setAppearance] = useState<Appearance>(loadAppearance);
  const theme = resolveTheme(appearance.theme);
  const colored = pluginHost.renderers.filter(renderer => renderer.color);

  const update = (next: Appearance) => {
    setAppearance(next);
    saveAppearance(next);
    applyAppearance(next, pluginHost.renderers);
  };

  const setColor = (id: string, value: string) => update({
    ...appearance,
    colors: { ...appearance.colors, [id]: { ...appearance.colors[id], [theme]: value } },
  });

  return <div className="page-body settings-page">
        <section className="section model-defaults">
          <h2>默认模型</h2>
          <div><strong>Task</strong><ModelPicker label="Task "/></div>
          {Object.entries(runtime?.profiles??{}).filter(([,p])=>p.independent_model).map(([id,p])=>
            <div key={id}><strong>{p.label}</strong><ModelPicker label={`${p.label} `} profile={id}/></div>)}
        </section>
        {renderSlot('modelSettings')}
        {runtime && Object.entries(runtime.profiles).map(([id,p])=>p.choices.length>0 && <section key={id} className="section">
          <h2>{p.label} 自主程度</h2>
          <div className="segmented">{p.choices.map(choice=><button key={choice} aria-pressed={(runtime.settings.profile_choices[id]??p.choices[0])===choice}
            onClick={()=>void updateSettings({profile_choices:{...runtime.settings.profile_choices,[id]:choice}})}>{choice}</button>)}</div>
        </section>)}
        {runtime && <section className="section"><h2>全局工具权限</h2>
          <div className="tool-permissions">{runtime.tools.map(name=>{
            const disabled=runtime.settings.disabled_tools;
            return <label key={name}><input type="checkbox" checked={!disabled.includes(name)} onChange={e=>void updateSettings({disabled_tools:e.target.checked?disabled.filter(n=>n!==name):[...disabled,name]})}/>{name}</label>;
          })}</div>
        </section>}
        <section className="section">
          <h2>外观</h2>
          <div className="themes" role="group" aria-label="主题">
            {THEMES.map(item => <button key={item.key} type="button" aria-pressed={appearance.theme === item.key} onClick={() => update({ ...appearance, theme: item.key })}>
              <span className={`theme-preview ${item.key}`}><i/><i/></span>
              {item.key === 'system' ? <Monitor size={15}/> : item.key === 'dark' ? <Moon size={15}/> : <Sun size={15}/>}{item.label}
            </button>)}
          </div>
        </section>

        <section className="section">
          <h2>消息颜色 · {theme === 'dark' ? '深色' : '浅色'}<button className="btn-icon small" aria-label="恢复默认" title="恢复默认" onClick={() => update({ ...appearance, colors: {} })}><RotateCcw size={15}/></button></h2>
          <div className="color-list">
            {colored.map(renderer => <label className="color-row" key={renderer.id}>
              <span>{renderer.color?.label}</span>
              <input type="color" value={colorOf(appearance, renderer, theme)} onChange={event => setColor(renderer.id, event.target.value)}/>
            </label>)}
          </div>
        </section>

        <section className="section">
          <h2>运行环境</h2>
          <dl className="facts">
            <dt>工作目录</dt><dd>{health?.workspace ?? '—'}</dd>
            <dt>数据目录</dt><dd>{health?.root ?? '—'}</dd>
          </dl>
        </section>
  </div>;
}
