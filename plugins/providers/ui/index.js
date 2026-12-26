// host-react:react
var R = globalThis.__NORI__.react;
var react_default = R;
var { Activity, Children, Component, Fragment, Profiler, PureComponent, StrictMode, Suspense, ViewTransition, __CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE, __COMPILER_RUNTIME, act, addTransitionType, cache, cacheSignal, captureOwnerStack, cloneElement, createContext, createElement, createRef, forwardRef, isValidElement, lazy, memo, startTransition, unstable_useCacheRefresh, use, useActionState, useCallback, useContext, useDebugValue, useDeferredValue, useEffect, useEffectEvent, useId, useImperativeHandle, useInsertionEffect, useLayoutEffect, useMemo, useOptimistic, useReducer, useRef, useState, useSyncExternalStore, useTransition, version } = R;

// apps/nori-ui/node_modules/lucide-react/dist/esm/shared/src/utils.js
var toKebabCase = (string) => string.replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase();
var mergeClasses = (...classes) => classes.filter((className, index, array) => {
  return Boolean(className) && className.trim() !== "" && array.indexOf(className) === index;
}).join(" ").trim();

// apps/nori-ui/node_modules/lucide-react/dist/esm/defaultAttributes.js
var defaultAttributes = {
  xmlns: "http://www.w3.org/2000/svg",
  width: 24,
  height: 24,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 2,
  strokeLinecap: "round",
  strokeLinejoin: "round"
};

// apps/nori-ui/node_modules/lucide-react/dist/esm/Icon.js
var Icon = forwardRef(
  ({
    color = "currentColor",
    size = 24,
    strokeWidth = 2,
    absoluteStrokeWidth,
    className = "",
    children,
    iconNode,
    ...rest
  }, ref) => {
    return createElement(
      "svg",
      {
        ref,
        ...defaultAttributes,
        width: size,
        height: size,
        stroke: color,
        strokeWidth: absoluteStrokeWidth ? Number(strokeWidth) * 24 / Number(size) : strokeWidth,
        className: mergeClasses("lucide", className),
        ...rest
      },
      [
        ...iconNode.map(([tag, attrs]) => createElement(tag, attrs)),
        ...Array.isArray(children) ? children : [children]
      ]
    );
  }
);

