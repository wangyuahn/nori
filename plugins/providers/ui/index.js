// host-react:react
var R = globalThis.__NORI__.react;
var react_default = R;
var { Activity, Children, Component, Fragment, Profiler, PureComponent, StrictMode, Suspense, ViewTransition, __CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE, __COMPILER_RUNTIME, act, addTransitionType, cache, cacheSignal, captureOwnerStack, cloneElement, createContext, createElement, createRef, forwardRef, isValidElement, lazy, memo, startTransition, unstable_useCacheRefresh, use, useActionState, useCallback, useContext, useDebugValue, useDeferredValue, useEffect, useEffectEvent, useId, useImperativeHandle, useInsertionEffect, useLayoutEffect, useMemo, useOptimistic, useReducer, useRef, useState, useSyncExternalStore, useTransition, version } = R;

// node_modules/lucide-react/dist/esm/shared/src/utils.js
var toKebabCase = (string) => string.replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase();
var mergeClasses = (...classes) => classes.filter((className, index, array) => {
  return Boolean(className) && className.trim() !== "" && array.indexOf(className) === index;
}).join(" ").trim();

// node_modules/lucide-react/dist/esm/defaultAttributes.js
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

// node_modules/lucide-react/dist/esm/Icon.js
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

// node_modules/lucide-react/dist/esm/createLucideIcon.js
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

// node_modules/lucide-react/dist/esm/icons/chevron-down.js
var ChevronDown = createLucideIcon("ChevronDown", [
  ["path", { d: "m6 9 6 6 6-6", key: "qrunsl" }]
]);

// node_modules/lucide-react/dist/esm/icons/chevron-left.js
var ChevronLeft = createLucideIcon("ChevronLeft", [
  ["path", { d: "m15 18-6-6 6-6", key: "1wnfg3" }]
]);

// node_modules/lucide-react/dist/esm/icons/chevron-right.js
var ChevronRight = createLucideIcon("ChevronRight", [
  ["path", { d: "m9 18 6-6-6-6", key: "mthhwq" }]
]);

// node_modules/lucide-react/dist/esm/icons/chevron-up.js
var ChevronUp = createLucideIcon("ChevronUp", [["path", { d: "m18 15-6-6-6 6", key: "153udz" }]]);

// node_modules/lucide-react/dist/esm/icons/download.js
var Download = createLucideIcon("Download", [
  ["path", { d: "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4", key: "ih7n3h" }],
  ["polyline", { points: "7 10 12 15 17 10", key: "2ggqvy" }],
  ["line", { x1: "12", x2: "12", y1: "15", y2: "3", key: "1vk2je" }]
]);

// node_modules/lucide-react/dist/esm/icons/pencil.js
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

// node_modules/lucide-react/dist/esm/icons/plus.js
var Plus = createLucideIcon("Plus", [
  ["path", { d: "M5 12h14", key: "1ays0h" }],
  ["path", { d: "M12 5v14", key: "s699le" }]
]);

// node_modules/lucide-react/dist/esm/icons/save.js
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

// node_modules/lucide-react/dist/esm/icons/trash-2.js
var Trash2 = createLucideIcon("Trash2", [
  ["path", { d: "M3 6h18", key: "d0wm0j" }],
  ["path", { d: "M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6", key: "4alrt4" }],
  ["path", { d: "M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2", key: "v07s0e" }],
  ["line", { x1: "10", x2: "10", y1: "11", y2: "17", key: "1uufr5" }],
  ["line", { x1: "14", x2: "14", y1: "11", y2: "17", key: "xtxkd" }]
]);

// node_modules/lucide-react/dist/esm/icons/x.js
var X = createLucideIcon("X", [
  ["path", { d: "M18 6 6 18", key: "1bl5f8" }],
  ["path", { d: "m6 6 12 12", key: "d8bk6v" }]
]);

