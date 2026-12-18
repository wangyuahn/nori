import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ArrowDown, ArrowUp, AudioLines, Bug, CircleAlert, FileCheck2, FilePlus2, FolderTree, GitPullRequest, Image as ImageIcon, LoaderCircle, Square, Video, X } from 'lucide-react';
import { ModelPicker } from './ModelPicker';
import type { AttachedFile, ModelSelection } from '../plugin-api';
import { useCore } from '../core';
import { CopyButton, CoreTurnHeader, CoreWorkGroup, RenderBoundary } from './renderers';
import { PluginBoundary } from './PluginBoundary';
import type {
  AgentApi, ContextItem, ItemView, JournalEntry, PluginHostApi, Session, ToolCall, ToolResult, WorkRow,
} from '../plugin-api';

/** What the running turn has produced so far, before it is written to the context file. */
type LiveBlock =
  | { kind: 'text'; text: string }
  | { kind: 'reasoning'; text: string }
  | { kind: 'tool'; call: ToolCall; output: string; result: ToolResult | null };

const suggestions = [
  { icon: FolderTree, title: '了解项目', prompt: '请阅读项目结构和主要入口，概括各模块的职责和运行方式。' },
  { icon: GitPullRequest, title: '审查改动', prompt: '请审查当前工作区的代码改动，列出潜在问题和需要补充的测试。' },
  { icon: Bug, title: '排查问题', prompt: '请帮我分析这个问题的原因并给出修复方案：\n' },
];

export interface ConversationProps {
  agent: AgentApi;
  host: PluginHostApi;
  sessionId: string | null;
  onSessionChange: (session: Session) => void;
  /** The directory a new session's tools run in; the server's own when left out. */
  workspace?: string;
  /** Components plugins added to the composer toolbar. */
  composerExtras?: React.ReactNode;
  /** What plugins put in place of the composer. */
  composerReplacement?: React.ReactNode;
}

