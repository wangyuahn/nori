// host-react:react
var R = globalThis.__NORI__.react;
var react_default = R;
var { Activity, Children, Component, Fragment, Profiler, PureComponent, StrictMode, Suspense, ViewTransition, __CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE, __COMPILER_RUNTIME, act, addTransitionType, cache, cacheSignal, captureOwnerStack, cloneElement, createContext, createElement, createRef, forwardRef, isValidElement, lazy, memo, startTransition, unstable_useCacheRefresh, use, useActionState, useCallback, useContext, useDebugValue, useDeferredValue, useEffect, useEffectEvent, useId, useImperativeHandle, useInsertionEffect, useLayoutEffect, useMemo, useOptimistic, useReducer, useRef, useState, useSyncExternalStore, useTransition, version } = R;

// plugins/manager/src/index.jsx
var TO_OPTIONS = [
  { value: "task", label: "\u666E\u901A\u6D3B\u52A8\uFF08Task\uFF09" },
  { value: "manager", label: "Manager" },
  { value: "all", label: "\u6240\u6709\u4F1A\u8BDD" },
  { value: "none", label: "\u4E0D\u5E38\u9A7B\uFF08\u4EC5\u88AB\u89C4\u5219\u6CE8\u5165\uFF09" }
];
var styles = `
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
var emptyForm = { id: "", name: "", text: "", to: "task", priority: 0, enabled: true };
async function rpc(op, params = {}) {
  const res = await fetch("/api/plugins/manager/call", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ method: op, params })
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `\u8BF7\u6C42\u5931\u8D25\uFF08${res.status}\uFF09`);
  return body;
}
function toLabel(to) {
  const found = TO_OPTIONS.find((o) => o.value === to);
  if (found) return found.label;
  return Array.isArray(to) ? to.join("\u3001") : String(to);
}
function RulesPanel() {
  const [tab, setTab] = useState("prompts");
  const [data, setData] = useState(null);
  const [form, setForm] = useState(emptyForm);
  const [code, setCode] = useState("");
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState(null);
  const applyData = useCallback((next, keepCode) => {
    setData(next);
    if (!keepCode) {
      setCode(next.rules_code || "");
      setDirty(false);
    }
  }, []);
  const refresh = useCallback(async (keepCode = false) => {
    try {
      const next = await rpc("overview");
      applyData(next, keepCode);
    } catch (err) {
      setNotice({ kind: "err", text: err.message || String(err) });
    }
  }, [applyData]);
  useEffect(() => {
    void refresh();
  }, [refresh]);
  const run = async (fn, keepCode = false, okText) => {
    if (busy) return;
    setBusy(true);
    setNotice(null);
    try {
      const next = await fn();
      applyData(next, keepCode);
      if (okText) setNotice({ kind: "ok", text: okText });
      return true;
    } catch (err) {
      setNotice({ kind: "err", text: err.message || String(err) });
      return false;
    } finally {
      setBusy(false);
    }
  };
  const saveForm = async () => {
    if (!form.name.trim() || !form.text.trim()) {
      setNotice({ kind: "err", text: "\u540D\u79F0\u548C\u5185\u5BB9\u90FD\u8981\u586B\u5199\u3002" });
      return;
    }
    const ok = await run(() => rpc("prompts_save", {
      ...form,
      priority: Number(form.priority) || 0
    }), true, form.id ? "\u63D0\u793A\u8BCD\u5DF2\u66F4\u65B0\u3002" : "\u63D0\u793A\u8BCD\u5DF2\u6DFB\u52A0\u3002");
    if (ok) setForm(emptyForm);
  };
  return /* @__PURE__ */ react_default.createElement("section", { className: "section mgr-rules" }, /* @__PURE__ */ react_default.createElement("style", null, styles), /* @__PURE__ */ react_default.createElement("h2", null, "\u63D0\u793A\u8BCD\u89C4\u5219\uFF08Manager \u5185\u7F6E\uFF09", /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", onClick: () => void refresh(dirty), disabled: busy }, "\u5237\u65B0")), /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-bar" }, /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-subtabs" }, /* @__PURE__ */ react_default.createElement("button", { type: "button", className: tab === "prompts" ? "active" : "", onClick: () => setTab("prompts") }, "\u63D0\u793A\u8BCD\u5217\u8868"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: tab === "code" ? "active" : "", onClick: () => setTab("code") }, "\u89C4\u5219\u4EE3\u7801")), /* @__PURE__ */ react_default.createElement("span", { className: "mgr-rules-hint" }, "\u4E0E Manager \u7684 prompt_rules / rules_code \u5DE5\u5177\u8BFB\u5199\u540C\u4E00\u4EFD\u6570\u636E")), data?.error && /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-banner err" }, data.error), notice && /* @__PURE__ */ react_default.createElement("div", { className: `mgr-rules-banner ${notice.kind}` }, notice.text), tab === "prompts" && /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-list" }, /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-form" }, /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-grid" }, /* @__PURE__ */ react_default.createElement("input", { className: "text-input", placeholder: "\u540D\u79F0\uFF08\u663E\u793A\u5728\u7CFB\u7EDF\u63D0\u793A\u6807\u9898\uFF09", value: form.name, onChange: (e) => setForm({ ...form, name: e.target.value }) }), /* @__PURE__ */ react_default.createElement("select", { className: "text-input", value: form.to, onChange: (e) => setForm({ ...form, to: e.target.value }) }, TO_OPTIONS.map((o) => /* @__PURE__ */ react_default.createElement("option", { key: o.value, value: o.value }, o.label))), /* @__PURE__ */ react_default.createElement("input", { className: "text-input", type: "number", title: "\u4F18\u5148\u7EA7\uFF08\u5C0F\u7684\u5728\u524D\uFF09", placeholder: "\u4F18\u5148\u7EA7", value: form.priority, onChange: (e) => setForm({ ...form, priority: e.target.value }) })), /* @__PURE__ */ react_default.createElement("textarea", { className: "text-input", rows: 3, placeholder: "\u63D0\u793A\u8BCD\u5185\u5BB9\uFF1B\u89C4\u5219\u6CE8\u5165\u65F6\u53EF\u7528 {used} {window} {percent} \u5360\u4F4D\u7B26", value: form.text, onChange: (e) => setForm({ ...form, text: e.target.value }) }), /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-actions" }, /* @__PURE__ */ react_default.createElement("label", { className: "mgr-rules-check" }, /* @__PURE__ */ react_default.createElement("input", { type: "checkbox", checked: form.enabled, onChange: (e) => setForm({ ...form, enabled: e.target.checked }) }), "\u542F\u7528"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn primary", onClick: saveForm, disabled: busy }, form.id ? "\u66F4\u65B0\u63D0\u793A\u8BCD" : "\u6DFB\u52A0\u63D0\u793A\u8BCD"), form.id && /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", onClick: () => setForm(emptyForm) }, "\u53D6\u6D88\u7F16\u8F91"))), !data && /* @__PURE__ */ react_default.createElement("p", { className: "mgr-rules-hint" }, "\u52A0\u8F7D\u4E2D\u2026"), data && data.prompts.length === 0 && /* @__PURE__ */ react_default.createElement("p", { className: "mgr-rules-hint" }, "\u8FD8\u6CA1\u6709\u8868\u5355\u63D0\u793A\u8BCD\u3002\u53EF\u4EE5\u5728\u8FD9\u91CC\u6DFB\u52A0\uFF0C\u4E5F\u53EF\u4EE5\u8BA9 Manager \u7528 prompt_rules \u5DE5\u5177\u6DFB\u52A0\u3002"), (data?.prompts || []).map((p) => /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-item", key: p.id }, /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-item-head" }, /* @__PURE__ */ react_default.createElement("strong", null, p.name), /* @__PURE__ */ react_default.createElement("span", { className: `mgr-rules-tag${p.enabled ? "" : " off"}` }, toLabel(p.to)), /* @__PURE__ */ react_default.createElement("span", { className: "mgr-rules-tag" }, "\u4F18\u5148\u7EA7 ", p.priority), /* @__PURE__ */ react_default.createElement("code", null, p.id), /* @__PURE__ */ react_default.createElement("span", { style: { flex: 1 } }), /* @__PURE__ */ react_default.createElement("label", { className: "mgr-rules-check" }, /* @__PURE__ */ react_default.createElement("input", { type: "checkbox", checked: p.enabled, onChange: (e) => void run(() => rpc("prompts_save", { ...p, enabled: e.target.checked }), true) }), "\u542F\u7528"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", onClick: () => {
    setForm({ ...p });
    setTab("prompts");
  } }, "\u7F16\u8F91"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", disabled: busy, onClick: () => {
    if (window.confirm(`\u5220\u9664\u63D0\u793A\u8BCD\u300C${p.name}\u300D\uFF1F`)) void run(() => rpc("prompts_remove", { id: p.id }), true, "\u5DF2\u5220\u9664\u3002");
  } }, "\u5220\u9664")), /* @__PURE__ */ react_default.createElement("p", { className: "mgr-rules-item-text" }, p.text)))), tab === "code" && /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-list" }, /* @__PURE__ */ react_default.createElement("p", { className: "mgr-rules-path" }, "\u6587\u4EF6\uFF1A", data?.rules_path || "\u2026", "\uFF08\u5916\u90E8\u76F4\u63A5\u7F16\u8F91\u8FD9\u4E2A\u6587\u4EF6\u4E5F\u4F1A\u5728\u4E0B\u6B21\u4E8B\u4EF6\u65F6\u70ED\u91CD\u8F7D\uFF09"), /* @__PURE__ */ react_default.createElement("details", null, /* @__PURE__ */ react_default.createElement("summary", { className: "mgr-rules-hint", style: { cursor: "pointer" } }, "\u67E5\u770B SDK \u7528\u6CD5\uFF08prompt / inject / on / when_context \u4E0E 11 \u79CD\u4E8B\u4EF6\uFF09"), /* @__PURE__ */ react_default.createElement("p", { className: "mgr-rules-hint" }, "from sdk import *", /* @__PURE__ */ react_default.createElement("br", null), "prompt(\u540D\u5B57, \u6587\u672C, to='task', priority=0)\uFF1A\u5B9A\u4E49\u4EE3\u7801\u63D0\u793A\u8BCD\uFF08to \u53EF\u4E3A task / manager / all / none / profile id\uFF09", /* @__PURE__ */ react_default.createElement("br", null), "inject(\u63D0\u793A\u8BCD\u6216id/\u540D\u79F0, to='self')\uFF1A\u6CE8\u5165\u4E00\u6B21\uFF1Bto \u53EF\u4E3A self / task / manager / all / \u4F1A\u8BDD id\uFF0C\u8868\u5355\u63D0\u793A\u8BCD\u4E5F\u80FD\u6309\u540D\u79F0\u6CE8\u5165", /* @__PURE__ */ react_default.createElement("br", null), "@on('\u4E8B\u4EF6\u540D')\uFF1A\u652F\u6301 session_created, session_deleted, turn_started, before_model, model_responded, context_usage, before_tool, after_tool, context_edited, turn_finished, turn_failed", /* @__PURE__ */ react_default.createElement("br", null), "@when_context(80)\uFF1A\u4E0A\u4E0B\u6587\u5360\u7528\u8FBE\u5230 80% \u65F6\u89E6\u53D1\uFF1B\u4E8B\u4EF6\u53C2\u6570\u7528 (event, session)\uFF0Cevent.text / event.ratio \u7B49\u76F4\u63A5\u53D6\u5B57\u6BB5")), /* @__PURE__ */ react_default.createElement("textarea", { className: "mgr-rules-code", spellCheck: false, value: code, onChange: (e) => {
    setCode(e.target.value);
    setDirty(true);
  } }), /* @__PURE__ */ react_default.createElement("div", { className: "mgr-rules-actions" }, /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn primary", disabled: busy || !data, onClick: () => void run(() => rpc("rules_write", { code }), false, "\u89C4\u5219\u5DF2\u4FDD\u5B58\u5E76\u91CD\u8F7D\u751F\u6548\u3002") }, "\u4FDD\u5B58\u5E76\u91CD\u8F7D"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", disabled: busy || !data, onClick: () => {
    if (!dirty || window.confirm("\u653E\u5F03\u672A\u4FDD\u5B58\u7684\u4FEE\u6539\u5E76\u4ECE\u78C1\u76D8\u91CD\u65B0\u8BFB\u53D6\uFF1F")) void refresh(false);
  } }, "\u91CD\u65B0\u8BFB\u53D6"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", disabled: busy || !data, onClick: () => {
    if (window.confirm("\u6062\u590D\u9ED8\u8BA4\u89C4\u5219\uFF0880% \u4E0A\u4E0B\u6587\u6574\u7406\u63D0\u9192\uFF09\uFF1F\u5F53\u524D rules.py \u5185\u5BB9\u4F1A\u88AB\u66FF\u6362\u3002")) void run(() => rpc("rules_reset"), false, "\u5DF2\u6062\u590D\u9ED8\u8BA4\u89C4\u5219\u3002");
  } }, "\u6062\u590D\u9ED8\u8BA4\u89C4\u5219"), dirty && /* @__PURE__ */ react_default.createElement("span", { className: "mgr-rules-hint" }, "\u6709\u672A\u4FDD\u5B58\u4FEE\u6539"))));
}
var index_default = {
  manifest: {
    id: "manager",
    name: "Manager",
    version: "0.1.0",
    description: "Manager \u4F1A\u8BDD\u989C\u8272\u4E0E\u5185\u7F6E\u63D0\u793A\u8BCD\u89C4\u5219\u7BA1\u7406"
  },
  activate(host) {
    host.ui.registerBubbleColor({ id: "manager-reply", label: "Manager \u56DE\u590D", dark: "#458ff2", light: "#458ff2" });
    host.ui.registerSlot("workspace", () => /* @__PURE__ */ react_default.createElement("style", null, styles));
    host.ui.registerSlot("settings", RulesPanel);
  }
};
export {
  index_default as default
};