// apps/nori-ui/node_modules/lucide-react/dist/esm/createLucideIcon.js
var createLucideIcon = (iconName, iconNode) => {
  const Component2 = forwardRef(
    ({ className, ...props }, ref) => createElement(Icon, {
      ref,
      iconNode,
      className: mergeClasses(`lucide-${toKebabCase(iconName)}`, className),
      ...props
    })
  );
  Component2.displayName = `${iconName}`;
  return Component2;
};

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/chevron-left.js
var ChevronLeft = createLucideIcon("ChevronLeft", [
  ["path", { d: "m15 18-6-6 6-6", key: "1wnfg3" }]
]);

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/chevron-right.js
var ChevronRight = createLucideIcon("ChevronRight", [
  ["path", { d: "m9 18 6-6-6-6", key: "mthhwq" }]
]);

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/download.js
var Download = createLucideIcon("Download", [
  ["path", { d: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4", key: "ih7n3h" }],
  ["polyline", { points: "7 10 12 15 17 10", key: "2ggqvy" }],
  ["line", { x1: "12", x2: "12", y1: "15", y2: "3", key: "1vk2je" }]
]);

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/pencil.js
var Pencil = createLucideIcon("Pencil", [
  [
    "path",
    {
      d: "M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z",
      key: "1a8usu"
    }
  ],
  ["path", { d: "m15 5 4 4", key: "1mk7zo" }]
]);

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/plus.js
var Plus = createLucideIcon("Plus", [
  ["path", { d: "M5 12h14", key: "1ays0h" }],
  ["path", { d: "M12 5v14", key: "s699le" }]
]);

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/save.js
var Save = createLucideIcon("Save", [
  [
    "path",
    {
      d: "M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z",
      key: "1c8476"
    }
  ],
  ["path", { d: "M17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7", key: "1ydtos" }],
  ["path", { d: "M7 3v4a1 1 0 0 0 1 1h7", key: "t51u73" }]
]);

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/trash-2.js
var Trash2 = createLucideIcon("Trash2", [
  ["path", { d: "M3 6h18", key: "d0wm0j" }],
  ["path", { d: "M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6", key: "4alrt4" }],
  ["path", { d: "M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2", key: "v07s0e" }],
  ["line", { x1: "10", x2: "10", y1: "11", y2: "17", key: "1uufr5" }],
  ["line", { x1: "14", x2: "14", y1: "11", y2: "17", key: "xtxkd" }]
]);

// apps/nori-ui/node_modules/lucide-react/dist/esm/icons/x.js
var X = createLucideIcon("X", [
  ["path", { d: "M18 6 6 18", key: "1bl5f8" }],
  ["path", { d: "m6 6 12 12", key: "d8bk6v" }]
]);

// plugins/providers/src/index.jsx
var presets = [
  ["OpenAI", "https://api.openai.com/v1", "responses"],
  ["Anthropic", "https://api.anthropic.com/v1", "anthropic"],
  ["DeepSeek", "https://api.deepseek.com/v1", "chat"],
  ["OpenRouter", "https://openrouter.ai/api/v1", "chat"],
  ["Gemini", "https://generativelanguage.googleapis.com/v1beta/openai", "chat"],
  ["\u901A\u4E49\u5343\u95EE", "https://dashscope.aliyuncs.com/compatible-mode/v1", "chat"],
  ["Ollama", "http://127.0.0.1:11434/v1", "chat"],
  ["\u81EA\u5B9A\u4E49", "", "chat"]
];
var protocols = { chat: "OpenAI Chat Completions", responses: "OpenAI Responses", anthropic: "Anthropic Messages" };
var efforts = { none: "\u5173\u95ED", minimal: "\u6781\u4F4E", low: "\u4F4E", medium: "\u4E2D", high: "\u9AD8", xhigh: "\u6781\u9AD8" };
var pageSize = 5;
var modalities = { text: "\u6587\u672C", image: "\u56FE\u7247", audio: "\u97F3\u9891", video: "\u89C6\u9891" };
async function config(op, fields = {}) {
  const response = await fetch("/api/providers/providers", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ op, ...fields })
  });
  const data = await response.json();
  if (!response.ok) throw new Error(data.error || "\u670D\u52A1\u5546\u8BF7\u6C42\u5931\u8D25");
  return data;
}
function template(index) {
  const [name, base, protocol] = presets[index];
  return { name: base ? name : "", base, protocol, models: [], preset: index };
}
function Editor({ initial, onClose, onSaved }) {
  const [draft, setDraft] = useState(initial);
  const [manual, setManual] = useState("");
  const [page, setPage] = useState(0);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const pages = Math.ceil(draft.models.length / pageSize);
  const patch = (fields) => setDraft({ ...draft, ...fields });
  const change = (id, fields) => patch({ models: draft.models.map((m) => m.id === id ? { ...m, ...fields } : m) });
  function remove(id) {
    const models = draft.models.filter((m) => m.id !== id);
    patch({ models });
    setPage(Math.min(page, Math.max(0, Math.ceil(models.length / pageSize) - 1)));
    setNotice("");
  }
  async function run(op) {
    setBusy(op);
    setError("");
    setNotice("");
    try {
      const result = await config(op, { id: draft.id, provider: draft });
      if (op === "discover") {
        const models = new Map(draft.models.map((m) => [m.id, m]));
        for (const model of result) {
          const old = models.get(model.id);
          const merged = { ...model };
          if (old) {
            merged.context = old.context ?? model.context;
            merged.efforts = old.efforts;
            for (const direction of ["input", "output"]) if (old.modality_sources?.[direction] === "manual") {
              merged.modalities = { ...merged.modalities, [direction]: old.modalities?.[direction] ?? [] };
              merged.modality_sources = { ...merged.modality_sources, [direction]: "manual" };
            }
          }
          models.set(model.id, merged);
        }
        patch({ models: [...models.values()] });
        setNotice(`\u5DF2\u53D1\u73B0 ${result.length} \u4E2A\u6A21\u578B\uFF0C\u65B0\u589E ${models.size - draft.models.length} \u4E2A`);
      } else await onSaved();
    } catch (e) {
      setError(e.message);
    } finally {
      setBusy("");
    }
  }
  function add() {
    const id = manual.trim();
    if (!id) return;
    const found = draft.models.findIndex((m) => m.id === id);
    if (found < 0) patch({ models: [...draft.models, { id, context: null, efforts: [] }] });
    setPage(Math.floor((found < 0 ? draft.models.length : found) / pageSize));
    setNotice("");
    setManual("");
  }
  return /* @__PURE__ */ react_default.createElement("fieldset", { className: "provider-editor", disabled: !!busy }, !draft.id && /* @__PURE__ */ react_default.createElement("label", null, "\u670D\u52A1\u5546\u9884\u8BBE", /* @__PURE__ */ react_default.createElement("select", { value: draft.preset, onChange: (e) => {
    setDraft(template(Number(e.target.value)));
    setPage(0);
    setError("");
    setNotice("");
    setManual("");
  } }, presets.map(([name], i) => /* @__PURE__ */ react_default.createElement("option", { key: name, value: i }, name)))), /* @__PURE__ */ react_default.createElement("label", null, "\u540D\u79F0", /* @__PURE__ */ react_default.createElement("input", { value: draft.name, onChange: (e) => patch({ name: e.target.value }) })), /* @__PURE__ */ react_default.createElement("label", null, "\u534F\u8BAE", /* @__PURE__ */ react_default.createElement("select", { value: draft.protocol, onChange: (e) => patch({ protocol: e.target.value }) }, Object.entries(protocols).map(([key, name]) => /* @__PURE__ */ react_default.createElement("option", { key, value: key }, name)))), /* @__PURE__ */ react_default.createElement("label", null, "API \u6839\u5730\u5740", /* @__PURE__ */ react_default.createElement("input", { value: draft.base, placeholder: "https://\u2026/v1", spellCheck: false, onChange: (e) => patch({ base: e.target.value }) })), /* @__PURE__ */ react_default.createElement("div", { className: "provider-row" }, /* @__PURE__ */ react_default.createElement("label", null, "API \u5BC6\u94A5", /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "password",
      autoComplete: "new-password",
      value: draft.key ?? "",
      placeholder: draft.has_key && draft.key === void 0 ? "\u5DF2\u4FDD\u5B58\uFF0C\u7559\u7A7A\u4E0D\u53D8" : "\u53EF\u9009",
      onChange: (e) => patch({ key: e.target.value || void 0 })
    }
  )), draft.has_key && /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn-icon", title: "\u6E05\u9664\u5DF2\u4FDD\u5B58\u5BC6\u94A5", "aria-label": "\u6E05\u9664\u5DF2\u4FDD\u5B58\u5BC6\u94A5", onClick: () => patch({ key: "" }) }, /* @__PURE__ */ react_default.createElement(X, { size: 16 }))), /* @__PURE__ */ react_default.createElement("div", { className: "provider-row" }, /* @__PURE__ */ react_default.createElement(
    "input",
    {
      "aria-label": "\u624B\u52A8\u6A21\u578B ID",
      placeholder: "\u624B\u52A8\u6DFB\u52A0\u6A21\u578B ID",
      value: manual,
      onChange: (e) => setManual(e.target.value),
      onKeyDown: (e) => {
        if (e.key === "Enter" && !e.nativeEvent.isComposing && e.keyCode !== 229) {
          e.preventDefault();
          add();
        }
      }
    }
  ), /* @__PURE__ */ react_default.createElement("button", { className: "btn-icon", title: "\u6DFB\u52A0\u6A21\u578B", "aria-label": "\u6DFB\u52A0\u6A21\u578B", disabled: !manual.trim(), onClick: add }, /* @__PURE__ */ react_default.createElement(Plus, { size: 17 })), /* @__PURE__ */ react_default.createElement("button", { className: "btn", disabled: !draft.base || !draft.name, onClick: () => run("discover") }, /* @__PURE__ */ react_default.createElement(Download, { size: 14 }), busy === "discover" ? "\u62C9\u53D6\u4E2D\u2026" : "\u62C9\u53D6\u6A21\u578B")), notice && /* @__PURE__ */ react_default.createElement("small", { role: "status" }, notice), pages > 1 && /* @__PURE__ */ react_default.createElement("div", { className: "provider-row provider-pages" }, /* @__PURE__ */ react_default.createElement("span", null, "\u5171 ", draft.models.length, " \u4E2A\u6A21\u578B"), /* @__PURE__ */ react_default.createElement("button", { className: "btn-icon small", title: "\u4E0A\u4E00\u9875", "aria-label": "\u4E0A\u4E00\u9875", disabled: !page, onClick: () => setPage(page - 1) }, /* @__PURE__ */ react_default.createElement(ChevronLeft, { size: 16 })), page + 1, " / ", pages, /* @__PURE__ */ react_default.createElement("button", { className: "btn-icon small", title: "\u4E0B\u4E00\u9875", "aria-label": "\u4E0B\u4E00\u9875", disabled: page + 1 === pages, onClick: () => setPage(page + 1) }, /* @__PURE__ */ react_default.createElement(ChevronRight, { size: 16 }))), draft.models.slice(page * pageSize, (page + 1) * pageSize).map((model) => /* @__PURE__ */ react_default.createElement("section", { className: "provider-model", key: model.id, "aria-label": model.id }, /* @__PURE__ */ react_default.createElement("div", { className: "provider-row" }, /* @__PURE__ */ react_default.createElement("strong", null, model.id), /* @__PURE__ */ react_default.createElement("button", { title: "\u79FB\u9664\u6A21\u578B", "aria-label": `\u79FB\u9664\u6A21\u578B ${model.id}`, className: "btn-icon small", onClick: () => remove(model.id) }, /* @__PURE__ */ react_default.createElement(Trash2, { size: 15 }))), /* @__PURE__ */ react_default.createElement("label", null, "\u4E0A\u4E0B\u6587\u957F\u5EA6", /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "number",
      min: 1,
      max: 1e8,
      placeholder: "\u672A\u77E5\uFF08tokens\uFF09",
      value: model.context ?? "",
      onChange: (e) => change(model.id, { context: e.target.value ? Number(e.target.value) : null })
    }
  )), /* @__PURE__ */ react_default.createElement("div", { className: "provider-modality", role: "group", "aria-label": `${model.id}\u8F93\u5165\u6A21\u6001` }, /* @__PURE__ */ react_default.createElement("span", { className: "provider-modality-title" }, "\u8F93\u5165\u6A21\u6001"), /* @__PURE__ */ react_default.createElement("small", { "data-source": model.modality_sources?.input ?? "unknown" }, model.modality_sources?.input === "auto" ? "\u670D\u52A1\u5546\u62A5\u544A" : model.modality_sources?.input === "manual" ? "\u624B\u52A8\u8BBE\u7F6E" : "\u672A\u77E5"), Object.entries(modalities).map(([key, name]) => /* @__PURE__ */ react_default.createElement("label", { key }, /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "checkbox",
      checked: model.modalities?.input?.includes(key) ?? false,
      onChange: (e) => change(model.id, { modalities: { ...model.modalities, input: e.target.checked ? [...model.modalities?.input ?? [], key] : (model.modalities?.input ?? []).filter((v) => v !== key) }, modality_sources: { ...model.modality_sources, input: "manual" } })
    }
  ), name))), /* @__PURE__ */ react_default.createElement("div", { className: "provider-modality", role: "group", "aria-label": `${model.id}\u8F93\u51FA\u6A21\u6001` }, /* @__PURE__ */ react_default.createElement("span", { className: "provider-modality-title" }, "\u8F93\u51FA\u6A21\u6001"), /* @__PURE__ */ react_default.createElement("small", { "data-source": model.modality_sources?.output ?? "unknown" }, model.modality_sources?.output === "auto" ? "\u670D\u52A1\u5546\u62A5\u544A" : model.modality_sources?.output === "manual" ? "\u624B\u52A8\u8BBE\u7F6E" : "\u672A\u77E5"), Object.entries(modalities).map(([key, name]) => /* @__PURE__ */ react_default.createElement("label", { key }, /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "checkbox",
      checked: model.modalities?.output?.includes(key) ?? false,
      onChange: (e) => change(model.id, { modalities: { ...model.modalities, output: e.target.checked ? [...model.modalities?.output ?? [], key] : (model.modalities?.output ?? []).filter((v) => v !== key) }, modality_sources: { ...model.modality_sources, output: "manual" } })
    }
  ), name))), /* @__PURE__ */ react_default.createElement("div", { className: "provider-efforts", role: "group", "aria-label": "\u652F\u6301\u7684\u601D\u8003\u6863\u4F4D" }, /* @__PURE__ */ react_default.createElement("span", null, "\u652F\u6301\u7684\u6863\u4F4D"), Object.entries(efforts).map(([key, name]) => /* @__PURE__ */ react_default.createElement("label", { key, title: key }, /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "checkbox",
      checked: model.efforts.includes(key),
      onChange: (e) => change(model.id, { efforts: e.target.checked ? [...model.efforts, key] : model.efforts.filter((v) => v !== key) })
    }
  ), name))))), error && /* @__PURE__ */ react_default.createElement("div", { className: "banner error", role: "alert" }, error), /* @__PURE__ */ react_default.createElement("div", { className: "provider-buttons" }, draft.id && /* @__PURE__ */ react_default.createElement("button", { className: "btn danger", onClick: () => {
    if (window.confirm(`\u5220\u9664 ${draft.name} \u53CA\u5176\u6A21\u578B\uFF1F`)) run("delete");
  } }, /* @__PURE__ */ react_default.createElement(Trash2, { size: 14 }), "\u5220\u9664"), /* @__PURE__ */ react_default.createElement("button", { className: "btn", onClick: onClose }, "\u53D6\u6D88"), /* @__PURE__ */ react_default.createElement("button", { className: "btn primary", disabled: !draft.base || !draft.name || !!manual.trim(), onClick: () => run("save") }, /* @__PURE__ */ react_default.createElement(Save, { size: 14 }), busy === "save" ? "\u4FDD\u5B58\u4E2D\u2026" : draft.models.length ? "\u4FDD\u5B58\u670D\u52A1\u5546" : "\u81EA\u52A8\u62C9\u53D6\u5E76\u4FDD\u5B58")));
}
function Providers() {
  const [rows, setRows] = useState([]);
  const [editing, setEditing] = useState(null);
  const [error, setError] = useState("");
  useEffect(() => {
    config("list").then(setRows, (e) => setError(e.message));
  }, []);
  async function saved() {
    window.dispatchEvent(new Event("nori:models-changed"));
    setRows(await config("list"));
    setEditing(null);
    setError("");
  }
  return /* @__PURE__ */ react_default.createElement("section", { className: "section provider-settings" }, /* @__PURE__ */ react_default.createElement("style", null, styles), /* @__PURE__ */ react_default.createElement("h2", null, "\u6A21\u578B\u670D\u52A1\u5546", !editing && /* @__PURE__ */ react_default.createElement("button", { className: "btn", onClick: () => setEditing(template(0)) }, /* @__PURE__ */ react_default.createElement(Plus, { size: 15 }), "\u6DFB\u52A0\u670D\u52A1\u5546")), error && /* @__PURE__ */ react_default.createElement("div", { className: "banner error" }, error), editing ? /* @__PURE__ */ react_default.createElement(Editor, { initial: editing, onClose: () => setEditing(null), onSaved: saved }) : rows.map((row) => /* @__PURE__ */ react_default.createElement("button", { className: "provider-entry", key: row.id, onClick: () => setEditing(row), title: "\u7F16\u8F91\u670D\u52A1\u5546" }, /* @__PURE__ */ react_default.createElement("span", { className: "ellipsis" }, row.name), /* @__PURE__ */ react_default.createElement("small", null, protocols[row.protocol], " \xB7 ", row.models.length), /* @__PURE__ */ react_default.createElement(Pencil, { size: 14 }))));
}
var styles = `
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
var index_default = {
  manifest: { id: "providers", name: "\u6A21\u578B\u670D\u52A1\u5546", version: "0.1.0" },
  activate(host) {
    host.ui.registerSlot("modelSettings", Providers);
  }
};
export {
  index_default as default
};
/*! Bundled license information:

lucide-react/dist/esm/shared/src/utils.js:
lucide-react/dist/esm/defaultAttributes.js:
lucide-react/dist/esm/Icon.js:
lucide-react/dist/esm/createLucideIcon.js:
lucide-react/dist/esm/icons/chevron-left.js:
lucide-react/dist/esm/icons/chevron-right.js:
lucide-react/dist/esm/icons/download.js:
lucide-react/dist/esm/icons/pencil.js:
lucide-react/dist/esm/icons/plus.js:
lucide-react/dist/esm/icons/save.js:
lucide-react/dist/esm/icons/trash-2.js:
lucide-react/dist/esm/icons/x.js:
lucide-react/dist/esm/lucide-react.js:
  (**
   * @license lucide-react v0.468.0 - ISC
   *
   * This source code is licensed under the ISC license.
   * See the LICENSE file in the root directory of this source tree.
   *)
*/