export function Conversation({ agent, host, sessionId, onSessionChange, composerExtras, composerReplacement, workspace }: ConversationProps) {
  const { pluginHost, runtime, sessions, refreshSessions, client, models, sessionModels } = useCore();
  const current=sessions.find(s=>s.id===sessionId);
  const profileId=current?.profile;
  const profile=profileId ? runtime?.profiles[profileId] : undefined;
  const sessionModel=current?.model_override?.model ? sessionModels[sessionId!] : undefined;
  // A profile chat follows its own model when it has one, and what it takes as attachments is what
  // that model takes.
  const profileSelection=profileId&&profile?.independent_model ? runtime?.settings.profile_models?.[profileId] : undefined;
  const profileModel=profileId ? models.find(model=>model.id===((profileSelection??runtime?.settings)?.model??runtime?.default_model)) : undefined;
  const activeModalities=profileId ? profileModel?.modalities?.input : sessionModel?.modalities?.input ?? models.find(model=>model.id===runtime?.settings.model)?.modalities?.input;
  const [pendingModel,setPendingModel]=useState<ModelSelection>();
  const [changingModel,setChangingModel]=useState(false);
  const [attachments,setAttachments]=useState<AttachedFile[]>([]);
  const [attachmentDrafts]=useState(()=>new Map<string|null,AttachedFile[]>());
  const [uploading,setUploading]=useState(false);
  const fileInput=useRef<HTMLInputElement>(null);
  const [items, setItems] = useState<ContextItem[]>([]);
  const [journal, setJournal] = useState<JournalEntry[]>([]);
  const [blocks, setBlocks] = useState<LiveBlock[]>([]);
  const [running, setRunning] = useState(false);
  const [startedAt, setStartedAt] = useState(0);
  const [now, setNow] = useState(0);
  const [error, setError] = useState('');
  const [usage, setUsage] = useState<ContextUsage | null>(null);
  const drafts = useRef(new Map<string | null, string>());
  const [draft, setText] = useState('');
  const setDraft = (value: string) => {
    if (value) drafts.current.set(sessionId, value); else drafts.current.delete(sessionId);
    setText(value);
  };
  const [sending, setSending] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const currentId = useRef(sessionId);
  const scroll = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  const refresh = useCallback(async (): Promise<{ items: ContextItem[]; journal: JournalEntry[] } | null> => {
    if (!sessionId) {
      setItems([]);
      setJournal([]);
      return null;
    }
    try {
      const [context, entries] = await Promise.all([agent.readContext(sessionId), agent.readJournal(sessionId)]);
      if (sessionId !== currentId.current) return null;
      setItems(context.items);
      setJournal(entries);
      setUsage(lastUsage(entries));
      return { items: context.items, journal: entries };
    } catch (reason) {
      if (sessionId === currentId.current) setError(message(reason));
      return null;
    }
  }, [agent, sessionId]);

  /** Rebuild what is on screen from the server after events were missed. */
  const resync = useCallback(async () => {
    const loaded = await refresh();
    if (!loaded || !sessionId) return;
    try {
      const session = await agent.getSession(sessionId);
      if (sessionId !== currentId.current) return;
      if (session.status === 'running') {
        setStartedAt(lastUserAt(loaded.journal) ?? Date.now());
        setNow(Date.now());
        setRunning(true);
      } else {
        setBlocks([]);
        setRunning(false);
        // A turn that died with the application leaves the session failed without an event to say so.
        if (session.status === 'failed' && session.last_error) setError(session.last_error);
      }
    } catch {
      // `refresh` has already said why the context could not be read.
    }
  }, [agent, refresh, sessionId]);

  useEffect(() => {
    currentId.current = sessionId;
    setItems([]);
    setJournal([]);
    setText(drafts.current.get(sessionId) ?? '');
    setAttachments(attachmentDrafts.get(sessionId)??[]);
    setScrolled(false);
    setBlocks([]);
    setRunning(false);
    setError('');
    setUsage(null);
    stick.current = true;
    void resync();
  }, [resync]);

  useEffect(() => {
    if (!sessionId) return;
    const stop = agent.openEvents(sessionId);
    const off = agent.subscribe(event => {
      if (event.session_id !== sessionId) return;
      switch (event.type) {
        case 'turn_started':
          setBlocks([]);
          // The turn is announced once its user message is in the context file, so it is the last one
          // there. Reload first, then count it as running.
          void refresh().then(loaded => {
            if (sessionId !== currentId.current) return;
            setStartedAt((loaded && lastUserAt(loaded.journal)) ?? Date.now());
            setNow(Date.now());
            setRunning(true);
          });
          break;
        case 'text_delta':
          setBlocks(current => appendText(current, 'text', event.text));
          break;
        case 'reasoning_delta':
          setBlocks(current => appendText(current, 'reasoning', event.text));
          break;
        case 'tool_started':
          setBlocks(current => [
            ...current,
            { kind: 'tool', call: event.call, output: '', result: null },
          ]);
          break;
        case 'tool_output':
          setBlocks(current => current.map(block =>
            block.kind === 'tool' && block.call.id === event.call_id
              ? { ...block, output: block.output + event.chunk }
              : block));
          break;
        case 'tool_finished':
          setBlocks(current => current.map(block =>
            block.kind === 'tool' && block.call.id === event.call.id ? { ...block, result: event.result } : block));
          break;
        case 'context_usage':
          setUsage({ used: event.used, window: event.window, ratio: event.ratio, estimated: event.estimated });
          break;
        case 'context_edited':
        case 'context_inserted':
          void refresh();
          break;
        case 'turn_finished':
        case 'turn_failed':
          if (event.type === 'turn_failed') setError(event.error);
          // The turn stays drawn from what it produced until the context file has it all.
          void refresh().then(() => {
            if (sessionId !== currentId.current) return;
            setBlocks([]);
            setRunning(false);
          });
          break;
        case 'stream_lagged':
        case 'stream_reset':
          void resync();
          break;
        default:
          // An event this version does not know: what the server did is in the context file.
          void resync();
      }
    });
    return () => {
      off();
      stop();
    };
  }, [agent, sessionId, refresh, resync]);

  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => setNow(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [running]);

  useEffect(() => {
    const element = scroll.current;
    if (element && stick.current) element.scrollTop = element.scrollHeight;
  }, [items, blocks]);

  const send = async () => {
    const text = draft.trim();
    if ((!text&&!attachments.length) || running || sending || changingModel) return;
    setSending(true);
    setError('');
    let id = sessionId;
    const pendingAttachments=attachments;
    try {
      if (!id) {
        const session = await agent.createSession({ title: (text||attachments[0]?.name||'新活动').slice(0, 60), model_override: pendingModel, workspace });
        setPendingModel(undefined);
        if (currentId.current === sessionId) onSessionChange(session);
        id = session.id;
      }
      if (currentId.current === sessionId) {setDraft('');setAttachments([]);attachmentDrafts.delete(sessionId);}
      stick.current = true;
      await client.sendMessage(id,text,pendingAttachments);
    } catch (reason) {
      drafts.current.set(id, text);
      if(pendingAttachments.length) attachmentDrafts.set(id,pendingAttachments);
      if(id && id!==sessionId && currentId.current===id){try{onSessionChange(await agent.getSession(id));}catch{}}
      if (id === currentId.current || sessionId === currentId.current) {
        setText(text);
        setRunning(false);
        setError(message(reason));
      }
    } finally {
      setSending(false);
    }
  };

  const pickFiles=async(files:FileList|File[]|null)=>{
    if(!files?.length||uploading)return;
    const chosen=Array.from(files);
    const allowed=new Set(activeModalities??[]);
    const accepted=chosen.filter(file=>{
      const kind=file.type.startsWith('image/')?'image':file.type.startsWith('audio/')?'audio':file.type.startsWith('video/')?'video':null;
      if(!kind){setError(`不支持此附件类型：${file.name}`);return false;}
      if(kind==='image'&&!allowed.has('image')||kind==='audio'&&!allowed.has('audio')||kind==='video'&&!allowed.has('video')){setError(`${profileModel?.label??sessionModel?.label??profile?.label??'当前模型'}未确认支持${kind==='image'?'图片':kind==='audio'?'音频':'视频'}输入，请检查模型服务商里的模态设置。`);return false;}
      if(file.size>(kind==='video'?48:20)*1024*1024){setError(`附件过大：${file.name}`);return false;}
      return true;
    });
    if(!accepted.length)return;
    setUploading(true);setError('');
    try{
      let id=sessionId;
      if(!id){const session=await agent.createSession({title:(draft||accepted[0].name).slice(0,60),model_override:pendingModel,workspace});onSessionChange(session);id=session.id;currentId.current=id;}
      const uploaded=await Promise.all(accepted.map(file=>client.uploadAttachment(id!,file)));
      setAttachments(current=>{const next=[...current,...uploaded];attachmentDrafts.set(id!,next);return next;});
    }catch(reason){setError(message(reason));}
    finally{setUploading(false);if(fileInput.current)fileInput.current.value='';}
  };

  /** A screenshot or a file on the clipboard is an attachment; text copied with it is still pasted. */
  const pasteFiles = (event: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const data = event.clipboardData;
    const files = data.files.length
      ? Array.from(data.files)
      : Array.from(data.items).map(item => item.getAsFile()).filter((file): file is File => file !== null);
    if (!files.length) return;
    event.preventDefault();
    const text = data.getData('text/plain');
    if (text) {
      const element = event.currentTarget;
      const from = element.selectionStart ?? draft.length;
      const to = element.selectionEnd ?? draft.length;
      setDraft(`${draft.slice(0, from)}${text}${draft.slice(to)}`);
    }
    void pickFiles(files);
  };

  const results = useMemo(() => {
    const map = new Map<string, ContextItem>();
    for (const item of items) if (item.role === 'tool' && item.tool_call_id) map.set(item.tool_call_id, item);
    return map;
  }, [items]);
  const calls = useMemo(() => {
    const map = new Map<string, ToolCall>();
    for (const item of items) for (const call of item.tool_calls ?? []) map.set(call.id, call);
    return map;
  }, [items]);
  const durations = useMemo(() => turnDurations(journal), [journal]);
  const liveMs = running ? Math.max(0, now - startedAt) : null;
  const TurnHeader = pluginHost.turnHeader ?? CoreTurnHeader;
  const WorkGroup = pluginHost.workGroup ?? CoreWorkGroup;
  // The running turn is the last one in the context; -1 when none is.
  const liveTurnIndex = running ? countUserMessages(items) - 1 : -1;
  const isLive = (index: number) => index === liveTurnIndex;

  const rows: React.ReactNode[] = [];
  let turn = -1;
  let headed = false;
  let groups = 0;
  let open: { steps: WorkRow[]; nodes: React.ReactNode[] } | null = null;

  const closeWork = () => {
    if (!open) return;
    const group = open;
    open = null;
    const core = <CoreWorkGroup
      key={`work-${groups++}`}
      host={host}
      live={isLive(turn)}
      durationMs={isLive(turn) ? liveMs : durations[turn] ?? null}
      rows={group.steps}
    >{group.nodes}</CoreWorkGroup>;
    // A plugin's container that fails to render falls back to the core's.
    rows.push(WorkGroup === CoreWorkGroup
      ? core
      : <PluginBoundary key={`work-${groups}`} label="工作过程容器" fallback={core}>
        <WorkGroup
          host={host}
          live={isLive(turn)}
          durationMs={isLive(turn) ? liveMs : durations[turn] ?? null}
          rows={group.steps}
        >{group.nodes}</WorkGroup>
      </PluginBoundary>);
  };

  const draw = (key: string, view: ItemView) => {
    const renderer = pluginHost.rendererFor(view);
    const placement = renderer?.placement ?? 'message';
    if (placement === 'hidden') return;
    const fallback = <div className="message-note">{view.item.role}</div>;
    const node = <RenderBoundary key={key} fallback={fallback}>
      {renderer ? renderer.render(view, host) : fallback}
    </RenderBoundary>;
    if (placement === 'work' && renderer?.work) {
      // A step of the work: a row of the turn's one work group, not a bubble of its own.
      open ??= { steps: [], nodes: [] };
      open.steps.push({ id: key, kind: renderer.work.kind, label: renderer.work.label });
      open.nodes.push(node);
      return;
    }
    closeWork();
    rows.push(node);
    if (view.item.role === 'assistant' && !view.call && view.reasoning === undefined && !view.live && view.item.content) {
      rows.push(<CopyButton key={`${key}-copy`} text={view.item.content}/>);
    }
  };

  const drawReason = (key: string, reason: unknown) => {
    if (typeof reason !== 'string' || !reason) return;
    closeWork();
    rows.push(<div key={`reason-${key}`} className="context-reason" role="status">
      <FileCheck2 size={15}/><span>已更新上下文：{reason}</span>
    </div>);
  };

  /** An assistant item is drawn as its reasoning, its text, then one view per tool call. */
  const drawItem = (key: string, item: ContextItem, base: Omit<ItemView, 'item'>) => {
    const view = { ...base, item };
    if (item.role !== 'assistant') {
      draw(key, view);
      return;
    }
    const reasoning = typeof item.reasoning === 'string' ? item.reasoning : '';
    if (reasoning) draw(`${key}-reasoning`, { ...view, reasoning });
    if (item.content) draw(key, view);
    const calls = item.tool_calls ?? [];
    calls.forEach((call, index) => draw(`${key}-call-${index}`, { ...view, call }));
  };

  items.forEach((item, index) => {
    if (isUserMessage(item)) {
      closeWork();
      turn += 1;
      headed = false;
    } else if (!headed && turn >= 0) {
      headed = true;
      rows.push(<TurnHeader key={`turn-${turn}`} agentLabel={profile?.label} host={host} live={isLive(turn)} durationMs={isLive(turn) ? liveMs : durations[turn] ?? null}/>);
    }
    // A running turn is drawn from what it produces as it happens, which has all of it from the start
    // of the turn; its items in the context file would only repeat the rounds that are already done.
    if (isLive(turn) && !isUserMessage(item)) return;
    drawItem(String(index), item, {
      sessionId,
      live: false,
      output: '',
      resultOf: callId => results.get(callId),
      callOf: callId => calls.get(callId),
      turnMs: isLive(turn) ? liveMs : durations[turn] ?? null,
    });
    if (item.role === 'tool') drawReason(String(index), item.context_reason);
  });
  if (blocks.length > 0) {
    // What is being produced belongs to the running turn, whatever the context file holds right now.
    const blockTurn = liveTurnIndex >= 0 ? liveTurnIndex : turn;
    if (blockTurn !== turn) {
      closeWork();
      turn = blockTurn;
      headed = false;
    }
    if (!headed) {
      const core = <CoreTurnHeader key={`turn-${turn}`} agentLabel={profile?.label} host={host} live durationMs={liveMs}/>;
      rows.push(TurnHeader === CoreTurnHeader
        ? core
        : <PluginBoundary key={`turn-${turn}`} label="回合标题" fallback={core}>
          <TurnHeader agentLabel={profile?.label} host={host} live durationMs={liveMs}/>
        </PluginBoundary>);
    }
    const base = {
      sessionId,
      output: '',
      resultOf: () => undefined,
      callOf: () => undefined,
      turnMs: liveMs,
    };
    blocks.forEach((block, index) => {
      // Only the newest block is still being produced; the ones before it are done.
      const live = { ...base, live: index === blocks.length - 1 };
      if (block.kind === 'reasoning') {
        draw(`live-${index}`, { ...live, item: { role: 'assistant', content: '' }, reasoning: block.text });
      } else if (block.kind === 'text') {
        draw(`live-${index}`, { ...live, item: { role: 'assistant', content: block.text } });
      } else {
        const result = block.result;
        draw(`live-${index}`, {
          ...live,
          item: { role: 'assistant', content: '', tool_calls: [block.call] },
          call: block.call,
          output: block.output,
          resultOf: callId => callId === block.call.id && result
            ? { role: 'tool', content: result.content, is_error: result.is_error, tool_call_id: callId }
            : undefined,
          callOf: callId => callId === block.call.id ? block.call : undefined,
        });
        drawReason(`live-${index}`, result?.context_reason);
      }
    });
  }
  closeWork();

  const empty = rows.length === 0 && !running;
  return <section className={`chat-view${empty ? ' is-empty' : ''}`} style={profile?.color?{'--bubble-reply':profile.color} as React.CSSProperties:undefined}>
    <div
      className="chat-messages"
      ref={scroll}
      onScroll={event => {
        const element = event.currentTarget;
        stick.current = element.scrollHeight - element.scrollTop - element.clientHeight < 72;
        setScrolled(!stick.current);
      }}
    >
      {empty ? <div className="chat-welcome">
        <img src="/nori-work.png" alt=""/>
        <h1>{profile ? `交给 ${profile.label} 什么任务？` : '今天想做点什么？'}</h1>
      </div> : <div className="thread">
        {rows}
        {running && !blocks.length && <div className="thinking-indicator"><LoaderCircle className="spin" size={16}/>正在处理…</div>}
      </div>}
    </div>
    {composerReplacement ?? <div className="chat-composer-wrap">
      {!empty && scrolled && <button className="jump" aria-label="回到底部" title="回到底部" onClick={() => scroll.current?.scrollTo({ top: scroll.current.scrollHeight })}><ArrowDown size={17}/></button>}
      {error && <div className="banner error" role="alert">
        <CircleAlert size={14}/>
        <span>{error}</span>
        <button className="btn-icon small" type="button" aria-label="关闭提示" title="关闭提示" onClick={() => setError('')}><X size={13}/></button>
      </div>}
      <div className="chat-input-area">
        <div className="attachment-chips" hidden={!attachments.length}>{attachments.map(item=><AttachmentChip
          key={item.id}
          item={item}
          preview={item.modality==='image'&&sessionId ? agent.attachmentUrl(sessionId,item.id) : null}
          onRemove={()=>setAttachments(current=>{const next=current.filter(value=>value.id!==item.id);attachmentDrafts.set(sessionId,next);return next;})}
        />)}</div>
        <textarea
          ref={input}
          readOnly={sending}
          className="chat-input"
          aria-label="消息"
          placeholder={running ? 'Nori 正在工作…' : '向 Nori 提问，或描述一个编程任务…'}
          value={draft}
          rows={Math.min(8, Math.max(1, draft.split('\n').length))}
          onChange={event => setDraft(event.target.value)}
          onPaste={pasteFiles}
          onKeyDown={event => {
            if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing && event.keyCode !== 229) {
              event.preventDefault();
              void send();
            }
          }}
        />
        <div className="composer-toolbar">
          <div className="composer-toolbar-left">
            <button className="btn-icon" type="button" title="添加图片、音频或视频" aria-label="添加附件" disabled={running||sending||uploading} onClick={()=>fileInput.current?.click()}><FilePlus2 size={17}/></button>
            <input ref={fileInput} type="file" multiple accept="image/*,audio/*,video/*" hidden aria-label="选择附件" onChange={event=>void pickFiles(event.target.files)}/>
            <ModelPicker profile={profileId} local={sessionId ? current?.model_override : pendingModel}
              disabled={running || sending || (!!sessionId && !current)} onLocalChange={async next=>{
                if (!sessionId) {setPendingModel(next??undefined);return;}
                setChangingModel(true);
                try {await agent.setSessionModel(sessionId,next); await refreshSessions();}
                catch(e) {setError(message(e));}
                finally {setChangingModel(false);}
              }}/>
            {usage && <ContextUsage usage={usage}/>}
            {composerExtras}
          </div>
          <div className="composer-toolbar-right">
            {running
              ? <button className="chat-send-btn stop" type="button" onClick={() => sessionId && void agent.cancelTurn(sessionId).catch(reason => setError(message(reason)))} aria-label="停止这一轮" title="停止这一轮"><Square size={14}/></button>
              : <button className="chat-send-btn" type="button" onClick={() => void send()} disabled={(!draft.trim()&&!attachments.length) || sending || uploading} aria-label="发送" title="发送">{sending||uploading ? <LoaderCircle className="spin" size={18}/> : <ArrowUp size={20}/>}</button>}
          </div>
        </div>
      </div>
      {empty && <div className="suggestions">{suggestions.map(item => <button key={item.title} title={item.prompt} disabled={sending} onClick={() => {
        setDraft(draft ? `${draft}\n${item.prompt}` : item.prompt);
        input.current?.focus();
      }}><item.icon size={16}/>{item.title}</button>)}</div>}
    </div>}
  </section>;
}

