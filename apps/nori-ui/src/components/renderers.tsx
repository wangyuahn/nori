import { Component, useEffect, useRef, useState, type ReactNode } from 'react';
import { Check, ChevronDown, ChevronRight, CircleAlert, Copy, FileText, ListTree, LoaderCircle, Sparkles, Terminal } from 'lucide-react';
import type {
  ContextItem, ItemRenderer, ItemView, PluginHostApi, ToolCall, TurnHeaderProps, WorkGroupProps, WorkRow,
} from '../plugin-api';

export function CopyButton({ text }: { text: string }) {
  const [state, setState] = useState('');
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setState('已复制');
    } catch { setState('复制失败'); }
    window.setTimeout(() => setState(''), 1600);
  };
  return <button className="btn-icon small copy-reply" onClick={copy} aria-label={state || '复制回复'} title={state || '复制回复'}>
    {state === '已复制' ? <Check size={14}/> : state ? <CircleAlert size={14}/> : <Copy size={14}/>}
  </button>;
}

/** The renderers the core draws the context with. Each one can be replaced by a plugin. */
export const coreRenderers: ItemRenderer[] = [
  {
    id: 'user',
    priority: 100,
    color: { label: '用户消息', dark: '#b2b5bd', light: '#9ca3af' },
    match: item => item.role === 'user' && !item.content.startsWith('[harness]'),
    render: (view, host) => <article className={`message message-user${view.item.sender === 'manager' ? ' message-manager' : ''}`}>{view.item.sender === 'manager' ? <div className="message-sender-tag">来自 Manager</div> : null}<div className="capsule"><div className="message-text">{view.item.content}</div><div className="message-attachments">{view.item.attachments?.map(file=><span className="message-attachment" key={file.id}>{file.modality==='image'?<img src={host.agent.attachmentUrl(view.sessionId??'',file.id)} alt={file.name}/>:<>{file.modality==='audio'?'♪':'▶'} {file.name}</>}</span>)}</div></div></article>,
  },
  {
    id: 'reply',
    priority: 100,
    color: { label: 'Task 回复', dark: '#42c28c', light: '#38b886' },
    match: (item, view) => item.role === 'assistant' && !view.call && view.reasoning === undefined && Boolean(item.content),
    render: ({ item, live }) => <article className="message message-agent">
      <div className={`capsule${live ? ' streaming' : ''}`}><div className="message-text">{item.content}</div></div>
    </article>,
  },
  {
    id: 'thinking',
    priority: 100,
    placement: 'work',
    work: { kind: 'thinking', label: '段思考' },
    // What the model thought, as it thought it: a step of the work, never the reply.
    match: (item, view) => item.role === 'assistant' && view.reasoning !== undefined,
    render: ({ live, reasoning }) => <StepRow
      variant="thinking"
      open={live}
      state={live ? 'running' : undefined}
      icon={live ? <LoaderCircle size={13} className="spin"/> : <Sparkles size={13}/>}
      headline={reasoning}
      detail={<p className="work-row-text">{reasoning}</p>}
    />,
  },
  {
    id: 'tool-call',
    priority: 100,
    placement: 'work',
    work: { kind: 'tool', label: '次工具调用' },
    // One call of an item that made several: the conversation hands each of them to this renderer.
    match: (item, view) => item.role === 'assistant' && Boolean(view.call),
    render: view => view.call ? <ToolRow call={view.call} view={view}/> : null,
  },
  {
    id: 'tool',
    priority: 50,
    placement: 'work',
    work: { kind: 'tool', label: '次工具调用' },
    // A result on its own, with no call left in the context to draw it with.
    match: (item, view) => item.role === 'tool' && !(item.tool_call_id && view.callOf(item.tool_call_id)),
    render: view => <ToolRow
      call={{ id: view.item.tool_call_id ?? 'result', name: view.item.tool_name ?? 'tool', arguments: view.item.arguments ?? {} }}
      view={{ ...view, resultOf: () => view.item }}
    />,
  },
  {
    id: 'tool-result',
    priority: 40,
    placement: 'hidden',
    // The call this belongs to is drawn by the item that made it.
    match: (item, view) => item.role === 'tool' && Boolean(item.tool_call_id && view.callOf(item.tool_call_id)),
    render: () => null,
  },
  {
    id: 'injection',
    // Above the user and reply renderers: an item that was inserted into the context is a step of
    // the work, whatever role it has.
    priority: 150,
    placement: 'work',
    work: { kind: 'injection', label: '次上下文注入' },
    match: item => typeof item.name === 'string' || item.role === 'system'
      || (item.role === 'user' && item.content.startsWith('[harness]')),
    render: (view, host) => <InjectionRow item={view.item} sessionId={view.sessionId} host={host}/>,
  },
  {
    id: 'unknown',
    priority: -1000,
    match: () => true,
    render: ({ item }) => <details className="unknown-item">
      <summary>{item.role} · 没有渲染器能显示这个条目</summary>
      <pre>{JSON.stringify(item, null, 2)}</pre>
    </details>,
  },
];