// ../../plugins/providers/src/index.jsx
var offlinePresets = [
  { id: "deepseek", name: "DeepSeek", base: "https://api.deepseek.com/v1", protocol: "chat", env: ["DEEPSEEK_API_KEY"], models: [], popular: true },
  { id: "openai", name: "OpenAI", base: "https://api.openai.com/v1", protocol: "responses", env: ["OPENAI_API_KEY"], models: [], popular: true },
  { id: "anthropic", name: "Anthropic", base: "https://api.anthropic.com/v1", protocol: "anthropic", env: ["ANTHROPIC_API_KEY"], models: [], popular: true },
  { id: "openrouter", name: "OpenRouter", base: "https://openrouter.ai/api/v1", protocol: "chat", env: ["OPENROUTER_API_KEY"], models: [], popular: true },
  { id: "moonshotai-cn", name: "Moonshot AI (\u4E2D\u56FD\u7AD9)", base: "https://api.moonshot.cn/v1", protocol: "chat", env: ["MOONSHOT_API_KEY"], models: [], popular: true },
  { id: "alibaba-cn", name: "\u901A\u4E49\u5343\u95EE (\u963F\u91CC\u4E91\u767E\u70BC)", base: "https://dashscope.aliyuncs.com/compatible-mode/v1", protocol: "chat", env: ["DASHSCOPE_API_KEY"], models: [], popular: true }
];
var protocols = { chat: "OpenAI Chat Completions", responses: "OpenAI Responses", anthropic: "Anthropic Messages" };
var reasoningModes = { auto: "\u81EA\u52A8\uFF08DeepSeek \u7B49\u5F00\u542F\uFF09", on: "\u5F00\u542F\uFF08\u56DE\u4F20 reasoning_content\uFF09", off: "\u5173\u95ED\uFF08\u4E0D\u56DE\u4F20\uFF09" };
var efforts = { none: "\u5173\u95ED", minimal: "\u6781\u4F4E", low: "\u4F4E", medium: "\u4E2D", high: "\u9AD8", xhigh: "\u6781\u9AD8 (xhigh)", max: "Max", ultra: "Ultra" };
var pageSize = 8;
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
function customTemplate() {
  return { name: "", base: "", protocol: "chat", reasoning_passthrough: "auto", models: [], preset: "custom" };
}
function presetDraft(p) {
  return {
    name: p.name || "",
    base: p.base || "",
    protocol: p.protocol || "chat",
    reasoning_passthrough: p.reasoning_passthrough || "auto",
    models: (p.models || []).map((m) => ({
      ...m,
      efforts: [...m.efforts || []],
      effort_source: m.effort_source || "auto",
      modalities: { ...m.modalities || {} },
      modality_sources: { ...m.modality_sources || {} }
    })),
    preset: p.id
  };
}
function formatContext(context) {
  if (!context) return "\u672A\u77E5\u7A97\u53E3";
  if (context >= 1e6) return `${(context / 1e6).toFixed(2).replace(/\.00$/, "").replace(/(\.\d)0$/, "$1")}M`;
  if (context >= 1e3) return `${Math.round(context / 1e3)}k`;
  return String(context);
}
function modelSummary(model) {
  const mods = model.modalities?.input;
  const modLabel = Array.isArray(mods) ? mods.map((m) => modalities[m] || m).join("+") : "\u6A21\u6001\u81EA\u52A8/\u672A\u77E5";
  const effLabel = model.efforts?.length ? `\u601D\u8003 ${model.efforts.length} \u6863` : "\u6807\u51C6";
  return `${formatContext(model.context)} \xB7 ${modLabel} \xB7 ${effLabel}`;
}
function Editor({ initial, onClose, onSaved, allPresets }) {
  const [draft, setDraft] = useState(initial);
  const [manual, setManual] = useState("");
  const [page, setPage] = useState(0);
  const [expanded, setExpanded] = useState("");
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
    if (expanded === id) setExpanded("");
    setNotice("");
  }
  async function applyPreset(pid) {
    const found = allPresets.find((p) => p.id === pid);
    if (pid === "custom" || !found) {
      setDraft(customTemplate());
      setPage(0);
      setExpanded("");
      setError("");
      setNotice("");
      return;
    }
    setDraft({ ...presetDraft(found), key: draft.key });
    setPage(0);
    setExpanded("");
    setError("");
    setNotice(found.models?.length ? `\u5DF2\u9884\u586B ${found.models.length} \u4E2A\u5E38\u7528\u6A21\u578B\u53CA\u53C2\u6570\uFF08\u6765\u81EA\u6A21\u578B\u76EE\u5F55\uFF09\uFF1B\u4E5F\u53EF\u70B9\u300C\u62C9\u53D6\u6A21\u578B\u300D\u6309\u8D26\u6237\u6743\u9650\u8FC7\u6EE4\u3002` : "\u5DF2\u9884\u586B\u670D\u52A1\u53C2\u6570\u3002");
    if (found.env?.length) {
      try {
        const res = await config("env_key", { name: found.env[0] });
        if (res?.value) {
          setDraft((current) => current.preset === found.id && !current.key ? { ...current, key: res.value } : current);
          setNotice(`\u5DF2\u4ECE\u73AF\u5883\u53D8\u91CF ${res.name} \u81EA\u52A8\u586B\u5165\u5BC6\u94A5\uFF0C\u53EF\u76F4\u63A5\u4FDD\u5B58\u3002`);
        }
      } catch {
      }
    }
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
            merged.effort_source = old.effort_source === "manual" ? "manual" : "auto";
            if (merged.effort_source === "manual") {
              if (old.efforts?.length) merged.efforts = old.efforts;
              if (old.variants) merged.variants = old.variants;
            } else {
              merged.efforts = model.efforts;
              delete merged.variants;
            }
            for (const direction of ["input", "output"]) if (old.modality_sources?.[direction] === "manual") {
              merged.modalities = { ...merged.modalities || {}, [direction]: old.modalities?.[direction] ?? merged.modalities?.[direction] };
              merged.modality_sources = { ...merged.modality_sources, [direction]: "manual" };
            }
          }
          models.set(model.id, merged);
        }
        patch({ models: [...models.values()] });
        setNotice(`\u5DF2\u540C\u6B65 ${result.length} \u4E2A\u6A21\u578B\uFF08\u65B0\u589E ${models.size - draft.models.length} \u4E2A\uFF09\uFF0C\u7F3A\u5931\u53C2\u6570\u5DF2\u7531\u6A21\u578B\u76EE\u5F55\u81EA\u52A8\u8865\u9F50\u3002`);
      } else await onSaved();
    } catch (e) {
      setError(e.message);
    } finally {
      setBusy("");
    }
  }
  function resetEffortAuto(id, toAuto) {
    if (!toAuto) {
      change(id, { effort_source: "manual" });
      return;
    }
    change(id, { effort_source: "auto" });
    config("presets").then((presets) => {
      let effortsFromCatalog = null;
      for (const p of Array.isArray(presets) ? presets : []) {
        const found = (p.models || []).find((m) => m.id === id);
        if (found?.efforts?.length) {
          effortsFromCatalog = found.efforts;
          break;
        }
      }
      if (effortsFromCatalog) {
        setDraft((current) => ({
          ...current,
          models: current.models.map((m) => m.id === id && m.effort_source !== "manual" ? { ...m, efforts: effortsFromCatalog } : m)
        }));
      }
    }, () => {
    });
  }
  function add() {
    const id = manual.trim();
    if (!id) return;
    const found = draft.models.findIndex((m) => m.id === id);
    if (found < 0) patch({ models: [...draft.models, { id, context: null, efforts: [], modalities: { input: null, output: null }, modality_sources: { input: "unknown", output: "unknown" } }] });
    setPage(Math.floor((found < 0 ? draft.models.length : found) / pageSize));
    setExpanded(id);
    setNotice("\u65B0\u6A21\u578B\u5DF2\u6DFB\u52A0\uFF1B\u4FDD\u5B58\u65F6\u4F1A\u81EA\u52A8\u5C1D\u8BD5\u8865\u9F50\u5B83\u7684\u9ED8\u8BA4\u53C2\u6570\u3002");
    setManual("");
  }
  return /* @__PURE__ */ react_default.createElement("fieldset", { className: "provider-editor", disabled: !!busy }, !draft.id && /* @__PURE__ */ react_default.createElement("label", null, "\u670D\u52A1\u5546\u9884\u8BBE", /* @__PURE__ */ react_default.createElement("select", { value: draft.preset || "custom", onChange: (e) => void applyPreset(e.target.value) }, /* @__PURE__ */ react_default.createElement("optgroup", { label: "\u63A8\u8350\u670D\u52A1\u5546" }, allPresets.filter((p) => p.popular).map((p) => /* @__PURE__ */ react_default.createElement("option", { key: p.id, value: p.id }, p.name))), /* @__PURE__ */ react_default.createElement("optgroup", { label: "\u66F4\u591A\u76EE\u5F55\u670D\u52A1\u5546\uFF08models.dev\uFF09" }, allPresets.filter((p) => !p.popular).map((p) => /* @__PURE__ */ react_default.createElement("option", { key: p.id, value: p.id }, p.name))), /* @__PURE__ */ react_default.createElement("option", { value: "custom" }, "\u81EA\u5B9A\u4E49 OpenAI / Anthropic \u517C\u5BB9\u2026"))), /* @__PURE__ */ react_default.createElement("label", null, "\u540D\u79F0", /* @__PURE__ */ react_default.createElement("input", { value: draft.name, placeholder: "\u670D\u52A1\u5546\u663E\u793A\u540D", onChange: (e) => patch({ name: e.target.value }) })), /* @__PURE__ */ react_default.createElement("label", null, "API \u6839\u5730\u5740", /* @__PURE__ */ react_default.createElement("input", { value: draft.base, placeholder: "https://\u2026/v1", spellCheck: false, onChange: (e) => patch({ base: e.target.value }) })), /* @__PURE__ */ react_default.createElement("div", { className: "provider-row" }, /* @__PURE__ */ react_default.createElement("label", null, "API \u5BC6\u94A5", /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "password",
      autoComplete: "new-password",
      value: draft.key ?? "",
      placeholder: draft.has_key && draft.key === void 0 ? "\u5DF2\u4FDD\u5B58\uFF0C\u7559\u7A7A\u4E0D\u53D8" : "\u7C98\u8D34 API \u5BC6\u94A5\uFF08\u6216\u914D\u7F6E *_API_KEY \u73AF\u5883\u53D8\u91CF\u81EA\u52A8\u8BC6\u522B\uFF09",
      onChange: (e) => patch({ key: e.target.value || void 0 })
    }
  )), draft.has_key && /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn-icon", title: "\u6E05\u9664\u5DF2\u4FDD\u5B58\u5BC6\u94A5", "aria-label": "\u6E05\u9664\u5DF2\u4FDD\u5B58\u5BC6\u94A5", onClick: () => patch({ key: "" }) }, /* @__PURE__ */ react_default.createElement(X, { size: 16 }))), /* @__PURE__ */ react_default.createElement("details", { className: "provider-advanced" }, /* @__PURE__ */ react_default.createElement("summary", null, "\u9AD8\u7EA7\u8BBE\u7F6E\uFF08\u534F\u8BAE\u4E0E\u601D\u8003\u94FE\u56DE\u4F20\uFF09"), /* @__PURE__ */ react_default.createElement("label", null, "\u534F\u8BAE", /* @__PURE__ */ react_default.createElement("select", { value: draft.protocol, onChange: (e) => patch({ protocol: e.target.value }) }, Object.entries(protocols).map(([key, name]) => /* @__PURE__ */ react_default.createElement("option", { key, value: key }, name)))), draft.protocol === "chat" && /* @__PURE__ */ react_default.createElement("label", null, "\u601D\u8003\u94FE\u56DE\u4F20", /* @__PURE__ */ react_default.createElement("select", { value: draft.reasoning_passthrough || "auto", title: "\u628A\u5386\u53F2 assistant \u601D\u8003\u5185\u5BB9\u4F5C\u4E3A reasoning_content \u53D1\u56DE\u6A21\u578B\uFF08DeepSeek \u5DE5\u5177\u601D\u8003\u6A21\u5F0F\u9700\u8981\uFF1BOpenAI \u5B98\u65B9\u7B49\u4E0D\u652F\u6301\u7684\u63A5\u53E3\u4FDD\u6301\u81EA\u52A8\u6216\u5173\u95ED\uFF09" }, Object.entries(reasoningModes).map(([key, name]) => /* @__PURE__ */ react_default.createElement("option", { key, value: key }, name))))), /* @__PURE__ */ react_default.createElement("div", { className: "provider-model-toolbar" }, /* @__PURE__ */ react_default.createElement("strong", null, "\u6A21\u578B ", /* @__PURE__ */ react_default.createElement("small", null, draft.models.length, " \u4E2A")), /* @__PURE__ */ react_default.createElement("span", { className: "provider-model-hint" }, "\u53C2\u6570\u5DF2\u7531\u76EE\u5F55\u8865\u9F50\uFF0C\u70B9\u300C\u53C2\u6570\u300D\u53EF\u5355\u4E2A\u8986\u76D6")), /* @__PURE__ */ react_default.createElement("div", { className: "provider-row" }, /* @__PURE__ */ react_default.createElement(
    "input",
    {
      "aria-label": "\u624B\u52A8\u6A21\u578B ID",
      placeholder: "\u624B\u52A8\u6DFB\u52A0\u6A21\u578B ID\uFF08\u4FDD\u5B58\u65F6\u81EA\u52A8\u8865\u53C2\u6570\uFF09",
      value: manual,
      onChange: (e) => setManual(e.target.value),
      onKeyDown: (e) => {
        if (e.key === "Enter" && !e.nativeEvent.isComposing && e.keyCode !== 229) {
          e.preventDefault();
          add();
        }
      }
    }
  ), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn-icon", title: "\u6DFB\u52A0\u6A21\u578B", "aria-label": "\u6DFB\u52A0\u6A21\u578B", disabled: !manual.trim(), onClick: add }, /* @__PURE__ */ react_default.createElement(Plus, { size: 17 })), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", disabled: !draft.base || !draft.name, onClick: () => run("discover") }, /* @__PURE__ */ react_default.createElement(Download, { size: 14 }), busy === "discover" ? "\u62C9\u53D6\u4E2D\u2026" : "\u62C9\u53D6\u6A21\u578B")), notice && /* @__PURE__ */ react_default.createElement("small", { role: "status" }, notice), pages > 1 && /* @__PURE__ */ react_default.createElement("div", { className: "provider-row provider-pages" }, /* @__PURE__ */ react_default.createElement("span", null, "\u5171 ", draft.models.length, " \u4E2A\u6A21\u578B"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn-icon small", title: "\u4E0A\u4E00\u9875", "aria-label": "\u4E0A\u4E00\u9875", disabled: !page, onClick: () => setPage(page - 1) }, /* @__PURE__ */ react_default.createElement(ChevronLeft, { size: 16 })), page + 1, " / ", pages, /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn-icon small", title: "\u4E0B\u4E00\u9875", "aria-label": "\u4E0B\u4E00\u9875", disabled: page + 1 >= pages, onClick: () => setPage(page + 1) }, /* @__PURE__ */ react_default.createElement(ChevronRight, { size: 16 }))), draft.models.slice(page * pageSize, (page + 1) * pageSize).map((model) => /* @__PURE__ */ react_default.createElement("section", { className: "provider-model", key: model.id, "aria-label": model.id }, /* @__PURE__ */ react_default.createElement("div", { className: "provider-model-head" }, /* @__PURE__ */ react_default.createElement("strong", { className: "ellipsis", title: model.id }, model.id), /* @__PURE__ */ react_default.createElement("small", { className: "provider-model-summary" }, modelSummary(model)), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn small", onClick: () => setExpanded(expanded === model.id ? "" : model.id) }, expanded === model.id ? /* @__PURE__ */ react_default.createElement(ChevronUp, { size: 13 }) : /* @__PURE__ */ react_default.createElement(ChevronDown, { size: 13 }), expanded === model.id ? "\u6536\u8D77" : "\u53C2\u6570"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn-icon small", title: `\u79FB\u9664\u6A21\u578B ${model.id}`, "aria-label": `\u79FB\u9664\u6A21\u578B ${model.id}`, onClick: () => remove(model.id) }, /* @__PURE__ */ react_default.createElement(Trash2, { size: 14 }))), expanded === model.id && /* @__PURE__ */ react_default.createElement("div", { className: "provider-model-body" }, /* @__PURE__ */ react_default.createElement("label", null, "\u4E0A\u4E0B\u6587\u957F\u5EA6", /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "number",
      min: 1,
      max: 1e8,
      placeholder: "\u672A\u77E5\uFF08tokens\uFF09",
      value: model.context ?? "",
      onChange: (e) => change(model.id, { context: e.target.value ? Number(e.target.value) : null })
    }
  )), /* @__PURE__ */ react_default.createElement("div", { className: "provider-modality", role: "group", "aria-label": `${model.id}\u8F93\u5165\u6A21\u6001` }, /* @__PURE__ */ react_default.createElement("span", { className: "provider-modality-title" }, "\u8F93\u5165\u6A21\u6001"), /* @__PURE__ */ react_default.createElement("small", { "data-source": model.modality_sources?.input ?? "unknown" }, model.modality_sources?.input === "auto" ? "\u76EE\u5F55/\u4E0A\u6E38\u8865\u9F50" : model.modality_sources?.input === "manual" ? "\u624B\u52A8\u8BBE\u7F6E" : "\u672A\u77E5\uFF08\u5C1D\u8BD5\u53D1\u9001\uFF09"), Object.entries(modalities).map(([key, name]) => /* @__PURE__ */ react_default.createElement("label", { key }, /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "checkbox",
      checked: model.modalities?.input?.includes(key) ?? false,
      onChange: (e) => change(model.id, { modalities: { ...model.modalities, input: e.target.checked ? [...model.modalities?.input ?? [], key] : (model.modalities?.input ?? []).filter((v) => v !== key) }, modality_sources: { ...model.modality_sources, input: "manual" } })
    }
  ), name))), /* @__PURE__ */ react_default.createElement("div", { className: "provider-modality", role: "group", "aria-label": `${model.id}\u8F93\u51FA\u6A21\u6001` }, /* @__PURE__ */ react_default.createElement("span", { className: "provider-modality-title" }, "\u8F93\u51FA\u6A21\u6001"), /* @__PURE__ */ react_default.createElement("small", { "data-source": model.modality_sources?.output ?? "unknown" }, model.modality_sources?.output === "auto" ? "\u76EE\u5F55/\u4E0A\u6E38\u8865\u9F50" : model.modality_sources?.output === "manual" ? "\u624B\u52A8\u8BBE\u7F6E" : "\u672A\u77E5"), Object.entries(modalities).map(([key, name]) => /* @__PURE__ */ react_default.createElement("label", { key }, /* @__PURE__ */ react_default.createElement(
    "input",
    {
      type: "checkbox",
      checked: model.modalities?.output?.includes(key) ?? false,
      onChange: (e) => change(model.id, { modalities: { ...model.modalities, output: e.target.checked ? [...model.modalities?.output ?? [], key] : (model.modalities?.output ?? []).filter((v) => v !== key) }, modality_sources: { ...model.modality_sources, output: "manual" } })
    }
  ), name))), /* @__PURE__ */ react_default.createElement("div", { className: "provider-efforts", role: "group", "aria-label": "\u652F\u6301\u7684\u601D\u8003\u6863\u4F4D" }, /* @__PURE__ */ react_default.createElement("span", null, "\u652F\u6301\u7684\u6863\u4F4D"), /* @__PURE__ */ react_default.createElement(
    "button",
    {
      type: "button",
      className: "btn small",
      title: model.effort_source === "manual" ? "\u5F53\u524D\u4E3A\u624B\u52A8\u6307\u5B9A\u6863\u4F4D\uFF08\u4E0D\u968F\u76EE\u5F55\u81EA\u52A8\u53D8\u5316\uFF09\u3002\u70B9\u51FB\u7ACB\u5373\u5207\u56DE\u81EA\u52A8\uFF0C\u8DDF\u968F models.dev / \u4E0A\u6E38\u6700\u65B0\u6863\u4F4D\u3002" : "\u5F53\u524D\u5DF2\u5F00\u542F\u81EA\u52A8\u8DDF\u968F\uFF08\u8DDF\u968F models.dev / \u4E0A\u6E38\u6700\u65B0\u58F0\u660E\uFF0C\u4E0D\u662F\u6B63\u5728\u52A0\u8F7D\u4E2D\uFF09\u3002\u624B\u52A8\u52FE\u9009\u4EFB\u610F\u6863\u4F4D\u4F1A\u5207\u6362\u4E3A\u624B\u52A8\u3002",
      onClick: () => resetEffortAuto(model.id, model.effort_source !== "manual")
    },
    model.effort_source === "manual" ? "\u624B\u52A8\u6307\u5B9A \xB7 \u70B9\u6B64\u81EA\u52A8" : "\u81EA\u52A8\uFF1A\u8DDF\u968F\u76EE\u5F55"
  ), (() => {
    const current = model.efforts || [];
    const candidates = [.../* @__PURE__ */ new Set([...Object.keys(efforts), ...current, ...Object.keys(model.variants || {})])];
    return candidates.map((key) => /* @__PURE__ */ react_default.createElement("label", { key, title: key }, /* @__PURE__ */ react_default.createElement(
      "input",
      {
        type: "checkbox",
        checked: current.includes(key),
        onChange: (e) => change(model.id, { efforts: e.target.checked ? [...current, key] : current.filter((v) => v !== key), effort_source: "manual" })
      }
    ), efforts[key] || key));
  })())))), error && /* @__PURE__ */ react_default.createElement("div", { className: "banner error", role: "alert" }, error), /* @__PURE__ */ react_default.createElement("div", { className: "provider-buttons" }, draft.id && /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn danger", onClick: () => {
    if (window.confirm(`\u5220\u9664 ${draft.name} \u53CA\u5176\u6A21\u578B\uFF1F`)) run("delete");
  } }, /* @__PURE__ */ react_default.createElement(Trash2, { size: 14 }), "\u5220\u9664"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", onClick: onClose }, "\u53D6\u6D88"), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn primary", disabled: !draft.base || !draft.name || !!manual.trim(), onClick: () => run("save") }, /* @__PURE__ */ react_default.createElement(Save, { size: 14 }), busy === "save" ? "\u4FDD\u5B58\u4E2D\u2026" : draft.models.length ? "\u4FDD\u5B58\u670D\u52A1\u5546" : "\u81EA\u52A8\u62C9\u53D6\u5E76\u4FDD\u5B58")));
}
function Providers() {
  const [rows, setRows] = useState([]);
  const [presets, setPresets] = useState(offlinePresets);
  const [editing, setEditing] = useState(null);
  const [error, setError] = useState("");
  useEffect(() => {
    config("list").then(setRows, (e) => setError(e.message));
    config("presets").then((p) => {
      if (Array.isArray(p) && p.length) setPresets(p);
    }, () => {
    });
  }, []);
  async function saved() {
    window.dispatchEvent(new Event("nori:models-changed"));
    setRows(await config("list"));
    setEditing(null);
    setError("");
  }
  const allPresets = [...presets, { id: "custom", name: "\u81EA\u5B9A\u4E49 OpenAI / Anthropic \u517C\u5BB9", custom: true }];
  function startAdd() {
    const preferred = presets.find((p) => p.id === "deepseek") || presets[0];
    setEditing(preferred ? presetDraft(preferred) : customTemplate());
  }
  return /* @__PURE__ */ react_default.createElement("section", { className: "section provider-settings" }, /* @__PURE__ */ react_default.createElement("style", null, styles), /* @__PURE__ */ react_default.createElement("h2", null, "\u6A21\u578B\u670D\u52A1\u5546", !editing && /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn", onClick: startAdd }, /* @__PURE__ */ react_default.createElement(Plus, { size: 15 }), "\u6DFB\u52A0\u670D\u52A1\u5546")), error && /* @__PURE__ */ react_default.createElement("div", { className: "banner error" }, error), editing ? /* @__PURE__ */ react_default.createElement(Editor, { initial: editing, onClose: () => setEditing(null), onSaved: saved, allPresets }) : rows.map((row) => /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "provider-entry", key: row.id, onClick: () => setEditing(row), title: "\u7F16\u8F91\u670D\u52A1\u5546" }, /* @__PURE__ */ react_default.createElement("span", { className: "ellipsis" }, row.name), /* @__PURE__ */ react_default.createElement("small", null, protocols[row.protocol], " \xB7 ", row.models.length), /* @__PURE__ */ react_default.createElement(Pencil, { size: 14 }))));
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
  .provider-editor>label,.provider-model-body>label,.provider-advanced>label,.provider-row label {display:grid;grid-template-columns:84px minmax(0,1fr)}
  .provider-advanced {border:1px solid var(--border);border-radius:8px;padding:8px 10px;display:grid;gap:8px}
  .provider-advanced summary {cursor:pointer;color:var(--text-muted);font-size:12px}
  .provider-model-toolbar {display:flex;align-items:baseline;gap:10px;margin-top:4px;color:var(--text)}
  .provider-model-toolbar small {color:var(--text-muted);font-weight:normal}
  .provider-model-hint {font-size:11px;color:var(--text-muted)}
  .provider-model {border:1px solid var(--border);border-radius:8px;padding:6px 10px;display:grid;gap:8px}
  .provider-model-head {display:flex;align-items:center;gap:8px;flex-wrap:wrap}
  .provider-model-head strong {flex:0 1 auto;min-width:0;overflow-wrap:anywhere;color:var(--text);font-weight:600}
  .provider-model-summary {color:var(--text-muted);font-size:12px;margin-left:auto}
  .provider-model-body {display:grid;gap:8px;padding-top:6px;border-top:1px solid var(--border)}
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
  @media(max-width:480px){.provider-editor>label,.provider-model-body>label,.provider-row label{grid-template-columns:70px minmax(0,1fr)}.provider-efforts span,.provider-modality-title{width:100%}.provider-entry small{font-size:10px}.provider-model-summary{margin-left:0;width:100%}}
`;
var index_default = {
  manifest: { id: "providers", name: "\u6A21\u578B\u670D\u52A1\u5546", version: "0.2.0" },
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
lucide-react/dist/esm/icons/chevron-down.js:
lucide-react/dist/esm/icons/chevron-left.js:
lucide-react/dist/esm/icons/chevron-right.js:
lucide-react/dist/esm/icons/chevron-up.js:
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
