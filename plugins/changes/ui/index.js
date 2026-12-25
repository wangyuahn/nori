// host-react:react
var R = globalThis.__NORI__.react;
var react_default = R;
var { Activity, Children, Component, Fragment, Profiler, PureComponent, StrictMode, Suspense, ViewTransition, __CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE, __COMPILER_RUNTIME, act, addTransitionType, cache, cacheSignal, captureOwnerStack, cloneElement, createContext, createElement, createRef, forwardRef, isValidElement, lazy, memo, startTransition, unstable_useCacheRefresh, use, useActionState, useCallback, useContext, useDebugValue, useDeferredValue, useEffect, useEffectEvent, useId, useImperativeHandle, useInsertionEffect, useLayoutEffect, useMemo, useOptimistic, useReducer, useRef, useState, useSyncExternalStore, useTransition, version } = R;

// plugins/changes/src/index.jsx
async function call(op, params) {
  const res = await fetch("/api/plugins/changes/call", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ method: op, params })
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `\u8BF7\u6C42\u5931\u8D25\uFF08${res.status}\uFF09`);
  return body;
}
var selection = { sessionId: null, seq: null, path: null };
var selectionListeners = /* @__PURE__ */ new Set();
function selectFile(sessionId, seq, path) {
  selection.sessionId = sessionId;
  selection.seq = seq;
  selection.path = path;
  selectionListeners.forEach((fn) => fn());
}
function useSelection() {
  const [, bump] = useState(0);
  useEffect(() => {
    const fn = () => bump((v) => v + 1);
    selectionListeners.add(fn);
    return () => selectionListeners.delete(fn);
  }, []);
  return selection;
}
function userItemText(item) {
  if (typeof item.content === "string") return item.content;
  if (Array.isArray(item.content)) {
    return item.content.filter((p) => p && p.type === "text").map((p) => p.text || "").join("\n");
  }
  return "";
}
function isUserItem(item) {
  const text = userItemText(item);
  return item.role === "user" && !item.name && Boolean(text) && !text.startsWith("[harness]");
}
function alignTurns(contextItems, records) {
  const texts = contextItems.filter(isUserItem).map(userItemText);
  const recTexts = records.map((r) => r.user_text || "");
  const n = texts.length;
  const m = recTexts.length;
  const result = new Array(n).fill(null);
  if (!n || !m) return result;
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i2 = n - 1; i2 >= 0; i2 -= 1) {
    for (let j2 = m - 1; j2 >= 0; j2 -= 1) {
      dp[i2][j2] = texts[i2] === recTexts[j2] ? dp[i2 + 1][j2 + 1] + 1 : Math.max(dp[i2 + 1][j2], dp[i2][j2 + 1]);
    }
  }
  let i = 0, j = 0;
  while (i < n) {
    if (j < m && texts[i] === recTexts[j] && dp[i][j] === dp[i + 1][j + 1] + 1) {
      result[i] = records[j];
      i += 1;
      j += 1;
    } else if (j < m && dp[i][j + 1] >= dp[i + 1][j]) {
      j += 1;
    } else {
      i += 1;
    }
  }
  return result;
}
var sessionStores = /* @__PURE__ */ new Map();
function storeFor(host, sessionId) {
  let st = sessionStores.get(sessionId);
  if (!st) {
    st = { aligned: [], jaligned: [], listeners: /* @__PURE__ */ new Set(), inFlight: null, timer: 0, off: null };
    sessionStores.set(sessionId, st);
  }
  return st;
}
function journalWindows(entries) {
  const out = [];
  let cur = null;
  for (const entry of entries || []) {
    if (entry.kind === "user") {
      if (cur) out.push(cur);
      cur = { user_text: entry.text || "", start_ms: entry.at_ms || 0, end_ms: entry.at_ms || 0 };
    } else if (entry.kind === "turn_finished" && cur) {
      cur.end_ms = entry.at_ms || cur.end_ms;
      out.push(cur);
      cur = null;
    }
  }
  if (cur) {
    cur.end_ms = Date.now();
    out.push(cur);
  }
  return out;
}
function refreshStore(host, sessionId, st) {
  if (st.inFlight) return st.inFlight;
  st.inFlight = Promise.all([
    call("turns", { session_id: sessionId }),
    host.agent.readContext(sessionId),
    host.agent.readJournal(sessionId).catch(() => [])
  ]).then(([tres, ctx, journal]) => {
    const items = ctx.items || [];
    st.aligned = alignTurns(items, tres.turns || []);
    st.jaligned = alignTurns(items, journalWindows(journal));
    st.listeners.forEach((fn) => fn());
  }).catch(() => {
  }).finally(() => {
    st.inFlight = null;
  });
  return st.inFlight;
}
function useTurnInfo(host, sessionId, turn, live) {
  const [, bump] = useState(0);
  useEffect(() => {
    if (!sessionId || live) return;
    const st2 = storeFor(host, sessionId);
    const notify = () => bump((v) => v + 1);
    st2.listeners.add(notify);
    void refreshStore(host, sessionId, st2);
    if (!st2.off) {
      st2.off = host.agent.subscribe((event) => {
        if (event.type !== "turn_finished" && event.type !== "turn_failed" && event.session_id !== sessionId) return;
        if (event.type === "turn_finished" || event.type === "turn_failed" || event.type === "context_edited" || event.type === "stream_reset") {
          window.clearTimeout(st2.timer);
          st2.timer = window.setTimeout(() => void refreshStore(host, sessionId, st2), 60);
        }
      });
    }
    return () => {
      st2.listeners.delete(notify);
    };
  }, [host, sessionId, live]);
  if (live || !sessionId) return { rec: void 0, meta: void 0 };
  const st = storeFor(host, sessionId);
  return { rec: st.aligned[turn], meta: st.jaligned[turn] };
}
function DiffIcon({ size = 18 }) {
  return /* @__PURE__ */ react_default.createElement("svg", { width: size, height: size, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: "2", strokeLinecap: "round", strokeLinejoin: "round" }, /* @__PURE__ */ react_default.createElement("path", { d: "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" }), /* @__PURE__ */ react_default.createElement("path", { d: "M14 2v6h6" }), /* @__PURE__ */ react_default.createElement("path", { d: "M9 15h6" }), /* @__PURE__ */ react_default.createElement("path", { d: "M12 12v6" }));
}
function PencilIcon() {
  return /* @__PURE__ */ react_default.createElement("svg", { width: "14", height: "14", viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: "2", strokeLinecap: "round", strokeLinejoin: "round" }, /* @__PURE__ */ react_default.createElement("path", { d: "M12 20h9" }), /* @__PURE__ */ react_default.createElement("path", { d: "M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z" }));
}
function ArrowIcon() {
  return /* @__PURE__ */ react_default.createElement("svg", { width: "14", height: "14", viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: "2", strokeLinecap: "round", strokeLinejoin: "round" }, /* @__PURE__ */ react_default.createElement("path", { d: "M5 12h14" }), /* @__PURE__ */ react_default.createElement("path", { d: "m12 5 7 7-7 7" }));
}
function ChangesCard({ rec, onPick, sourceTitle, onJump }) {
  const [expanded, setExpanded] = useState(false);
  if (!rec || !rec.count) return null;
  const files = expanded ? rec.files : rec.files.slice(0, 3);
  const rest = rec.count - 3;
  const totalLines = rec.total_added + rec.total_deleted;
  const addPct = totalLines ? rec.total_added / totalLines * 100 : 50;
  return /* @__PURE__ */ react_default.createElement("div", { className: "chg-card" }, sourceTitle ? /* @__PURE__ */ react_default.createElement("div", { className: "chg-source" }, /* @__PURE__ */ react_default.createElement("span", { className: "chg-source-name", title: sourceTitle }, "\u6765\u6E90\u6D3B\u52A8\uFF1A", sourceTitle), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "chg-jump", title: `\u8DF3\u8F6C\u5230\u6D3B\u52A8\uFF1A${sourceTitle}`, "aria-label": `\u8DF3\u8F6C\u5230\u6D3B\u52A8\uFF1A${sourceTitle}`, onClick: () => onJump?.() }, /* @__PURE__ */ react_default.createElement(ArrowIcon, null))) : null, /* @__PURE__ */ react_default.createElement("div", { className: "chg-head" }, /* @__PURE__ */ react_default.createElement("span", { className: "chg-title" }, /* @__PURE__ */ react_default.createElement(PencilIcon, null), rec.count, " \u4E2A\u6587\u4EF6\u5DF2\u4FEE\u6539"), /* @__PURE__ */ react_default.createElement("span", { className: "chg-stats" }, rec.total_added > 0 && /* @__PURE__ */ react_default.createElement("span", { className: "chg-add-num" }, "+", rec.total_added), rec.total_deleted > 0 && /* @__PURE__ */ react_default.createElement("span", { className: "chg-del-num" }, "-", rec.total_deleted), /* @__PURE__ */ react_default.createElement("span", { className: "chg-bar", "aria-hidden": "true" }, /* @__PURE__ */ react_default.createElement("i", { className: "add", style: { width: `${addPct}%` } }), /* @__PURE__ */ react_default.createElement("i", { className: "del", style: { width: `${100 - addPct}%` } })))), /* @__PURE__ */ react_default.createElement("div", { className: "chg-files" }, files.map((f) => /* @__PURE__ */ react_default.createElement("button", { type: "button", key: f.path, className: "chg-file", title: `\u67E5\u770B\u8FD9\u4E00\u8F6E ${f.path} \u7684 diff`, onClick: () => onPick(f.path) }, /* @__PURE__ */ react_default.createElement("span", { className: "chg-file-label" }, /* @__PURE__ */ react_default.createElement("span", { className: "chg-file-name" }, f.name), /* @__PURE__ */ react_default.createElement("span", { className: "chg-file-dir" }, f.dir)), /* @__PURE__ */ react_default.createElement("span", { className: "chg-file-nums" }, f.added > 0 && /* @__PURE__ */ react_default.createElement("span", { className: "chg-add-num" }, "+", f.added), f.deleted > 0 && /* @__PURE__ */ react_default.createElement("span", { className: "chg-del-num" }, "-", f.deleted))))), rest > 0 || expanded && rec.count > 3 ? /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "chg-more", onClick: () => setExpanded((v) => !v) }, expanded ? "\u6536\u8D77" : `\u8FD8\u6709 ${rest} \u4E2A\u6587\u4EF6`, " ", /* @__PURE__ */ react_default.createElement("span", { className: `chg-chev${expanded ? " up" : ""}` }, "\u2304")) : null);
}
function ChangesTurnFooter({ host, sessionId, turn, userText, live }) {
  const { rec, meta } = useTurnInfo(host, sessionId, turn, live);
  const ownSeq = rec ? rec.seq : null;
  const [cards, setCards] = useState([]);
  useEffect(() => {
    let alive = true;
    if (!sessionId || live) {
      setCards([]);
      return void 0;
    }
    call("turn_cards", { session_id: sessionId, own_seq: ownSeq, turn, user_text: userText || "", meta: meta || null }).then((res) => {
      if (alive) setCards(res.cards || []);
    }).catch(() => {
      if (alive) setCards([]);
    });
    return () => {
      alive = false;
    };
  }, [sessionId, ownSeq, meta, turn, userText, live]);
  if (!cards.length) return null;
  return /* @__PURE__ */ react_default.createElement(react_default.Fragment, null, cards.map((card) => /* @__PURE__ */ react_default.createElement(
    ChangesCard,
    {
      key: `${card.source_session_id}-${card.seq}`,
      rec: card,
      sourceTitle: card.source_title || null,
      onJump: () => host.ui.openSession?.(card.source_session_id),
      onPick: (filePath) => {
        selectFile(card.source_session_id || sessionId, card.seq, filePath);
        host.ui.openPanel("changes-diff");
      }
    }
  )));
}
function DiffPanel({ host, sessionId }) {
  const sel = useSelection();
  const targetSid = sel.sessionId && sel.seq !== null && sel.seq !== void 0 ? sel.sessionId : sessionId;
  const [turns, setTurns] = useState([]);
  const [seq, setSeq] = useState(null);
  const [path, setPath] = useState(null);
  const [diff, setDiff] = useState(null);
  const loadTurns = useCallback(async () => {
    if (!targetSid) {
      setTurns([]);
      return;
    }
    try {
      const res = await call("turns", { session_id: targetSid });
      setTurns((res.turns || []).filter((t) => t.count > 0));
    } catch {
    }
  }, [targetSid]);
  useEffect(() => {
    setSeq(null);
    setPath(null);
    setDiff(null);
    void loadTurns();
  }, [targetSid, loadTurns]);
  useEffect(() => {
    if (!targetSid) return;
    const off = host.agent.subscribe((event) => {
      if (event.session_id === targetSid && (event.type === "turn_finished" || event.type === "turn_failed")) void loadTurns();
    });
    return () => off();
  }, [host, targetSid, loadTurns]);
  useEffect(() => {
    if (sel.sessionId === targetSid && sel.seq !== null && sel.seq !== void 0) setSeq(sel.seq);
    if (sel.sessionId === targetSid && sel.path) setPath(sel.path);
  }, [sel.sessionId, sel.seq, sel.path, targetSid]);
  const curTurn = turns.find((t) => t.seq === seq) || null;
  useEffect(() => {
    if (seq === null && turns.length > 0) setSeq(turns[0].seq);
  }, [seq, turns]);
  useEffect(() => {
    if (curTurn && !curTurn.files.some((f) => f.path === path)) setPath(curTurn.files[0]?.path || null);
  }, [curTurn, path]);
  useEffect(() => {
    if (!targetSid || seq === null || !path) {
      setDiff(null);
      return;
    }
    let alive = true;
    call("diff", { session_id: targetSid, seq, path }).then((d) => {
      if (alive) setDiff(d);
    }).catch(() => {
      if (alive) setDiff(null);
    });
    return () => {
      alive = false;
    };
  }, [targetSid, seq, path]);
  return /* @__PURE__ */ react_default.createElement("div", { className: "chg-diff-panel" }, /* @__PURE__ */ react_default.createElement("div", { className: "chg-diff-toolbar" }, /* @__PURE__ */ react_default.createElement("select", { className: "chg-diff-select", value: seq ?? "", onChange: (e) => {
    setSeq(Number(e.target.value));
    setPath(null);
  }, "aria-label": "\u9009\u62E9\u56DE\u5408" }, turns.length === 0 && /* @__PURE__ */ react_default.createElement("option", { value: "" }, "\u65E0\u56DE\u5408\u6539\u52A8"), turns.map((t, idx) => /* @__PURE__ */ react_default.createElement("option", { key: t.seq, value: t.seq }, "\u7B2C ", idx + 1, " \u8F6E\u6539\u52A8\uFF08", t.count, " \u4E2A\u6587\u4EF6\uFF09"))), /* @__PURE__ */ react_default.createElement("button", { type: "button", className: "btn-icon small", title: "\u5237\u65B0", "aria-label": "\u5237\u65B0 diff", onClick: () => void loadTurns() }, "\u21BB")), curTurn && /* @__PURE__ */ react_default.createElement("div", { className: "chg-diff-toolbar", style: { paddingTop: 2 } }, /* @__PURE__ */ react_default.createElement("select", { className: "chg-diff-select", value: path || "", onChange: (e) => setPath(e.target.value), "aria-label": "\u9009\u62E9\u8981\u67E5\u770B\u7684\u6587\u4EF6" }, curTurn.files.map((f) => /* @__PURE__ */ react_default.createElement("option", { key: f.path, value: f.path }, f.name, "\uFF08+", f.added, " -", f.deleted, "\uFF09")))), path && /* @__PURE__ */ react_default.createElement("div", { className: "chg-diff-pathbar" }, /* @__PURE__ */ react_default.createElement("span", { className: "chg-diff-fullpath", title: path }, path), diff && /* @__PURE__ */ react_default.createElement("span", { className: "chg-file-nums" }, diff.added > 0 && /* @__PURE__ */ react_default.createElement("span", { className: "chg-add-num" }, "+", diff.added), diff.deleted > 0 && /* @__PURE__ */ react_default.createElement("span", { className: "chg-del-num" }, "-", diff.deleted))), /* @__PURE__ */ react_default.createElement("div", { className: "chg-diff-scroll" }, diff && diff.rows.length > 0 ? /* @__PURE__ */ react_default.createElement("div", { className: "chg-diff-body" }, diff.rows.map((r, i) => r.type === "hunk" ? /* @__PURE__ */ react_default.createElement("div", { key: i, className: "chg-line chg-hunk" }, r.text) : /* @__PURE__ */ react_default.createElement("div", { key: i, className: `chg-line ${r.type}` }, /* @__PURE__ */ react_default.createElement("span", { className: "chg-gutter" }, r.old_no || ""), /* @__PURE__ */ react_default.createElement("span", { className: "chg-gutter" }, r.new_no || ""), /* @__PURE__ */ react_default.createElement("span", { className: "chg-sign" }, r.type === "add" ? "+" : r.type === "del" ? "-" : ""), /* @__PURE__ */ react_default.createElement("code", { className: "chg-code" }, r.text || " ")))) : /* @__PURE__ */ react_default.createElement("div", { className: "chg-diff-empty" }, "\u8FD8\u6CA1\u6709\u53EF\u67E5\u770B\u7684\u56DE\u5408 diff\u3002")));
}
var styles = `
.chg-card { border: 1px solid var(--border-strong); border-radius: 10px; background: var(--raised); margin: 2px 0 12px; overflow: hidden; font-size: 13px; box-shadow: var(--input-shadow); animation: chg-card-in .16s ease-out; }
@keyframes chg-card-in { from { opacity: 0; } }
.chg-head { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 14px; }
.chg-title { display: flex; align-items: center; gap: 8px; font-weight: 600; color: var(--text); }
.chg-title svg { color: var(--text-muted); }
.chg-stats { display: flex; align-items: center; gap: 8px; font-variant-numeric: tabular-nums; }
.chg-bar { display: inline-flex; width: 44px; height: 5px; border-radius: 3px; overflow: hidden; }
.chg-bar i { display: block; height: 100%; }
.chg-bar i.add { background: #3fb950; }
.chg-bar i.del { background: #f85149; }
.chg-add-num { color: #2ea043; font-weight: 550; }
.chg-del-num { color: #e5484d; font-weight: 550; }
[data-theme="dark"] .chg-add-num { color: #4ade80; }
[data-theme="dark"] .chg-del-num { color: #ff7b72; }
.chg-files { display: flex; flex-direction: column; }
.chg-file { display: flex; align-items: center; justify-content: space-between; gap: 12px; width: 100%; padding: 8px 14px; border-top: 1px solid var(--border); text-align: left; background: transparent; }
.chg-file:hover { background: var(--hover); }
.chg-file-label { display: flex; align-items: baseline; gap: 8px; min-width: 0; overflow: hidden; }
.chg-file-name { font-weight: 600; color: var(--text); flex: none; }
.chg-file-dir { color: var(--text-muted); font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.chg-file-nums { display: flex; gap: 8px; flex: none; font-variant-numeric: tabular-nums; font-size: 12.5px; }
.chg-more { display: flex; align-items: center; gap: 6px; width: 100%; padding: 8px 14px; border-top: 1px solid var(--border); color: var(--text-secondary); font-size: 12.5px; text-align: left; background: transparent; }
.chg-more:hover { background: var(--hover); color: var(--text); }
.chg-chev { display: inline-block; transition: transform .14s ease; }
.chg-chev.up { transform: rotate(180deg); }
.chg-source { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 5px 8px 5px 14px; border-bottom: 1px solid var(--border); background: var(--bg); font-size: 12px; color: var(--text-muted); }
.chg-source-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 550; color: var(--text-secondary); }
.chg-jump { display: inline-flex; align-items: center; justify-content: center; width: 24px; height: 24px; flex: none; border: none; border-radius: 6px; background: transparent; color: var(--text-muted); cursor: pointer; }
.chg-jump:hover { background: var(--hover); color: var(--accent, #458ff2); }

.chg-diff-panel { display: flex; flex-direction: column; flex: 1; min-height: 0; height: 100%; }
.chg-diff-toolbar { display: flex; align-items: center; gap: 6px; padding: 10px 12px 4px; }
.chg-diff-select { flex: 1; min-width: 0; height: 30px; border: 1px solid var(--border-strong); border-radius: 6px; background: var(--surface); color: var(--text); font-size: 12.5px; padding: 0 8px; }
.chg-diff-pathbar { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 8px 12px 10px; border-bottom: 1px solid var(--border); }
.chg-diff-fullpath { font: 11.5px/1.5 var(--mono); color: var(--text-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.chg-diff-scroll { flex: 1; min-height: 0; overflow: auto; background: var(--bg); }
.chg-diff-body { width: max-content; min-width: 100%; font-family: var(--mono); }
.chg-line { display: grid; grid-template-columns: 38px 38px 16px max-content; align-items: stretch; min-height: 22px; font-size: 12px; line-height: 22px; }
.chg-line.ctx { background: var(--bg); }
.chg-line.add { background: rgba(46, 160, 67, .17); }
.chg-line.del { background: rgba(248, 81, 73, .16); }
.chg-line.chg-hunk { display: block; padding: 3px 12px; margin: 4px 0; background: var(--surface); color: var(--text-muted); font-size: 11.5px; border-top: 1px solid var(--border); border-bottom: 1px solid var(--border); }
.chg-gutter { color: var(--text-muted); opacity: .7; text-align: right; padding-right: 8px; user-select: none; font-size: 11px; }
.chg-sign { text-align: center; user-select: none; color: var(--text-muted); }
.chg-line.add .chg-sign { color: #2ea043; font-weight: 700; }
.chg-line.del .chg-sign { color: #e5484d; font-weight: 700; }
.chg-code { font-family: var(--mono); font-size: 12px; padding-right: 18px; white-space: pre; color: var(--text); }
.chg-diff-empty { padding: 20px 14px; color: var(--text-muted); font-size: 13px; }
`;
var index_default = {
  manifest: { id: "changes", name: "\u53D8\u66F4\u9884\u89C8", version: "0.1.0", description: "\u6BCF\u8F6E\u5DE5\u4F5C\u7ED3\u675F\u540E\u5728\u8BE5\u8F6E\u5185\u5BB9\u4E0B\u65B9\u663E\u793A\u6587\u4EF6\u6539\u52A8\u5361\u7247\u5E76\u5728\u53F3\u4FA7\u8FB9\u680F\u67E5\u770B diff" },
  activate(host) {
    host.ui.registerSlot("workspace", () => /* @__PURE__ */ react_default.createElement("style", null, styles));
    host.ui.registerTurnFooter(ChangesTurnFooter);
    host.ui.registerPanel({ id: "changes-diff", label: "Diff", icon: DiffIcon, component: DiffPanel });
    return () => {
      for (const st of sessionStores.values()) {
        window.clearTimeout(st.timer);
        st.off?.();
      }
      sessionStores.clear();
    };
  }
};
export {
  index_default as default
};