export function CoreTurnHeader({ durationMs, live, agentLabel }: TurnHeaderProps) {
  return <div className="turn-header">
    <img src="/nori.png" alt=""/>
    <span className="turn-name">{agentLabel || 'Task'}</span>
    {live && <LoaderCircle size={14} className="spin"/>}
    {durationMs !== null && <time className="turn-elapsed" title={`耗时 ${formatElapsed(durationMs)}`}>{formatElapsed(durationMs)}</time>}
  </div>;
}

/** Everything the agent did in a turn, in one container that can be folded away. */
/** Open while this work segment is still trailing with no message bubble after it; folds once a bubble follows or the turn ends. */
const FOLD_MS = 180;

export function CoreWorkGroup({ live, rows, children }: WorkGroupProps) {
  const [open, setOpen] = useState(live);
  const [folding, setFolding] = useState(false);
  const prevLive = useRef(live);
  const timer = useRef(0);

  useEffect(() => {
    if (prevLive.current === live) return;
    prevLive.current = live;
    window.clearTimeout(timer.current);
    if (live) {
      setFolding(false);
      setOpen(true);
    } else {
      setFolding(true);
      timer.current = window.setTimeout(() => { setOpen(false); setFolding(false); }, FOLD_MS);
    }
  }, [live]);

  useEffect(() => () => window.clearTimeout(timer.current), []);

  return <details className={`work-group${folding ? ' folding' : ''}`} open={open || folding}>
    <summary className="work-summary" onClick={event => {
      event.preventDefault();
      window.clearTimeout(timer.current);
      setFolding(false);
      setOpen(value => !value);
    }}>
      <ListTree size={16}/>
      <span>{summarizeWork(rows)}</span>
      <ChevronDown size={13}/>
    </summary>
    <div className={`work-clip${folding ? ' folding' : ''}`}>
      <div className="work-clip-inner"><div className="work-rows">{children}</div></div>
    </div>
  </details>;
}

/** `1 段思考、2 次工具调用`: one count per kind, in the order the kinds first appeared. */
export function summarizeWork(rows: WorkRow[]): string {
  const counts = new Map<string, { label: string; count: number }>();
  for (const row of rows) {
    const entry = counts.get(row.kind);
    if (entry) entry.count += 1;
    else counts.set(row.kind, { label: row.label, count: 1 });
  }
  return [...counts.values()].map(({ label, count }) => `${count} ${label}`).join('、');
}

export function formatElapsed(ms: number): string {
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
  return `${Math.floor(seconds / 3600)}h ${Math.floor((seconds % 3600) / 60)}m`;
}

interface StepRowProps {
  /** `thinking` and `tool` are the italic lines of the work; `plain` is a label. */
  variant: 'thinking' | 'tool' | 'plain';
  icon: ReactNode;
  headline: ReactNode;
  detail: ReactNode;
  state?: 'running' | 'error';
  /** Open by default; the reader can still fold it. */
  open?: boolean;
}

