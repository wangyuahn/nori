import { createContext, useContext, useState } from 'react';
import { Blocks, Monitor, Moon, Palette, Puzzle, RotateCcw, SlidersHorizontal, Sparkles, Sun } from 'lucide-react';
import { useCore } from '../core';
import { applyAppearance, colorOf, loadAppearance, resolveTheme, saveAppearance, type Appearance, type ThemeChoice } from '../settings';
import type { RouteProps } from '../plugin-api';
import { ModelPicker } from './ModelPicker';
import { PythonRuntimeBanner } from './PythonRuntimeBanner';
import { PluginsPanel } from './PluginsPage';

const THEMES: { key: ThemeChoice; label: string }[] = [
  { key: 'system', label: '跟随系统' },
  { key: 'dark', label: '深色' },
  { key: 'light', label: '浅色' },
];

export type SettingsTab = 'model' | 'appearance' | 'plugins' | 'system' | 'extensions';
export const SettingsTabContext = createContext<{ tab: SettingsTab; select: (tab: SettingsTab) => void }>({
  tab: 'model',
  select: () => undefined,
});

const SECTION_META: Record<SettingsTab, { title: string; description: string }> = {
  model: { title: '模型', description: '默认模型、模型服务商与各身份的模型行为' },
  appearance: { title: '外观', description: '主题与对话气泡颜色' },
  plugins: { title: '插件', description: '安装、启停与更新插件，查看插件源和提示词' },
  system: { title: '工具与运行', description: '全局工具权限与运行目录' },
  extensions: { title: '扩展设置', description: '插件提供的其他设置项' },
};

export function SettingsPage({ host, initialTab }: RouteProps & { initialTab?: SettingsTab }) {
  const { tab: contextTab, select } = useContext(SettingsTabContext);
  const tab = initialTab ?? contextTab;
  const setTab = (next: SettingsTab) => { if (!initialTab) select(next); };

  const { health, pluginHost, runtime, updateSettings, renderSlot } = useCore();
  const [appearance, setAppearance] = useState<Appearance>(loadAppearance);
  const theme = resolveTheme(appearance.theme);
  const colored = pluginHost.renderers.filter(renderer => renderer.color);
  const hasExtensionSettings = pluginHost.contributions('settings').length > 0;
  const activeTab = tab === 'extensions' && !hasExtensionSettings ? 'model' : tab;

  const update = (next: Appearance) => {
    setAppearance(next);
    saveAppearance(next);
    applyAppearance(next, pluginHost.renderers, pluginHost.bubbleColors);
  };

  const setColor = (id: string, value: string) => update({
    ...appearance,
    colors: { ...appearance.colors, [id]: { ...appearance.colors[id], [theme]: value } },
  });

  const navItems: { id: SettingsTab; label: string; icon: typeof Sparkles }[] = [
    { id: 'model', label: '模型', icon: Sparkles },
    { id: 'appearance', label: '外观', icon: Palette },
    { id: 'plugins', label: '插件', icon: Blocks },
    { id: 'system', label: '工具与运行', icon: SlidersHorizontal },
    ...(hasExtensionSettings ? [{ id: 'extensions' as const, label: '扩展设置', icon: Puzzle }] : []),
  ];
  const meta = SECTION_META[activeTab];

  return <div className="settings-shell">
    <nav className="settings-nav" aria-label="设置分栏">
      {navItems.map(item => <button
        key={item.id}
        type="button"
        className={activeTab === item.id ? 'active' : ''}
        aria-current={activeTab === item.id ? 'page' : undefined}
        onClick={() => setTab(item.id)}
      >
        <item.icon size={16}/><span>{item.label}</span>
      </button>)}
    </nav>
    <div className="settings-main">
      <header className="settings-heading">
        <h2>{meta.title}</h2>
        <p>{meta.description}</p>
      </header>
      <div className="settings-content" key={activeTab}>
        {activeTab === 'model' && <>
          <PythonRuntimeBanner/>
          <section className="section model-defaults">
            <h2>默认模型</h2>
            <div><strong>Task</strong><ModelPicker label="Task "/></div>
            {Object.entries(runtime?.profiles??{}).filter(([,p])=>p.independent_model).map(([id,p])=>
              <div key={id}><strong>{p.label}</strong><ModelPicker label={`${p.label} `} profile={id}/></div>)}
          </section>
          {renderSlot('modelSettings')}
          {runtime && Object.entries(runtime.profiles).some(([,p])=>p.choices.length>0) && <section className="section">
            <h2>自主程度</h2>
            <div className="profile-choices">
              {Object.entries(runtime.profiles).map(([id,p])=>p.choices.length>0 && <div className="profile-choice" key={id}>
                <strong>{p.label}</strong>
                <div className="segmented">{p.choices.map(choice=><button type="button" key={choice} aria-pressed={(runtime.settings.profile_choices[id]??p.choices[0])===choice}
                  onClick={()=>void updateSettings({profile_choices:{...runtime.settings.profile_choices,[id]:choice}})}>{choice}</button>)}</div>
              </div>)}
            </div>
          </section>}
        </>}

        {activeTab === 'appearance' && <>
          <section className="section">
            <h2>主题</h2>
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
              {pluginHost.bubbleColors.map(color => <label className="color-row" key={color.id}>
                <span>{color.label}</span>
                <input type="color" value={appearance.colors[color.id]?.[theme] ?? color[theme]} onChange={event => setColor(color.id, event.target.value)}/>
              </label>)}
            </div>
          </section>
        </>}

        {activeTab === 'plugins' && <PluginsPanel host={host}/>}

        {activeTab === 'system' && <>
          {runtime && <section className="section"><h2>全局工具权限</h2>
            <div className="tool-permissions">{runtime.tools.map(name=>{
              const disabled=runtime.settings.disabled_tools;
              return <label key={name}><input type="checkbox" checked={!disabled.includes(name)} onChange={e=>void updateSettings({disabled_tools:e.target.checked?disabled.filter(n=>n!==name):[...disabled,name]})}/>{name}</label>;
            })}</div>
          </section>}
          <section className="section">
            <h2>运行环境</h2>
            <dl className="facts">
              <dt>工作目录</dt><dd>{health?.workspace ?? '—'}</dd>
              <dt>数据目录</dt><dd>{health?.root ?? '—'}</dd>
            </dl>
          </section>
        </>}

        {activeTab === 'extensions' && hasExtensionSettings && <div className="settings-extensions">{renderSlot('settings')}</div>}
      </div>
    </div>
  </div>;
}
