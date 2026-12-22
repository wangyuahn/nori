import { useCallback, useEffect, useState } from 'react';
import { CircleAlert, Check, Download, Link2, RefreshCw, Search, Trash2, X } from 'lucide-react';
import { useCore } from '../core';
import type { InstallReport, PluginInfo, PluginHostApi, PromptSection, Registry, RouteProps, SearchHit } from '../plugin-api';

export function PluginsPage({ host }: RouteProps) {
  return <PluginsPanel host={host}/>;
}

export function PluginsPanel({ host }: { host: PluginHostApi }) {
  const [tab, setTab] = useState('已安装');
  const { pluginErrors, reloadPlugins } = useCore();
  const [plugins, setPlugins] = useState<PluginInfo[]>([]);
  const [registries, setRegistries] = useState<Registry[]>([]);
  const [prompts, setPrompts] = useState<PromptSection[]>([]);
  const [spec, setSpec] = useState('');
  const [query, setQuery] = useState('');
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [registryName, setRegistryName] = useState('');
  const [registryUrl, setRegistryUrl] = useState('');
  const [notice, setNotice] = useState<{ kind: 'ok' | 'error'; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const [list, sources, sections] = await Promise.all([
        host.packages.list(), host.packages.registries(), host.agent.listPrompts(),
      ]);
      setPlugins(list);
      setRegistries(sources);
      setPrompts(sections);
    } catch (reason) {
      setNotice({ kind: 'error', text: message(reason) });
    }
  }, [host]);

  useEffect(() => {
    void refresh();
    return host.packages.onChange(() => void refresh());
  }, [host, refresh]);

  const run = async (action: () => Promise<string>) => {
    setBusy(true);
    setNotice(null);
    try {
      const text = await action();
      await refresh();
      await reloadPlugins();
      setNotice({ kind: 'ok', text });
    } catch (reason) {
      setNotice({ kind: 'error', text: message(reason) });
    } finally {
      setBusy(false);
    }
  };

  const install = (specs: string[]) => run(async () => describe(await host.packages.install(specs)));

  return <div className="plugins-panel">
    <div className="plugins-toolbar">
      <div className="segmented" role="group" aria-label="插件管理">
        {['已安装', '安装', '插件源', '提示词'].map(name => <button key={name} type="button" aria-pressed={name === tab} onClick={() => setTab(name)}>{name}</button>)}
      </div>
      {tab === '已安装' && plugins.length > 0 && <button className="btn" type="button" disabled={busy} onClick={() => void run(async () => describe(await host.packages.update()))}>
        <RefreshCw size={14}/>全部更新
      </button>}
    </div>
    <div className="plugins-tab-body" key={tab}>
      {notice && <div className={`banner ${notice.kind}`} role="status">
        {notice.kind === 'error' ? <CircleAlert size={14}/> : <Check size={14}/>}
        <span>{notice.text}</span>
        <button className="btn-icon small" type="button" aria-label="关闭提示" onClick={() => setNotice(null)}><X size={14}/></button>
      </div>}

      {tab === '已安装' && <section className="section plugins-installed">
        <div className="plugins-summary"><span>已安装 {plugins.length} 个插件</span></div>
        {plugins.length === 0
          ? <div className="panel-empty">暂无插件<button className="btn primary" onClick={() => setTab('安装')}><Download size={14}/>安装插件</button></div>
          : <div className="plugin-list">{plugins.map(plugin => {
            const error = plugin.error ?? pluginErrors[plugin.id];
            return <article className="plugin-row" key={plugin.id}>
              <div className="plugin-main">
                <div className="plugin-title">
                  <strong>{plugin.name}</strong>
                  <span className="tag">{plugin.version}</span>
                  {plugin.has_process && <span className="tag">进程</span>}
                  {plugin.ui && <span className="tag">界面</span>}
                  {plugin.prompts > 0 && <span className="tag">提示词 {plugin.prompts}</span>}
                  {plugin.running && <span className="tag live">运行中</span>}
                </div>
                {plugin.description && <p className="plugin-description">{plugin.description}</p>}
                <div className="plugin-meta">
                  <code>{plugin.id}</code>
                  <span>{sourceLabel(plugin)}</span>
                  {Object.entries(plugin.dependencies).map(([id, requirement]) =>
                    <span key={id}>依赖 {id} {requirement}</span>)}
                </div>
                {error && <p className="plugin-error"><CircleAlert size={13}/><span>{error}</span></p>}
              </div>
              <div className="plugin-actions">
                <button
                  className={`switch${plugin.enabled ? ' on' : ''}`}
                  type="button"
                  role="switch"
                  aria-checked={plugin.enabled}
                  aria-label={`${plugin.enabled ? '停用' : '启用'} ${plugin.name}`}
                  title={plugin.enabled ? '停用' : '启用'}
                  disabled={busy}
                  onClick={() => void run(async () => {
                    await host.packages.setEnabled(plugin.id, !plugin.enabled);
                    return `${plugin.name} 已${plugin.enabled ? '停用' : '启用'}`;
                  })}
                ><span/></button>
                <button
                  className={`btn danger${confirmRemove === plugin.id ? ' confirm' : ''}`}
                  type="button"
                  disabled={busy}
                  aria-label={`卸载 ${plugin.name}`}
                  onBlur={() => setConfirmRemove(current => current === plugin.id ? null : current)}
                  onClick={() => {
                    if (confirmRemove !== plugin.id) {
                      setConfirmRemove(plugin.id);
                      return;
                    }
                    setConfirmRemove(null);
                    void run(async () => {
                      const removed = await host.packages.remove(plugin.id);
                      return `已卸载 ${removed.removed.join('、')}`;
                    });
                  }}
                >{confirmRemove === plugin.id ? '确认卸载' : <><Trash2 size={14}/>卸载</>}</button>
              </div>
            </article>;
          })}</div>}
      </section>}

      {tab === '提示词' && <section className="section">
        <h2>系统提示词片段</h2>
        {prompts.length === 0
          ? <p className="empty">暂无提示词片段</p>
          : <ul className="hit-list prompt-list">{prompts.map(section => <li key={section.name}>
            <div className="hit-main"><strong>{section.name}</strong><span className="tag">优先级 {section.priority}</span></div>
            <pre>{section.text}</pre>
          </li>)}</ul>}
      </section>}

      {tab === '安装' && <>
        <section className="section">
          <h2>从包或目录安装</h2>
          <form className="field-row" onSubmit={event => { event.preventDefault(); if (spec.trim()) void install([spec.trim()]); }}>
            <input
              className="text-input"
              aria-label="要安装的包"
              placeholder="id、id@版本、本地目录或 .tar.gz"
              value={spec}
              onChange={event => setSpec(event.target.value)}
            />
            <button className="btn primary" type="submit" disabled={busy || !spec.trim()}><Download size={14}/>安装</button>
            <button className="btn" type="button" disabled={busy || !spec.trim()} title="把一个目录当作插件使用，不复制文件" onClick={() => void run(async () => {
              const linked = await host.packages.link(spec.trim());
              return `已链接 ${linked.name} ${linked.version}`;
            })}><Link2 size={14}/>链接</button>
          </form>
        </section>

        <section className="section">
          <h2>搜索插件</h2>
          <form className="field-row" onSubmit={event => {
            event.preventDefault();
            void host.packages.search(query).then(setHits, reason => setNotice({ kind: 'error', text: message(reason) }));
          }}>
            <input
              className="text-input"
              aria-label="搜索插件"
              placeholder="在已添加的源里搜索"
              value={query}
              onChange={event => setQuery(event.target.value)}
            />
            <button className="btn" type="submit"><Search size={14}/>搜索</button>
          </form>
          {hits && (hits.length === 0
            ? <p className="empty">没有结果。</p>
            : <ul className="hit-list plugin-results">{hits.map(hit => <li key={hit.id}>
              <div className="hit-main"><strong>{hit.id}</strong><span className="tag">{hit.latest}</span>{hit.installed && <span className="tag live">已装 {hit.installed}</span>}</div>
              {hit.description && <p>{hit.description}</p>}
              <button className="btn" type="button" disabled={busy} onClick={() => void install([`${hit.id}@=${hit.latest}`])}><Download size={14}/>安装</button>
            </li>)}</ul>)}
        </section>
      </>}

      {tab === '插件源' && <section className="section">
        <h2>插件源</h2>
        {registries.length > 0 && <ul className="registry-list">{registries.map(registry => <li key={registry.name}>
          <strong>{registry.name}</strong>
          <span className="registry-url" title={registry.url}>{registry.url}</span>
          <button className="btn-icon small" type="button" aria-label={`移除源 ${registry.name}`} title="移除" disabled={busy} onClick={() => void run(async () => {
            await host.packages.removeRegistry(registry.name);
            return `已移除源 ${registry.name}`;
          })}><X size={14}/></button>
        </li>)}</ul>}
        <form className="field-row" onSubmit={event => {
          event.preventDefault();
          if (!registryName.trim() || !registryUrl.trim()) return;
          void run(async () => {
            await host.packages.addRegistry(registryName.trim(), registryUrl.trim());
            setRegistryName('');
            setRegistryUrl('');
            return `已添加源 ${registryName.trim()}`;
          });
        }}>
          <input className="text-input narrow" aria-label="源名称" placeholder="名称" value={registryName} onChange={event => setRegistryName(event.target.value)}/>
          <input className="text-input" aria-label="源地址" placeholder="index.json 的地址或本地路径" value={registryUrl} onChange={event => setRegistryUrl(event.target.value)}/>
          <button className="btn" type="submit" disabled={busy || !registryName.trim() || !registryUrl.trim()}>添加源</button>
        </form>
      </section>}
    </div>
  </div>;
}

function describe(report: InstallReport): string {
  const parts: string[] = [];
  if (report.installed.length) parts.push(`已安装 ${report.installed.map(item => `${item.id} ${item.version}`).join('、')}`);
  if (report.removed.length) parts.push(`已移除 ${report.removed.join('、')}`);
  if (!parts.length) parts.push(report.unchanged.length ? '已经是最新' : '没有变化');
  return parts.join('；');
}

function sourceLabel(plugin: PluginInfo): string {
  const source = plugin.source;
  if (!source) return '';
  if (source.type === 'registry') return `源 ${source.registry}`;
  if (source.type === 'local') return `本地 ${source.path}`;
  return `链接 ${source.path}`;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