/** One row of the work group: an icon, a one-line summary, and the detail behind it. */
function StepRow({ variant, icon, headline, detail, state, open = false }: StepRowProps) {
  return <details className={`work-row ${variant}${state ? ` ${state}` : ''}`} open={open}>
    <summary>
      <span className="work-row-icon">{icon}</span>
      <span className="work-row-headline">{headline}</span>
      <ChevronRight size={13} className="work-row-chevron"/>
    </summary>
    <div className="work-row-detail">{detail}</div>
  </details>;
}

function ToolRow({ call, view }: { call: ToolCall; view: ItemView }) {
  const result = view.resultOf(call.id);
  const running = view.live && !result;
  const failed = result?.is_error === true;
  const output = [view.output, result?.content].filter(Boolean).join('\n');
  const failSummary = failed ? errorLine(result?.content || output) : '';
  return <StepRow
    variant="tool"
    state={failed ? 'error' : running ? 'running' : undefined}
    icon={running ? <LoaderCircle size={14} className="spin"/> : failed ? <CircleAlert size={14}/> : <Terminal size={14}/>}
    headline={failed ? <><strong>{call.name}</strong> <span className="tool-error-inline">失败：{failSummary}</span></> : <><strong>{call.name}</strong> {summarize(call)}</>}
    detail={<>
      <div className="tool-detail-bar"><span className="work-row-name">{call.name}{failed ? ' · 调用参数与完整错误输出' : ''}</span>{failed && output && <CopyButton text={output}/>}</div>
      <pre>{JSON.stringify(call.arguments, null, 2)}</pre>
      {output && <pre className="work-row-output">{output}</pre>}
    </>}
  />;
}

function InjectionRow({ item, sessionId, host }: { item: ContextItem; sessionId?: string | null; host: PluginHostApi }) {
  const text = item.content.startsWith('[harness] ') ? item.content.slice('[harness] '.length) : item.content;
  const name = typeof item.name === 'string' ? item.name : '';
  const atts = item.attachments ?? [];
  const imageCount = atts.filter(a => a.modality === 'image').length;
  return <StepRow
    variant="plain"
    icon={<FileText size={13}/>}
    open={imageCount > 0}
    headline={<>上下文注入{name && <span className="work-row-name"> · {name}</span>}{atts.length > 0 && <span className="work-row-name">（含 {imageCount ? `${imageCount} 张图片` : `${atts.length} 个附件`}）</span>}</>}
    detail={<>
      {text && <pre>{text}</pre>}
      {atts.length > 0 && <div className="injection-attachments">{atts.map((file, i) => file.modality === 'image'
        ? <img key={file.id || i} src={host.agent.attachmentUrl(sessionId ?? '', file.id)} alt={file.name}/>
        : <span key={file.id || i} className="work-row-name">{file.modality === 'audio' ? '♪' : '▶'} {file.name}</span>)}</div>}
    </>}
  />;
}

function errorLine(text: string): string {
  const line = (text || '').split('\n')[0].trim();
  if (!line) return '未知错误';
  return line.length > 140 ? `${line.slice(0, 139)}…` : line;
}

function summarize(call: ToolCall): string {
  const args = call.arguments;
  if (args && typeof args === 'object' && !Array.isArray(args)) {
    const record = args as Record<string, unknown>;
    for (const key of ['command', 'path', 'pattern', 'query', 'text']) {
      const value = record[key];
      if (typeof value === 'string') return value.length > 160 ? `${value.slice(0, 160)}…` : value;
    }
  }
  const text = JSON.stringify(args ?? {});
  return text.length > 160 ? `${text.slice(0, 160)}…` : text;
}

interface BoundaryProps {
  fallback: ReactNode;
  children: ReactNode;
}

/** A renderer that throws shows its raw item instead of taking the conversation down. */
export class RenderBoundary extends Component<BoundaryProps, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidUpdate(previous: BoundaryProps) {
    if (previous.children !== this.props.children && this.state.failed) this.setState({ failed: false });
  }

  render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}