/** One attachment above the input: a picture as its own thumbnail, anything else as a named chip. */
function AttachmentChip({ item, preview, onRemove }: { item: AttachedFile; preview: string | null; onRemove: () => void }) {
  const [broken, setBroken] = useState(false);
  const thumbnail = preview && !broken ? preview : null;
  return <span className={`attachment-chip${thumbnail ? ' with-preview' : ''}`} title={item.name}>
    {thumbnail
      ? <a href={thumbnail} target="_blank" rel="noreferrer" title={`打开 ${item.name}`}><img src={thumbnail} alt={item.name} onError={() => setBroken(true)}/></a>
      : <>{item.modality === 'image' ? <ImageIcon size={15}/> : item.modality === 'audio' ? <AudioLines size={15}/> : <Video size={15}/>}<span>{item.name}</span></>}
    <button type="button" aria-label={`移除附件 ${item.name}`} onClick={onRemove}><X size={13}/></button>
  </span>;
}

/** How full the model's context window is after a session's last model call. */
interface ContextUsage {
  used: number;
  window: number | null;
  ratio: number | null;
  estimated: boolean;
}

/** The latest usage the journal recorded, so the gauge is right when a session is opened. */
function lastUsage(journal: JournalEntry[]): ContextUsage | null {
  for (let index = journal.length - 1; index >= 0; index -= 1) {
    const entry = journal[index];
    if (entry.kind !== 'usage' || typeof entry.used !== 'number') continue;
    return {
      used: entry.used,
      window: typeof entry.window === 'number' ? entry.window : null,
      ratio: typeof entry.ratio === 'number' ? entry.ratio : null,
      estimated: entry.estimated === true,
    };
  }
  return null;
}

