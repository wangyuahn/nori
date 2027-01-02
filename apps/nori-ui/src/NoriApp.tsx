import * as React from 'react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Activity, Blocks, FileJson, Folder, MessageSquare, Settings, SlidersHorizontal, SquarePen, X } from 'lucide-react';
import { SettingsTabContext, type SettingsTab } from './components/SettingsPage';
import { FloatingWindow } from './components/FloatingWindow';
import { BridgeClient, type Health, type Runtime, type ModelOption } from './api';
import { CoreContext, useCore, type CoreState } from './core';
import { PluginHost } from './plugin-host';
import { getDesktopBridge } from './desktop';
import { applyAppearance, loadAppearance, watchSystemTheme } from './settings';
import { ActivityPage } from './components/ActivityPage';
import { ContextPanel } from './components/ContextPanel';
import { BackgroundCommandPage } from './components/BackgroundCommandPage';
import { Conversation } from './components/Conversation';
import { PluginsPage } from './components/PluginsPage';
import { PythonRuntimeBanner } from './components/PythonRuntimeBanner';
import { ErrorBanner } from './components/ErrorBanner';
import { SettingsPage } from './components/SettingsPage';
import { CoreTurnHeader, CoreWorkGroup, coreRenderers } from './components/renderers';
import { PluginBoundary } from './components/PluginBoundary';
import { WindowControls } from './components/WindowControls';
import { WorkspacePicker } from './components/WorkspacePicker';
import { SessionControlDialog } from './components/SessionControlDialog';
import type { NoriPlugin, PluginInfo, RouteProps, Session } from './plugin-api';

const ROUTE_KEY = 'nori.core.route';
const SESSION_KEY = 'nori.core.session';
const WORKSPACE_KEY = 'nori.core.workspace';
const HOME_ROUTE = 'conversation';
const PANEL_MS = 160;
const overlays = ['plugins', 'settings', 'activity'];
const sessionSig = (arr: Session[]) => arr
  .map(s => `${s.id}:${s.status}:${s.updated_at_ms}:${s.title}:${s.summary ?? ''}:${s.group ?? ''}:${s.archived ? 1 : 0}:${(s.skills ?? []).join(',')}`)
  .join('|');
const compact = window.matchMedia('(max-width: 1100px)');
const panelWidth = (kind: 'activity' | 'context') => {
  const fallback = kind === 'activity' ? 340 : 440;
  const value=localStorage.getItem(`nori.core.panel.${kind}`);
  const saved=value===null?fallback:Number(value);
  return Number.isFinite(saved) && saved >= 300 ? Math.max(300,Math.min(saved, window.innerWidth - 340)) : fallback;
};

// UI plugins are bundles that render with this React instance.
(globalThis as { __NORI__?: { react: typeof React } }).__NORI__ = { react: React };

