import React, { useEffect, useState } from 'react';

// Plugins draw their own icons; the core only needs a component that accepts `size`.
function Sparkle({ size = 18 }) {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9z"/>
  </svg>;
}

// A slot component: the core renders it in the top bar and passes the plugin's own API.
function Counter({ host }) {
  const [count, setCount] = useState(() => host.storage.get('count', 0));
  useEffect(() => {
    const sync = () => setCount(host.storage.get('count', 0));
    window.addEventListener('hello-ui:count', sync);
    return () => window.removeEventListener('hello-ui:count', sync);
  }, [host]);
  const bump = () => {
    const next = count + 1;
    host.storage.set('count', next);
    window.dispatchEvent(new Event('hello-ui:count'));
  };
  return <button
    type="button"
    onClick={bump}
    title="示例计数"
    aria-label="示例计数"
    style={{ display: 'inline-flex', alignItems: 'center', gap: 6, height: 30, padding: '0 10px', border: '1px solid #3d453f', borderRadius: 999, background: 'transparent', color: '#a9b0a9', fontSize: 12 }}
  ><Sparkle size={14}/>{count}</button>;
}

// A route component: it gets the same props as every other route.
function HelloRoute({ host }) {
  const [sessions, setSessions] = useState(null);
  useEffect(() => {
    host.agent.listSessions().then(list => setSessions(list.length), () => setSessions(0));
  }, [host]);
  return <section style={{ padding: 24, display: 'flex', flexDirection: 'column', gap: 12, maxWidth: 560 }}>
    <h1 style={{ margin: 0, fontSize: 18 }}>Hello UI</h1>
    <p style={{ margin: 0, color: '#a9b0a9', lineHeight: 1.6 }}>会话数：{sessions ?? '…'}</p>
    <button
      type="button"
      onClick={() => host.commands.run('hello-ui.reset')}
      style={{ alignSelf: 'flex-start', height: 34, padding: '0 13px', border: '1px solid #3d453f', borderRadius: 7, background: '#212521', fontWeight: 600 }}
    >把顶栏计数清零</button>
  </section>;
}

export default {
  manifest: {
    id: 'hello-ui',
    name: 'Hello UI',
    version: '0.1.0',
    description: '示例界面插件：一个路由、一个顶栏组件和一条命令。',
  },
  activate(host) {
    host.ui.registerRoute({ id: 'hello', label: '示例', icon: Sparkle, component: HelloRoute, order: 500 });
    host.ui.registerSlot('topbar', Counter);
    // A new kind of bubble: nothing in the core knows about it. Its color shows up in the settings.
    // A new kind of bubble: nothing in the core knows about it. Its color shows up in the settings.
    host.ui.registerRenderer({
      id: 'hello-ui-shout',
      priority: 200,
      color: { label: '示例喊话', dark: '#f59e0b', light: '#f59e0b' },
      match: item => item.role === 'user' && item.content.startsWith('!'),
      render: ({ item }) => <article className="message message-user">
        <div className="capsule" style={host.ui.bubbleStyle('hello-ui-shout')}>
          <div className="message-text">📣 {item.content.slice(1)}</div>
        </div>
      </article>,
    });
    host.commands.register({
      id: 'hello-ui.reset',
      label: '把示例计数清零',
      run: () => {
        host.storage.set('count', 0);
        window.dispatchEvent(new Event('hello-ui:count'));
      },
    });
  },
};