function ContextUsage({ usage }: { usage: ContextUsage }) {
  const level = usage.ratio === null ? '' : usage.ratio >= 0.95 ? ' danger' : usage.ratio >= 0.8 ? ' warning' : '';
  const label = usage.ratio === null ? `${Math.round(usage.used / 1000)}k tokens` : `上下文 ${Math.round(usage.ratio * 100)}%`;
  const title = `${usage.estimated ? '估算' : '服务商报告'}：已用 ${usage.used.toLocaleString()} tokens`
    + (usage.window ? `，窗口 ${usage.window.toLocaleString()}` : '，窗口未知');
  return <span className={`context-usage${level}`} title={title}>{label}</span>;
}

function isUserMessage(item: ContextItem): boolean {
  return item.role === 'user' && !item.name && !item.content.startsWith('[harness]');
}

function countUserMessages(items: ContextItem[]): number {
  return items.filter(isUserMessage).length;
}

/** When the last user message was sent, in ms; `null` when the journal has none. */
function lastUserAt(journal: JournalEntry[]): number | null {
  for (let index = journal.length - 1; index >= 0; index -= 1) {
    const entry = journal[index];
    if (entry.kind === 'user' && typeof entry.at_ms === 'number') return entry.at_ms;
  }
  return null;
}

/** How long each turn took, in the order the turns were started. A turn that has not finished has none. */
function turnDurations(journal: JournalEntry[]): (number | null)[] {
  const durations: (number | null)[] = [];
  for (const entry of journal) {
    if (entry.kind === 'user') durations.push(null);
    if (entry.kind === 'turn_finished' && durations.length > 0 && typeof entry.duration_ms === 'number') {
      durations[durations.length - 1] = entry.duration_ms;
    }
  }
  return durations;
}

function appendText(blocks: LiveBlock[], kind: 'text' | 'reasoning', text: string): LiveBlock[] {
  const last = blocks[blocks.length - 1];
  if (last?.kind === kind) return [...blocks.slice(0, -1), { kind, text: last.text + text }];
  return [...blocks, { kind, text }];
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