export function NoriApp() {
  const [client] = useState(() => new BridgeClient());
  const [host] = useState(() => {
    const registry = new PluginHost(client);
    registry.setCoreRoutes([
      { id: HOME_ROUTE, label: '对话', icon: MessageSquare, component: ConversationRoute, order: 0 },
      { id: 'activity', label: '活动', icon: Activity, component: ActivityPage, order: 100 },
      { id: 'plugins', label: '插件', icon: Blocks, component: PluginsPage, order: 900 },
      { id: 'settings', label: '设置', icon: Settings, component: SettingsPage, order: 1000 },
    ]);
    registry.setCoreRenderers(coreRenderers);
    registry.setCoreTurnHeader(CoreTurnHeader);
    registry.setCoreWorkGroup(CoreWorkGroup);
    return registry;
  });
  const [revision, setRevision] = useState(0);
  const [route, setRoute] = useState(() => {
    const saved = localStorage.getItem(ROUTE_KEY) ?? HOME_ROUTE;
    return overlays.includes(saved) ? HOME_ROUTE : saved;
  });
  const [sessions, setSessions] = useState<Session[]>([]);
  const [sessionId, setSessionId] = useState<string | null>(() => localStorage.getItem(SESSION_KEY));
  const [pendingWorkspace, setPendingWorkspace] = useState<string | undefined>(() => localStorage.getItem(WORKSPACE_KEY) || undefined);
  const [pendingGroup, setPendingGroup] = useState('');
  const [pendingSkills, setPendingSkills] = useState<string[]>([]);
  const [controlOpen, setControlOpen] = useState(false);
  const [working, setWorking] = useState(false);
  const [panel, setPanel] = useState<string | null>(null);
  const [widths,setWidths]=useState<Record<string, number>>({activity:panelWidth('activity'),context:panelWidth('context')});
  const [resizing,setResizing]=useState(false);
  const [modal, setModal] = useState<string | null>(null);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>('model');
  const [runtime,setRuntime]=useState<Runtime|null>(null);
  const [models,setModels]=useState<ModelOption[]>([]);
  const contextDirty = useRef(false);
  const [bgTaskCount, setBgTaskCount] = useState(0);
  useEffect(() => {
    let active = true;
    const poll = () => {
      void client.listBackground().then(list => { if (active) setBgTaskCount(list.length); }, () => undefined);
      void client.listSessions().then(list => {
        if (!active) return;
        setSessions(prev => sessionSig(prev) === sessionSig(list) ? prev : list);
      }, () => undefined);
    };
    poll();
    const timer = window.setInterval(poll, 4000);
    return () => { active = false; window.clearInterval(timer); };
  }, [client]);

  // Status dot: red when failed activities exist (takes priority), green when something is running.
  // Idle and archived sessions never light the dot.
  const activityDot: 'failed' | 'running' | null = sessions.some(session => !session.profile && !session.archived && session.status === 'failed')
    ? 'failed'
    : sessions.some(session => !session.profile && !session.archived && session.status === 'running') || bgTaskCount > 0
      ? 'running'
      : null;

  const canLeaveContext = useCallback(() => !contextDirty.current || window.confirm('放弃未保存的上下文修改？'), []);
  const togglePanel = useCallback((next: typeof panel) => {
    if (!canLeaveContext()) return;
    setPanel(previous => previous === next ? null : next);
  }, [canLeaveContext]);
  const [panelMount, setPanelMount] = useState<{ kind: string; open: boolean } | null>(null);
  const panelRaf = useRef(0);
  const panelTimer = useRef(0);
  useEffect(() => {
    if (panel) {
      setPanelMount(previous => previous ? { kind: panel, open: true } : { kind: panel, open: false });
    } else {
      setPanelMount(previous => previous ? { ...previous, open: false } : null);
    }
  }, [panel]);
  useEffect(() => {
    if (!panelMount || panelMount.open) return;
    if (panel) {
      panelRaf.current = requestAnimationFrame(() => {
        panelRaf.current = requestAnimationFrame(() => {
          setPanelMount(current => current && panel ? { ...current, open: true } : current);
        });
      });
    } else {
      panelTimer.current = window.setTimeout(() => {
        setPanelMount(current => current && !current.open ? null : current);
      }, PANEL_MS);
    }
    return () => {
      cancelAnimationFrame(panelRaf.current);
      window.clearTimeout(panelTimer.current);
    };
  }, [panelMount, panel]);
  useEffect(() => {
    host.setPanelOpener(id => { if (canLeaveContext()) setPanel(id); });
    return () => host.setPanelOpener(null);
  }, [host, canLeaveContext]);
  useEffect(()=>{
    if (!resizing || compact.matches || !panel) return;
    const move=(event:PointerEvent)=>{
      if(event.pointerType==='mouse' && !(event.buttons&1)) return;
      const width=Math.round(Math.max(300,Math.min(panel==='activity'?680:860,window.innerWidth-event.clientX)));
      setWidths(value=>({...value,[panel]:width}));
    };
    const up=()=>setResizing(false);
    window.addEventListener('pointermove',move);
    window.addEventListener('pointerup',up,{once:true});
    return ()=>{window.removeEventListener('pointermove',move);window.removeEventListener('pointerup',up);};
  },[resizing,panel]);
  useEffect(()=>{
    if(!panel || resizing || compact.matches) return;
    localStorage.setItem(`nori.core.panel.${panel}`,String(widths[panel]));
  },[widths,panel,resizing]);
  const [health, setHealth] = useState<Health | null>(null);
  const [offline, setOffline] = useState(false);
  const [notice, setNotice] = useState('');
  const [pluginErrors, setPluginErrors] = useState<Record<string, string>>({});
  const loadToken = useRef(0);
  const hostForComponents = useMemo(() => host.hostForComponents(), [host]);

  useEffect(() => host.onChange(() => setRevision(value => value + 1)), [host]);

  useEffect(() => {
    document.documentElement.dataset.platform = getDesktopBridge()?.platform ?? '';
  }, []);

  // The theme and the renderers' colors follow the settings and whatever plugins have registered.
  useEffect(() => {
    const apply = () => applyAppearance(loadAppearance(), host.renderers, host.bubbleColors);
    apply();
    return watchSystemTheme(apply);
  }, [host, revision]);

  const refreshSessions = useCallback(async () => {
    const next = await client.listSessions();
    setSessions(prev => sessionSig(prev) === sessionSig(next) ? prev : next);
  }, [client]);

  const upsertSession = useCallback((session: Session) => {
    setSessions(current => {
      const index = current.findIndex(item => item.id === session.id);
      if (index < 0) return [session, ...current];
      if (sessionSig([current[index]]) === sessionSig([session]) && current[index].summary === session.summary && current[index].last_error === session.last_error) return current;
      const next = current.slice();
      next[index] = session;
      return next;
    });
  }, []);

  // Keep the top-bar activity dot in sync when the activity panel is opened or closed.
  useEffect(() => {
    void refreshSessions().catch(() => undefined);
    void client.listBackground().then(list => setBgTaskCount(list.length)).catch(() => undefined);
  }, [panel, refreshSessions, client]);

  useEffect(() => {
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || modal || controlOpen || event.defaultPrevented) return;
      if (panel) togglePanel(null);
    };
    window.addEventListener('keydown', keydown);
    return () => {
      window.removeEventListener('keydown', keydown);
    };
  }, [modal, controlOpen, panel, togglePanel]);

  // The server may go away and come back; the status bar says so instead of the window going quiet.
  useEffect(() => {
    let timer = 0;
    const check = () => {
      void client.health().then(value => {
        setHealth(value);
        setOffline(false);
      }, () => setOffline(true));
    };
    check();
    timer = window.setInterval(check, 4000);
    void refreshSessions().catch(() => undefined);
    return () => window.clearInterval(timer);
  }, [client, refreshSessions]);

  // What nothing handled: an unhandled rejection or an error thrown outside React. It is shown, not lost.
  useEffect(() => {
    const onRejection = (event: PromiseRejectionEvent) => setNotice(`未处理的错误：${message(event.reason)}`);
    const onError = (event: ErrorEvent) => setNotice(`界面出错：${event.message}`);
    window.addEventListener('unhandledrejection', onRejection);
    window.addEventListener('error', onError);
    return () => {
      window.removeEventListener('unhandledrejection', onRejection);
      window.removeEventListener('error', onError);
    };
  }, []);

  useEffect(() => {
    if (!sessionId) {
      setWorking(false);
      return;
    }
    const stop = client.openEvents(sessionId);
    // The session may be running (or have failed) before this window looked: ask, then follow the events.
    let active = true;
    const follow = () => void client.getSession(sessionId).then(session => {
      if (active) setWorking(session.status === 'running');
    }, () => undefined);
    follow();
    const off = client.subscribe(event => {
      if (event.session_id !== sessionId) return;
      if (event.type === 'turn_started') {
        setWorking(true);
        setSessions(list => list.map(item => item.id === sessionId ? { ...item, status: 'running' } : item));
      }
      if (event.type === 'turn_finished' || event.type === 'turn_failed') {
        setWorking(false);
        void refreshSessions().catch(() => undefined);
      }
      if (event.type === 'stream_reset' || event.type === 'stream_lagged') follow();
    });
    return () => {
      active = false;
      off();
      stop();
    };
  }, [client, sessionId, refreshSessions]);

  const loadPlugins = useCallback(async () => {
    const token = ++loadToken.current;
    let list: PluginInfo[];
    try {
      list = await client.list();
    } catch {
      return; // The server is not reachable; what is loaded stays as it is.
    }
    if (token !== loadToken.current) return;
    const wanted = new Map(list.filter(info => info.enabled && info.ui).map(info => [info.id, info]));
    for (const id of host.activePluginIds) if (!wanted.has(id)) host.deactivate(id);
    const errors: Record<string, string> = {};
    for (const [id, info] of wanted) {
      try {
        const module = await import(/* @vite-ignore */ `${info.ui}?v=${Date.now()}`);
        const plugin = module.default as NoriPlugin | undefined;
        if (!plugin?.manifest?.id || typeof plugin.activate !== 'function') throw new Error('模块没有导出 NoriPlugin');
        host.activate(plugin);
      } catch (reason) {
        // The version that is already running stays in place until the new one loads.
        errors[id] = message(reason);
      }
    }
    if (token === loadToken.current) setPluginErrors(errors);
  }, [client, host]);

  useEffect(() => {
    void loadPlugins();
    return client.onChange(() => void loadPlugins());
  }, [client, loadPlugins]);

  const [viewingCommand, setViewingCommand] = useState<string | null>(null);
  useEffect(() => {
    if (viewingCommand) setControlOpen(false);
  }, [viewingCommand]);

  const navigate = useCallback((id: string) => {
    setViewingCommand(null);
    if (id === 'plugins' && host.ownerOf('plugins') !== 'core') {
      setModal('plugins');
      return;
    }
    if (id === 'settings' || id === 'plugins') {
      if (id === 'plugins') setSettingsTab('plugins');
      setModal('settings');
      return;
    }
    setModal(null);
    if (id === 'activity') {
      if (canLeaveContext()) setPanel('activity');
      return;
    }
    if (id !== HOME_ROUTE && !canLeaveContext()) return;
    if (id !== HOME_ROUTE || compact.matches) setPanel(null);
    setRoute(id);
    localStorage.setItem(ROUTE_KEY, id);
  }, [canLeaveContext, host]);

  useEffect(() => {
    if (!localStorage.getItem(ROUTE_KEY) && host.defaultRoute) navigate(host.defaultRoute);
  }, [host, revision, navigate]);

  const selectSession = useCallback((id: string | null) => {
    setViewingCommand(null);
    setSessionId(id);
    if (id) localStorage.setItem(SESSION_KEY, id); else localStorage.removeItem(SESSION_KEY);
  }, []);

  const onSessionChange = useCallback((session: Session) => {
    selectSession(session.id);
    setSessions(current => [session, ...current.filter(item => item.id !== session.id)]);
  }, [selectSession]);
  useEffect(() => {
    host.setSessionOpener(id => { if (canLeaveContext()) { selectSession(id); navigate(HOME_ROUTE); } });
    return () => host.setSessionOpener(null);
  }, [host, canLeaveContext, selectSession, navigate]);

  const openProfile=useCallback(async (profile:string,label:string)=>{
    if(!canLeaveContext()) return;
    try {
      const session=await client.createSession({profile,title:label});
      onSessionChange(session);
      navigate(HOME_ROUTE);
    } catch (error) {setNotice(message(error));}
  },[client,onSessionChange,navigate,canLeaveContext]);

  useEffect(()=>{
    let active=true;
    let initial=true;
    let revision=0;
    const defaults=client.models().catch(()=>[] as string[]);
    const load=async()=>{
      const token=++revision;
      const data=await client.runtime();
      if(!active || token!==revision)return;
      setRuntime(data);
      const home=Object.entries(data.profiles).find(([,p])=>p.default);
      if(initial && home && !localStorage.getItem(SESSION_KEY)) void openProfile(home[0],home[1].label);
      initial=false;
      const catalogs=await Promise.all((data.providers??[]).map(id=>client.catalog(id).catch(()=>[])));
      const builtin=(await defaults).map(id=>({id,label:id}));
      if(active && token===revision)setModels([...builtin,...catalogs.flat()]);
    };
    const refresh=()=>void load().catch(()=>undefined);
    refresh();
    const off=client.onChange(refresh);
    window.addEventListener('focus',refresh);
    window.addEventListener('nori:models-changed',refresh);
    return ()=>{active=false;off();window.removeEventListener('focus',refresh);window.removeEventListener('nori:models-changed',refresh);};
  },[client,openProfile]);

  const onSessionRemoved = useCallback((id: string) => {
    setSessions(current => current.filter(item => item.id !== id));
    setSessionId(current => {
      if (current !== id) return current;
      localStorage.removeItem(SESSION_KEY);
      return null;
    });
  }, []);

  const reportPluginError = useCallback((label: string, error: Error) => {
    setPluginErrors(current => ({ ...current, [label]: `界面出错：${error.message}` }));
  }, []);

  const renderSlot = useCallback((name: string) => {
    const currentRoute = host.componentFor(route) ? route : HOME_ROUTE;
    return host.contributions(name).map(entry =>
      <PluginBoundary key={entry.id} label={entry.pluginId} onError={reportPluginError}>
        <entry.component host={hostForComponents} sessionId={sessionId} activeRoute={currentRoute}/>
      </PluginBoundary>);
  }, [host, hostForComponents, revision, reportPluginError, route, sessionId]);

  const openCommandCallback = useCallback((taskId: string | null) => {
    if (taskId) {
      setControlOpen(false);
      navigate(HOME_ROUTE);
      setViewingCommand(taskId);
    } else {
      setViewingCommand(null);
    }
  }, [navigate]);

  const core: CoreState = {
    runtime,models,
    sessionModels:Object.fromEntries(sessions.map(session=>[session.id,models.find(option=>option.id===(session.model_override?.model??runtime?.settings.model))])),
    newActivity:()=>openSession(null),
    openContextPanel:()=>{if(canLeaveContext())setPanel('context');},
    updateSettings:async patch=>{
      try {
        const settings=await client.updateSettings(patch);
        setRuntime(current=>current && {...current,settings});
      } catch(error) { setNotice(message(error)); }
    },
    client,
    pluginHost: host,
    pendingWorkspace,
    pendingGroup,
    setPendingGroup,
    pendingSkills,
    setPendingSkills,
    health,
    sessions,
    refreshSessions,
    upsertSession,
    pluginErrors,
    reloadPlugins: loadPlugins,
    renderSlot,
    slotReplaced: name => host.contributions(name).some(entry => entry.placement === 'replace'),
    onSessionRemoved,
    viewingCommand,
    openCommand: openCommandCallback,
  };

  const activeRoute = host.componentFor(route) ? route : HOME_ROUTE;
  const Shell = host.shell;
  const current = sessions.find(session => session.id === sessionId);
  useEffect(()=>{
    if (runtime && current?.profile && !runtime.profiles[current.profile]) selectSession(null);
  },[current?.profile,runtime,selectSession]);
  const home = activeRoute === HOME_ROUTE;
  const title = home ? current?.title || '新活动' : host.routes.find(item => item.id === activeRoute)?.label ?? '';
  const workspace = current?.workspace || pendingWorkspace || health?.workspace;
  const chooseWorkspace = useCallback((path: string | undefined) => {
    setPendingWorkspace(path);
    if (path) localStorage.setItem(WORKSPACE_KEY, path); else localStorage.removeItem(WORKSPACE_KEY);
  }, []);
  const changeSessionWorkspace = useCallback(async (path: string | undefined) => {
    if (!current || !path) return;
    try {
      const session = await client.updateWorkspace(current.id, path);
      onSessionChange(session);
    } catch (error) { setNotice(message(error)); }
  }, [client, current, onSessionChange]);
  const openSession = (id: string | null) => {
    if (!canLeaveContext()) return;
    selectSession(id);
    navigate(HOME_ROUTE);
  };
  const renderRoute = (id: string) => {
    const Route = host.componentFor(id);
    return Route && <PluginBoundary key={id} label={host.ownerOf(id) ?? id} onError={reportPluginError}>
      <Route host={hostForComponents} navigate={navigate} sessionId={sessionId} onSessionChange={onSessionChange}/>
    </PluginBoundary>;
  };
  const nav = (id: string) => {
    const item = host.routes.find(entry => entry.id === id)!;
    const pressed = modal ? modal === id || (id === 'settings' && modal === 'plugins') : id === activeRoute;
    return <button key={id} title={item.label} aria-label={item.label} aria-pressed={pressed} aria-current={!modal && id === activeRoute ? 'page' : undefined} onClick={() => navigate(id)}>
      <item.icon size={17}/>
    </button>;
  };

  const mountedPluginPanel = panelMount && panelMount.kind !== 'activity' && panelMount.kind !== 'context' ? host.panelFor(panelMount.kind) : undefined;
  const MountedPanelIcon = mountedPluginPanel?.icon;
  const mountedPanelWidth = panelMount ? (widths[panelMount.kind] ?? 420) : 420;

  const content = <main className="app-frame">
    {notice && <ErrorBanner className="global-banner" error={notice} onClose={() => setNotice('')} />}
    <div className="workspace">
      <header className="top-bar" data-drag-region="true">
        <button className="brand" title="对话" onClick={()=>navigate(HOME_ROUTE)}><img src="/nori.png" alt="Nori"/><span>Nori</span></button>
        <i className="status-dot" title={offline?'服务已断开':working?'处理中':'已连接'} data-status={offline?'failed':working?'running':'ready'}/>
        {Object.entries(runtime?.profiles??{}).map(([id,p])=><button key={id} className="profile-tab" aria-pressed={home && current?.profile===id} onClick={()=>void openProfile(id,p.label)}>{p.label}</button>)}
        {workspace && (current?.profile
          ? <WorkspacePicker value={current.workspace} fallback={health?.workspace} label="指导项目" onChange={path => void changeSessionWorkspace(path)}/>
          : home && !current
            ? <WorkspacePicker value={pendingWorkspace} fallback={health?.workspace} onChange={chooseWorkspace}/>
            : <span className="directory" title={workspace} data-drag-region><Folder size={16}/><span className="ellipsis" data-drag-region>{workspace.split(/[\\/]/).filter(Boolean).pop() || workspace}</span><span>{workspace.includes('\\') ? '\\' : '/'}</span></span>)}
        {(viewingCommand || !current?.profile || !home) && <strong className="ellipsis" title={viewingCommand && home ? '后台命令' : title} data-drag-region>{viewingCommand && home ? '后台命令' : title}</strong>}
        {/* Where the desktop window is dragged from. Only empty space carries it, so no button sits inside. */}
        <div className="top-bar-drag" data-drag-region/>
        <div className="top-bar-actions">
          {host.routes.filter(item=>item.pluginId!=='core').map(item=>nav(item.id))}
          {renderSlot('navigation')}
          {renderSlot('topbar')}
          <button title="新建活动" aria-label="新建活动" onClick={() => openSession(null)}><SquarePen size={17}/></button>
          {home && !viewingCommand && current && !current.profile && <button title="会话控制" aria-label="会话控制" aria-pressed={controlOpen} onClick={() => setControlOpen(true)}><SlidersHorizontal size={17}/><span>会话控制</span></button>}
          {home && <button title="上下文文件" aria-label="上下文文件" aria-pressed={panel === 'context'} onClick={() => togglePanel('context')}><FileJson size={17}/><span>上下文</span></button>}
          <button title={activityDot === 'failed' ? '活动（有失败的活动）' : activityDot === 'running' ? '活动（有正在运行的活动）' : '活动'} aria-label="活动" aria-pressed={panel === 'activity'} onClick={() => togglePanel('activity')}><Activity size={17}/><span>活动</span>{activityDot && <i className="activity-badge-dot" data-kind={activityDot} aria-hidden="true"/>}</button>
          {nav('settings')}
        </div>
        <WindowControls/>
      </header>
      <PythonRuntimeBanner/>
      <div className="content-area">{viewingCommand && activeRoute === HOME_ROUTE ? <BackgroundCommandPage key={viewingCommand} taskId={viewingCommand}/> : renderRoute(activeRoute)}{renderSlot('workspace')}</div>
    </div>
    {panelMount && <>
      <button className={`scrim right${panelMount.open ? '' : ' closed'}`} onClick={() => togglePanel(null)} aria-label="关闭侧栏"/>
      <aside className={`inspector ${panelMount.kind}${panelMount.open ? ' open' : ' closed'}${resizing?' resizing':''}`} aria-label={panelMount.kind === 'activity' ? '活动' : panelMount.kind === 'context' ? '上下文文件' : mountedPluginPanel?.label ?? '面板'} style={{'--panel-width':`${mountedPanelWidth}px`} as React.CSSProperties}>
        <div className="inspector-inner" key={panelMount.kind}>
          <button className="panel-resize" type="button" role="separator" aria-orientation="vertical" aria-label="调整侧栏宽度"
            aria-valuemin={300} aria-valuemax={panelMount.kind==='activity'?680:860} aria-valuenow={mountedPanelWidth}
            title="拖动调整宽度" onPointerDown={event=>{if(compact.matches)return;event.preventDefault();setResizing(true);}} onPointerUp={()=>setResizing(false)}
            onKeyDown={event=>{const delta=event.shiftKey?40:16;if(event.key==='ArrowLeft'||event.key==='ArrowRight'){event.preventDefault();const amount=event.key==='ArrowLeft'?delta:-delta;setWidths(value=>({...value,[panelMount.kind]:Math.max(300,Math.min(panelMount.kind==='activity'?680:860,(value[panelMount.kind]??420)+amount))}));}}}>
            <i/>
          </button>
          <header className="panel-header">
            <h1>{panelMount.kind === 'activity' ? <><Activity size={18}/>活动</> : panelMount.kind === 'context' ? <><FileJson size={18}/>上下文文件</> : mountedPluginPanel && MountedPanelIcon ? <><MountedPanelIcon size={18}/>{mountedPluginPanel.label}</> : null}</h1>
            <button className="btn-icon" aria-label="关闭" title="关闭" onClick={() => togglePanel(null)}><X size={18}/></button>
          </header>
          {panelMount.kind === 'activity' ? renderRoute('activity') : panelMount.kind === 'context'
            ? <ContextPanel key={sessionId} agent={host.agent} sessionId={sessionId} dirtyRef={contextDirty}/>
            : mountedPluginPanel ? <div className="panel-plugin-body"><PluginBoundary key={panelMount.kind} label={mountedPluginPanel.label} onError={reportPluginError}><mountedPluginPanel.component host={hostForComponents} sessionId={sessionId}/></PluginBoundary></div> : null}
        </div>
      </aside>
    </>}
    {modal && <FloatingWindow title={modal === 'settings' ? '设置' : '插件'} className={modal === 'settings' ? 'settings-dialog' : undefined} onClose={() => setModal(null)}>
      {modal === 'settings'
        ? <SettingsTabContext.Provider value={{ tab: settingsTab, select: setSettingsTab }}>{renderRoute('settings')}</SettingsTabContext.Provider>
        : renderRoute(modal)}
    </FloatingWindow>}
    {controlOpen && home && !viewingCommand && current && !current.profile && <SessionControlDialog session={current} onClose={() => setControlOpen(false)}/>}
  </main>;

  return <CoreContext.Provider value={core}>
    {Shell
      ? <PluginBoundary label="外壳" fallback={content}><Shell activeRoute={activeRoute} navigate={navigate}>{content}</Shell></PluginBoundary>
      : content}
  </CoreContext.Provider>;
}

function ConversationRoute({ host, sessionId, onSessionChange }: RouteProps) {
  const core = useCore();
  const replaced = core.slotReplaced('composer');
  return <Conversation
    agent={host.agent}
    host={host}
    sessionId={sessionId}
    onSessionChange={onSessionChange}
    workspace={core.pendingWorkspace}
    pendingGroup={core.pendingGroup}
    onPendingGroupChange={core.setPendingGroup}
    pendingSkills={core.pendingSkills}
    onPendingSkillsChange={core.setPendingSkills}
    composerExtras={replaced ? null : core.renderSlot('composer')}
    aboveComposer={core.renderSlot('aboveComposer')}
    composerReplacement={replaced ? core.renderSlot('composer') : null}
  />;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
