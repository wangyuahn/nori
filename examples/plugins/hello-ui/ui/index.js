// host-react:react
var R = globalThis.__NORI__.react;
var react_default = R;
var { Activity, Children, Component, Fragment, Profiler, PureComponent, StrictMode, Suspense, ViewTransition, __CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE, __COMPILER_RUNTIME, act, addTransitionType, cache, cacheSignal, captureOwnerStack, cloneElement, createContext, createElement, createRef, forwardRef, isValidElement, lazy, memo, startTransition, unstable_useCacheRefresh, use, useActionState, useCallback, useContext, useDebugValue, useDeferredValue, useEffect, useEffectEvent, useId, useImperativeHandle, useInsertionEffect, useLayoutEffect, useMemo, useOptimistic, useReducer, useRef, useState, useSyncExternalStore, useTransition, version } = R;

// examples/plugins/hello-ui/src/index.jsx
function Sparkle({ size = 18 }) {
  return /* @__PURE__ */ react_default.createElement("svg", { width: size, height: size, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: "2", strokeLinecap: "round", strokeLinejoin: "round", "aria-hidden": "true" }, /* @__PURE__ */ react_default.createElement("path", { d: "M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9z" }));
}
function Counter({ host }) {
  const [count, setCount] = useState(() => host.storage.get("count", 0));
  useEffect(() => {
    const sync = () => setCount(host.storage.get("count", 0));
    window.addEventListener("hello-ui:count", sync);
    return () => window.removeEventListener("hello-ui:count", sync);
  }, [host]);
  const bump = () => {
    const next = count + 1;
    host.storage.set("count", next);
    window.dispatchEvent(new Event("hello-ui:count"));
  };
  return /* @__PURE__ */ react_default.createElement(
    "button",
    {
      type: "button",
      onClick: bump,
      title: "\u793A\u4F8B\u8BA1\u6570",
      "aria-label": "\u793A\u4F8B\u8BA1\u6570",
      style: { display: "inline-flex", alignItems: "center", gap: 6, height: 30, padding: "0 10px", border: "1px solid #3d453f", borderRadius: 999, background: "transparent", color: "#a9b0a9", fontSize: 12 }
    },
    /* @__PURE__ */ react_default.createElement(Sparkle, { size: 14 }),
    count
  );
}
function HelloRoute({ host }) {
  const [sessions, setSessions] = useState(null);
  useEffect(() => {
    host.agent.listSessions().then((list) => setSessions(list.length), () => setSessions(0));
  }, [host]);
  return /* @__PURE__ */ react_default.createElement("section", { style: { padding: 24, display: "flex", flexDirection: "column", gap: 12, maxWidth: 560 } }, /* @__PURE__ */ react_default.createElement("h1", { style: { margin: 0, fontSize: 18 } }, "Hello UI"), /* @__PURE__ */ react_default.createElement("p", { style: { margin: 0, color: "#a9b0a9", lineHeight: 1.6 } }, "\u4F1A\u8BDD\u6570\uFF1A", sessions ?? "\u2026"), /* @__PURE__ */ react_default.createElement(
    "button",
    {
      type: "button",
      onClick: () => host.commands.run("hello-ui.reset"),
      style: { alignSelf: "flex-start", height: 34, padding: "0 13px", border: "1px solid #3d453f", borderRadius: 7, background: "#212521", fontWeight: 600 }
    },
    "\u628A\u9876\u680F\u8BA1\u6570\u6E05\u96F6"
  ));
}
var index_default = {
  manifest: {
    id: "hello-ui",
    name: "Hello UI",
    version: "0.1.0",
    description: "\u793A\u4F8B\u754C\u9762\u63D2\u4EF6\uFF1A\u4E00\u4E2A\u8DEF\u7531\u3001\u4E00\u4E2A\u9876\u680F\u7EC4\u4EF6\u548C\u4E00\u6761\u547D\u4EE4\u3002"
  },
  activate(host) {
    host.ui.registerRoute({ id: "hello", label: "\u793A\u4F8B", icon: Sparkle, component: HelloRoute, order: 500 });
    host.ui.registerSlot("topbar", Counter);
    host.ui.registerRenderer({
      id: "hello-ui-shout",
      priority: 200,
      color: { label: "\u793A\u4F8B\u558A\u8BDD", dark: "#f59e0b", light: "#f59e0b" },
      match: (item) => item.role === "user" && item.content.startsWith("!"),
      render: ({ item }) => /* @__PURE__ */ react_default.createElement("article", { className: "message message-user" }, /* @__PURE__ */ react_default.createElement("div", { className: "capsule", style: host.ui.bubbleStyle("hello-ui-shout") }, /* @__PURE__ */ react_default.createElement("div", { className: "message-text" }, "\u{1F4E3} ", item.content.slice(1))))
    });
    host.commands.register({
      id: "hello-ui.reset",
      label: "\u628A\u793A\u4F8B\u8BA1\u6570\u6E05\u96F6",
      run: () => {
        host.storage.set("count", 0);
        window.dispatchEvent(new Event("hello-ui:count"));
      }
    });
  }
};
export {
  index_default as default
};
