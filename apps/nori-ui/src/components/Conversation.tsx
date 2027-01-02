import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowDown, ArrowUp, AudioLines, Bug, Check, ChevronDown, FileCheck2, FilePlus2, FolderTree, GitPullRequest, Image as ImageIcon, LoaderCircle, Plus, Search, Sparkles, Square, Tags, Video, X } from 'lucide-react';
import { ModelPicker } from './ModelPicker';
import { FloatingWindow } from './FloatingWindow';
import { SkillPicker, useSkillCatalog } from './SkillPicker';
import type { AttachedFile, ModelSelection } from '../plugin-api';
import { useCore } from '../core';
import { CopyButton, CoreTurnHeader, CoreWorkGroup, RenderBoundary } from './renderers';
import { PluginBoundary } from './PluginBoundary';
import { ErrorBanner } from './ErrorBanner';
import type {
  AgentApi, ContextBreakdown, ContextItem, ContextUsageSnapshot, ItemRenderer, ItemView, JournalEntry, PluginHostApi, Session, ToolCall, ToolResult, WorkRow,
} from '../plugin-api';

/** What the running turn has produced so far, before it is written to the context file. */
type LiveBlock =
  | { kind: 'text'; text: string }
  | { kind: 'reasoning'; text: string }
  | { kind: 'tool'; call: ToolCall; output: string; result: ToolResult | null };

type LoadedContext = { items: ContextItem[]; journal: JournalEntry[] };

type RefreshWaiter = { minPass: number; resolve: (value: LoadedContext | null) => void };

const REFRESH_COALESCE_MS = 100;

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
  /** Group staged for a new task draft; owned by the caller so it survives panel toggles. */
  pendingGroup?: string;
  onPendingGroupChange?: (group: string) => void;
  /** On-demand skills staged for a new task draft. */
  pendingSkills?: string[];
  onPendingSkillsChange?: (skills: string[]) => void;
  /** Components plugins added to the composer toolbar. */
  composerExtras?: React.ReactNode;
  /** Plugin components rendered above the composer input area. */
  aboveComposer?: React.ReactNode;
  /** What plugins put in place of the composer. */
  composerReplacement?: React.ReactNode;
}

export function Conversation({ agent, host, sessionId, onSessionChange, composerExtras, composerReplacement, aboveComposer, workspace, pendingGroup, onPendingGroupChange, pendingSkills, onPendingSkillsChange }: ConversationProps) {
  const { pluginHost, runtime, sessions, refreshSessions, client, models, sessionModels } = useCore();
  const [localGroup, setLocalGroup] = useState('');
  const [localSkills, setLocalSkills] = useState<string[]>([]);
  const draftGroup = pendingGroup ?? localGroup;
  const draftSkills = pendingSkills ?? localSkills;
  const setDraftGroup = useCallback((value: string) => {
    setLocalGroup(value);
    onPendingGroupChange?.(value);
  }, [onPendingGroupChange]);
  const setDraftSkills = useCallback((value: string[]) => {
    setLocalSkills(value);
    onPendingSkillsChange?.(value);
  }, [onPendingSkillsChange]);
  const [skillPickerOpen, setSkillPickerOpen] = useState(false);
  const { skills: skillCatalog } = useSkillCatalog(!sessionId);
  const draftGroups = useMemo(() => [...new Set(
    sessions.filter(s => !s.profile && (s.group ?? '').trim()).map(s => (s.group ?? '').trim()),
  )].sort((a, b) => a.localeCompare(b)), [sessions]);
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
  const [liveBlocks, setLiveBlocksState] = useState<LiveBlock[]>([]);
  const liveBlocksRef = useRef<LiveBlock[]>([]);
  const setLiveBlocks = (next: LiveBlock[]) => {
    liveBlocksRef.current = next;
    setLiveBlocksState(next);
  };
  const updateLiveBlocks = (update: (list: LiveBlock[]) => LiveBlock[]) => setLiveBlocks(update(liveBlocksRef.current));
  const [liveTurn, setLiveTurnState] = useState<number | null>(null);
  const liveTurnRef = useRef<number | null>(null);
  const setLiveTurn = useCallback((next: number | null) => {
    liveTurnRef.current = next;
    setLiveTurnState(next);
  }, []);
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
  const itemsRef = useRef(items);
  const runningRef = useRef(false);
  const acceptingDeltasRef = useRef(false);
  const liveSeq = useRef(0);
  const refreshSeq = useRef(0);
  const usageSeq = useRef(0);
  const refreshCtl = useRef<{
    running: boolean;
    passCount: number;
    rerun: boolean;
    timer: number | null;
    waiters: RefreshWaiter[];
  }>({ running: false, passCount: 0, rerun: false, timer: null, waiters: [] });
  const pumpRef = useRef<() => Promise<void>>(async () => {});
  const scroll = useRef<HTMLDivElement>(null);
  const threadRef = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const userScrollAt = useRef(0);
  const setStick = useCallback((next: boolean) => {
    stick.current = next;
    if (scroll.current) scroll.current.style.overflowAnchor = next ? 'none' : 'auto';
  }, []);
  const markUserScroll = () => { userScrollAt.current = performance.now(); };

  const pendingDeltas = useRef<Array<{ kind: 'text' | 'reasoning'; text: string } | { kind: 'tool_output'; callId: string; chunk: string }>>([]);
  // Last message sent from this composer; used to restore it to draft if cancelled before any model reply.
  const lastSentRef = useRef<{ sessionId: string; text: string; attachments: AttachedFile[] } | null>(null);
  const deltaTimer = useRef<number | null>(null);
  const flushDeltas = useCallback(() => {
    if (deltaTimer.current !== null) {
      window.clearTimeout(deltaTimer.current);
      deltaTimer.current = null;
    }
    const batch = pendingDeltas.current;
    if (!batch.length) return;
    pendingDeltas.current = [];
    if (!acceptingDeltasRef.current || liveTurnRef.current === null) return;
    let next = liveBlocksRef.current;
    for (const d of batch) {
      if (d.kind === 'tool_output') {
        next = next.map(b => b.kind === 'tool' && b.call.id === d.callId ? { ...b, output: b.output + d.chunk } : b);
      } else {
        next = appendText(next, d.kind, d.text);
      }
    }
    liveBlocksRef.current = next;
    setLiveBlocksState(next);
  }, []);
  const pushDelta = (d: (typeof pendingDeltas.current)[number]) => {
    if (!acceptingDeltasRef.current || liveTurnRef.current === null) return;
    pendingDeltas.current.push(d);
    if (deltaTimer.current === null) deltaTimer.current = window.setTimeout(flushDeltas, 40);
  };

  const refreshPass = useCallback(async (sid: string): Promise<LoadedContext | null> => {
    try {
      const usageSeqAtStart = usageSeq.current;
      const seq = ++refreshSeq.current;
      const [context, entries, snapshot] = await Promise.all([
        agent.readContext(sid),
        agent.readJournal(sid),
        agent.readContextUsage(sid).catch(() => null),
      ]);
      if (sid !== currentId.current || refreshSeq.current !== seq) return null;
      const nextItems = preserveItemRefs(itemsRef.current, context.items);
      itemsRef.current = nextItems;
      setItems(nextItems);
      setJournal(prev => sameJournal(prev, entries) ? prev : entries);
      if (usageSeq.current === usageSeqAtStart) {
        const nextUsage = mergeUsage(lastUsage(entries), snapshot);
        setUsage(prev => sameUsage(prev, nextUsage) ? prev : nextUsage);
      }
      return { items: nextItems, journal: entries };
    } catch (reason) {
      if (sid === currentId.current) setError(message(reason));
      return null;
    }
  }, [agent]);

  pumpRef.current = async () => {
    const ctl = refreshCtl.current;
    if (ctl.running) return;
    const sid = currentId.current;
    if (!sid) {
      const rest = ctl.waiters.splice(0);
      for (const waiter of rest) waiter.resolve(null);
      return;
    }
    ctl.running = true;
    try {
      while (sid === currentId.current) {
        const pass = ++ctl.passCount;
        ctl.rerun = false;
        const loaded = await refreshPass(sid);
        if (sid !== currentId.current) {
          const rest = ctl.waiters.splice(0);
          for (const waiter of rest) waiter.resolve(null);
          break;
        }
        const ready = ctl.waiters.filter(waiter => waiter.minPass <= pass);
        ctl.waiters = ctl.waiters.filter(waiter => waiter.minPass > pass);
        for (const waiter of ready) waiter.resolve(loaded);
        if (!ctl.rerun && ctl.waiters.length === 0) break;
      }
    } finally {
      ctl.running = false;
      if (ctl.waiters.length && currentId.current !== sid) {
        if (ctl.timer !== null) { window.clearTimeout(ctl.timer); ctl.timer = null; }
        void pumpRef.current();
      }
    }
  };

  /**
   * Single-flight + coalescing context reload. Immediate callers get a pass that starts after
   * their call; non-immediate bursts (e.g. context_inserted hooks) share one trailing pass.
   */
  const scheduleRefresh = useCallback((opts: { immediate?: boolean } = {}): Promise<LoadedContext | null> => {
    const ctl = refreshCtl.current;
    return new Promise(resolve => {
      ctl.waiters.push({ minPass: ctl.passCount + 1, resolve });
      if (ctl.running) {
        ctl.rerun = true;
        if (opts.immediate && ctl.timer !== null) {
          window.clearTimeout(ctl.timer);
          ctl.timer = null;
        }
        return;
      }
      if (opts.immediate) {
        if (ctl.timer !== null) { window.clearTimeout(ctl.timer); ctl.timer = null; }
        void pumpRef.current();
      } else if (ctl.timer === null) {
        ctl.timer = window.setTimeout(() => {
          ctl.timer = null;
          void pumpRef.current();
        }, REFRESH_COALESCE_MS);
      }
    });
  }, []);

  /** Rebuild what is on screen from the server after events were missed. */
  const resync = useCallback(async () => {
    const seq = ++liveSeq.current;
    const loaded = await scheduleRefresh({ immediate: true });
    if (!loaded || !sessionId || seq !== liveSeq.current || sessionId !== currentId.current) return;
    try {
      const session = await agent.getSession(sessionId);
      if (sessionId !== currentId.current || seq !== liveSeq.current) return;
      if (session.status === 'running') {
        const nextLiveTurn = Math.max(0, countUserMessages(loaded.items) - 1);
        updateLiveBlocks(list => buildTurnTokens(turnItemEntries(loaded.items, nextLiveTurn), list).flatMap(t => t.kind === 'block' ? [t.block] : []));
        acceptingDeltasRef.current = true;
        setLiveTurn(nextLiveTurn);
        runningRef.current = true;
        setStartedAt(lastUserAt(loaded.journal) ?? Date.now());
        setNow(Date.now());
        setRunning(true);
      } else {
        acceptingDeltasRef.current = false;
        runningRef.current = false;
        setLiveTurn(null);
        setLiveBlocks([]);
        setRunning(false);
        // A turn that died with the application leaves the session failed without an event to say so.
        if (session.status === 'failed' && session.last_error) setError(session.last_error);
      }
    } catch {
      // `refreshPass` has already said why the context could not be read.
    }
  }, [agent, scheduleRefresh, sessionId, setLiveTurn]);

  useEffect(() => {
    currentId.current = sessionId;
    usageSeq.current += 1;
    refreshSeq.current += 1;
    itemsRef.current = [];
    setItems([]);
    setJournal([]);
    setText(drafts.current.get(sessionId) ?? '');
    setSkillPickerOpen(false);
    setAttachments(attachmentDrafts.get(sessionId)??[]);
    setScrolled(false);
    runningRef.current = false;
    acceptingDeltasRef.current = false;
    liveSeq.current += 1;
    const ctl = refreshCtl.current;
    if (ctl.timer !== null) { window.clearTimeout(ctl.timer); ctl.timer = null; }
    ctl.rerun = false;
    const pendingWaiters = ctl.waiters.splice(0);
    for (const waiter of pendingWaiters) waiter.resolve(null);
    if (deltaTimer.current !== null) { window.clearTimeout(deltaTimer.current); deltaTimer.current = null; }
    pendingDeltas.current = [];
    setLiveBlocks([]);
    setLiveTurn(null);
    setRunning(false);
    setError('');
    setUsage(null);
    setStick(true);
    setScrolled(false);
    void resync();
  }, [resync, setLiveTurn, setStick]);

  useEffect(() => {
    if (!sessionId) return;
    const stop = agent.openEvents(sessionId);
    const off = agent.subscribe(event => {
      if (event.session_id !== sessionId) return;
      if (event.type !== 'text_delta' && event.type !== 'reasoning_delta' && event.type !== 'tool_output') flushDeltas();
      switch (event.type) {
        case 'turn_started': {
          liveSeq.current += 1;
          const seq = liveSeq.current;
          // New turn index = number of user messages currently in context: never N-1, which
          // would point at the previous (already finished) turn while items lags the event.
          const nextLiveTurn = countUserMessages(itemsRef.current);
          acceptingDeltasRef.current = true;
          pendingDeltas.current = [];
          setLiveBlocks([]);
          setLiveTurn(nextLiveTurn);
          runningRef.current = true;
          setRunning(true);
          setStartedAt(Date.now());
          setNow(Date.now());
          void scheduleRefresh({ immediate: true }).then(loaded => {
            if (sessionId !== currentId.current || seq !== liveSeq.current || !loaded) return;
            setStartedAt(lastUserAt(loaded.journal) ?? Date.now());
            setNow(Date.now());
          });
          break;
        }
        case 'text_delta':
          pushDelta({ kind: 'text', text: event.text });
          break;
        case 'reasoning_delta':
          pushDelta({ kind: 'reasoning', text: event.text });
          break;
        case 'tool_started':
          if (!acceptingDeltasRef.current) break;
          updateLiveBlocks(list => list.some(block => block.kind === 'tool' && block.call.id === event.call.id)
            ? list
            : [...list, { kind: 'tool', call: event.call, output: '', result: null }]);
          break;
        case 'tool_output':
          pushDelta({ kind: 'tool_output', callId: event.call_id, chunk: event.chunk });
          break;
        case 'tool_finished':
          if (!acceptingDeltasRef.current) break;
          updateLiveBlocks(list => list.map(block =>
            block.kind === 'tool' && block.call.id === event.call.id ? { ...block, result: event.result } : block));
          break;
        case 'context_usage': {
          usageSeq.current += 1;
          const nextUsage = { used: event.used, window: event.window, ratio: event.ratio, estimated: event.estimated, breakdown: event.breakdown };
          setUsage(prev => sameUsage(prev, nextUsage) ? prev : nextUsage);
          break;
        }
        case 'context_inserted':
          void scheduleRefresh();
          break;
        case 'context_edited':
          void scheduleRefresh({ immediate: true });
          break;
        case 'turn_finished':
        case 'turn_failed': {
          if (event.type === 'turn_failed') setError(event.error);
          // Stop accepting new stream deltas and stop the Stop button/timer right away, but keep
          // drawing the streamed blocks under the same keys until the saved context is loaded.
          acceptingDeltasRef.current = false;
          liveSeq.current += 1;
          const seq = liveSeq.current;
          runningRef.current = false;
          setRunning(false);
          setNow(Date.now());
          const isCancelled = event.type === 'turn_finished' && event.outcome === 'cancelled';
          const fillDraft = (last: { text: string; attachments: NonNullable<ContextItem['attachments']> }) => {
            lastSentRef.current = null;
            const typedSince = drafts.current.get(sessionId) || '';
            setDraft(typedSince ? `${last.text}\n${typedSince}` : last.text);
            if (last.attachments.length) {
              const existingAtt = attachmentDrafts.get(sessionId) || [];
              const nextAtt = [...last.attachments, ...existingAtt.filter(a => !last.attachments.some(s => s.id === a.id))];
              attachmentDrafts.set(sessionId, nextAtt);
              setAttachments(nextAtt);
            }
          };
          const restoreCancelledDraft = (contextItems: ContextItem[]): boolean => {
            const lastSent = lastSentRef.current;
            if (!lastSent || lastSent.sessionId !== sessionId) return false;
            let lastUserIdx = -1;
            for (let i = contextItems.length - 1; i >= 0; i -= 1) {
              if (isUserMessage(contextItems[i])) { lastUserIdx = i; break; }
            }
            const keptInContext = lastUserIdx >= 0 && contextItems[lastUserIdx].content === lastSent.text;
            if (keptInContext) return false;
            fillDraft(lastSent);
            return true;
          };
          // Never leave a finished turn stuck in live state if a context read hangs.
          const safetyTimer = window.setTimeout(() => {
            if (sessionId !== currentId.current || seq !== liveSeq.current) return;
            runningRef.current = false;
            setRunning(false);
            setLiveBlocks([]);
            setLiveTurn(null);
          }, 2000);
          void scheduleRefresh({ immediate: true }).then(loaded => {
            window.clearTimeout(safetyTimer);
            if (sessionId !== currentId.current || seq !== liveSeq.current) return;
            // Clear live state whether or not the context reload succeeded.
            runningRef.current = false;
            setRunning(false);
            setLiveBlocks([]);
            setLiveTurn(null);
            if (!isCancelled) return;
            const lastSent = lastSentRef.current;
            if (!lastSent || lastSent.sessionId !== sessionId) return;
            if (loaded) {
              restoreCancelledDraft(loaded.items);
              return;
            }
            // Context reload failed: retry the withdrawal check, and never lose the typed draft.
            let attempt = 0;
            const retry = () => {
              if (sessionId !== currentId.current || seq !== liveSeq.current) return;
              const currentLast = lastSentRef.current;
              if (!currentLast || currentLast.sessionId !== sessionId) return;
              attempt += 1;
              void scheduleRefresh({ immediate: true }).then(reloaded => {
                if (sessionId !== currentId.current || seq !== liveSeq.current) return;
                if (reloaded) {
                  restoreCancelledDraft(reloaded.items);
                  return;
                }
                if (attempt < 2) window.setTimeout(retry, 400);
                else {
                  const last = lastSentRef.current;
                  if (last && last.sessionId === sessionId) {
                    fillDraft(last);
                    window.setTimeout(() => {
                      if (sessionId === currentId.current) void scheduleRefresh({ immediate: true });
                    }, 400);
                  }
                }
              });
            };
            window.setTimeout(retry, 400);
          });
          break;
        }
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
      if (deltaTimer.current !== null) { window.clearTimeout(deltaTimer.current); deltaTimer.current = null; }
      pendingDeltas.current = [];
      off();
      stop();
    };
  }, [agent, sessionId, scheduleRefresh, resync, flushDeltas, setLiveTurn]);

  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => setNow(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [running]);

  useLayoutEffect(() => {
    const element = scroll.current;
    if (element && stick.current) element.scrollTop = element.scrollHeight;
  }, [items, liveBlocks, liveTurn, running]);

  useEffect(() => {
    const scroller = scroll.current;
    const thread = threadRef.current;
    if (!scroller || !thread || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (stick.current) {
        scroller.scrollTop = scroller.scrollHeight;
        setScrolled(false);
      }
    });
    observer.observe(thread);
    return () => observer.disconnect();
  }, [sessionId, items.length, running]);

  const send = async () => {
    const text = draft.trim();
    if ((!text&&!attachments.length) || running || sending || changingModel) return;
    setSending(true);
    setError('');
    let id = sessionId;
    const pendingAttachments=attachments;
    const groupValue = draftGroup.trim();
    const metaOptions = {
      ...(groupValue ? { group: groupValue } : {}),
      ...(draftSkills.length ? { skills: draftSkills } : {}),
    };
    try {
      if (!id) {
        const session = await agent.createSession({ title: (text||attachments[0]?.name||'新活动').slice(0, 60), model_override: pendingModel, workspace, ...metaOptions });
        setPendingModel(undefined);
        setDraftGroup('');
        setDraftSkills([]);
        if (currentId.current === sessionId) onSessionChange(session);
        id = session.id;
      }
      if (currentId.current === sessionId) {setDraft('');setAttachments([]);attachmentDrafts.delete(sessionId);}
      lastSentRef.current = { sessionId: id, text, attachments: pendingAttachments };
      setStick(true);
      setScrolled(false);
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
      const groupValue=draftGroup.trim();
      const metaOptions={...(groupValue?{group:groupValue}:{}),...(draftSkills.length?{skills:draftSkills}:{})};
      if(!id){const session=await agent.createSession({title:(draft||accepted[0].name).slice(0,60),model_override:pendingModel,workspace,...metaOptions});setDraftGroup('');setDraftSkills([]);onSessionChange(session);id=session.id;currentId.current=id;}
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
  const durations = useMemo(() => alignedTurnDurations(items, journal), [items, journal]);
  const TurnHeader = pluginHost.turnHeader ?? CoreTurnHeader;
  const TurnFooter = pluginHost.turnFooter;
  const WorkGroup = pluginHost.workGroup ?? CoreWorkGroup;
  const liveMs = liveTurn !== null ? Math.max(0, now - startedAt) : null;
  const isLive = (index: number) => liveTurn !== null && index === liveTurn;
  const liveTurnTokens = liveTurn !== null
    ? buildTurnTokens(turnItemEntries(items, liveTurn), liveBlocks)
    : [];
  const hasLiveBlocks = liveBlocks.length > 0;

  const rows: React.ReactNode[] = [];
  let turn = -1;
  let headed = false;
  let groups = 0;
  let textOrd = 0;
  let reasonOrd = 0;
  let open: { steps: WorkRow[]; nodes: React.ReactNode[] } | null = null;

  const closeWork = (afterBubble = false) => {
    if (!open) return;
    const group = open;
    open = null;
    // Fold bound to emitting a message bubble: once a bubble follows this work segment, its
    // work is done and folds immediately — even while the overall turn is still running.
    // Only the trailing segment with no bubble after it yet stays live during the turn.
    const groupLive = !afterBubble && isLive(turn);
    const groupIndex = groups++;
    const core = <CoreWorkGroup
      key={`work-${groupIndex}`}
      host={host}
      live={groupLive}
      durationMs={isLive(turn) ? liveMs : durations[turn] ?? null}
      rows={group.steps}
    >{group.nodes}</CoreWorkGroup>;
    // A plugin's container that fails to render falls back to the core's.
    rows.push(WorkGroup === CoreWorkGroup
      ? core
      : <PluginBoundary key={`work-${groupIndex}`} label="工作过程容器" fallback={core}>
        <WorkGroup
          host={host}
          live={groupLive}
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
      <MemoItemRenderer renderer={renderer} view={view} host={host}/>
    </RenderBoundary>;
    if (placement === 'work' && renderer?.work) {
      // A step of the work: a row of the turn's one work group, not a bubble of its own.
      open ??= { steps: [], nodes: [] };
      open.steps.push({ id: key, kind: renderer.work.kind, label: renderer.work.label });
      open.nodes.push(node);
      return;
    }
    closeWork(true);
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

  /**
   * Shared key rules for saved items and streamed tokens alike: text and reasoning use their
   * ordinal among blocks of that kind in the turn, tool calls use call.id, notes use global index.
   */
  const drawItem = (item: ContextItem, gi: number, base: Omit<ItemView, 'item'>) => {
    if (item.role !== 'assistant') {
      draw(`item-${gi}`, { ...base, item });
      return;
    }
    const view = { ...base, item };
    const reasoning = typeof item.reasoning === 'string' ? item.reasoning : '';
    if (reasoning) draw(`reasoning-${turn}-${reasonOrd++}`, { ...view, reasoning });
    if (item.content) draw(`text-${turn}-${textOrd++}`, view);
    for (const call of item.tool_calls ?? []) draw(`call-${call.id}`, { ...view, call });
  };

  const drawTokens = (t: number, tokens: TurnToken[]) => {
    const base = {
      sessionId,
      output: '',
      resultOf: () => undefined,
      callOf: () => undefined,
      turnMs: isLive(t) ? liveMs : durations[t] ?? null,
    };
    let lastBlockIndex = -1;
    tokens.forEach((token, index) => { if (token.kind === 'block') lastBlockIndex = index; });
    let tTextOrd = 0;
    let tReasonOrd = 0;
    const pendingReasons: Array<{ key: string; reason: unknown }> = [];
    const flushReasons = () => {
      for (const entry of pendingReasons) drawReason(entry.key, entry.reason);
      pendingReasons.length = 0;
    };
    tokens.forEach((token, tokenIndex) => {
      if (token.kind === 'item') {
        flushReasons();
        draw(token.key, { ...base, item: token.item, live: false, resultOf: callId => results.get(callId), callOf: callId => calls.get(callId) });
        return;
      }
      const { block } = token;
      const viewBase = { ...base, live: isLive(t) && tokenIndex === lastBlockIndex };
      if (block.kind !== 'tool') flushReasons();
      if (block.kind === 'reasoning') {
        draw(`reasoning-${t}-${tReasonOrd++}`, { ...viewBase, item: { role: 'assistant', content: '' }, reasoning: block.text });
      } else if (block.kind === 'text') {
        draw(`text-${t}-${tTextOrd++}`, { ...viewBase, item: { role: 'assistant', content: block.text } });
      } else {
        const result = block.result;
        const key = `call-${block.call.id}`;
        draw(key, {
          ...viewBase,
          item: { role: 'assistant', content: '', tool_calls: [block.call] },
          call: block.call,
          output: block.output,
          resultOf: callId => callId === block.call.id && result
            ? { role: 'tool', content: result.content, is_error: result.is_error, tool_call_id: callId, context_reason: result.context_reason }
            : undefined,
          callOf: callId => callId === block.call.id ? block.call : undefined,
        });
        if (result?.context_reason) pendingReasons.push({ key, reason: result.context_reason });
      }
    });
    flushReasons();
  };

  const drawTurnFooter = (t: number, userText: string, live: boolean) => {
    if (!TurnFooter) return;
    rows.push(<PluginBoundary key={`turn-footer-${t}`} label="回合尾部" fallback={null}>
      <TurnFooter host={host} sessionId={sessionId} turn={t} userText={userText} live={live}/>
    </PluginBoundary>);
  };

  const drawnLiveTurns = new Set<number>();
  let lastUserText = '';
  items.forEach((item, index) => {
    if (isUserMessage(item)) {
      closeWork();
      if (turn >= 0) drawTurnFooter(turn, lastUserText, isLive(turn));
      turn += 1;
      headed = false;
      textOrd = 0;
      reasonOrd = 0;
      lastUserText = item.content;
    } else if (!headed && turn >= 0) {
      headed = true;
      rows.push(<TurnHeader key={`turn-${turn}`} agentLabel={profile?.label} host={host} live={isLive(turn)} durationMs={isLive(turn) ? liveMs : durations[turn] ?? null}/>);
    }
    if (isUserMessage(item)) {
      drawItem(item, index, {
        sessionId,
        live: false,
        output: '',
        resultOf: callId => results.get(callId),
        callOf: callId => calls.get(callId),
        turnMs: durations[turn] ?? null,
      });
      return;
    }
    // A live turn draws its ordered tokens once (saved items and notes in place, live tail merged in).
    if (isLive(turn)) {
      if (!drawnLiveTurns.has(turn)) {
        drawnLiveTurns.add(turn);
        closeWork();
        drawTokens(turn, liveTurnTokens);
        closeWork();
      }
      return;
    }
    drawItem(item, index, {
      sessionId,
      live: false,
      output: '',
      resultOf: callId => results.get(callId),
      callOf: callId => calls.get(callId),
      turnMs: durations[turn] ?? null,
    });
    if (item.role === 'tool') drawReason(item.tool_call_id ? `call-${item.tool_call_id}` : `item-${index}`, item.context_reason);
  });
  if (liveTurn !== null && !drawnLiveTurns.has(liveTurn)) {
    closeWork();
    if (turn < liveTurn) {
      if (turn >= 0) drawTurnFooter(turn, lastUserText, false);
      turn = liveTurn;
      headed = false;
      textOrd = 0;
      reasonOrd = 0;
      lastUserText = lastSentRef.current?.sessionId === sessionId ? lastSentRef.current.text : '';
    }
    if (!headed) {
      headed = true;
      rows.push(<TurnHeader key={`turn-${liveTurn}`} agentLabel={profile?.label} host={host} live durationMs={liveMs}/>);
    }
    drawTokens(liveTurn, liveTurnTokens);
    closeWork();
  }
  closeWork();
  if (turn >= 0) drawTurnFooter(turn, lastUserText, isLive(turn));

  const empty = rows.length === 0 && !running && liveTurn === null;
  return <section className={`chat-view${empty ? ' is-empty' : ''}`} data-profile={profileId}>
    <div
      className="chat-messages"
      ref={scroll}
      onWheel={markUserScroll}
      onTouchStart={markUserScroll}
      onPointerDown={event => { if (event.target === event.currentTarget) markUserScroll(); }}
      onKeyDown={event => {
        if (['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End'].includes(event.key)) markUserScroll();
      }}
      onScroll={event => {
        if (performance.now() - userScrollAt.current > 250) return;
        const element = event.currentTarget;
        const away = element.scrollHeight - element.scrollTop - element.clientHeight >= 72;
        setStick(!away);
        setScrolled(away);
      }}
    >
      {empty ? <div className="chat-welcome">
        <img src="/nori-work.png" alt=""/>
        <h1>{profile ? `交给 ${profile.label} 什么任务？` : '今天想做点什么？'}</h1>
      </div> : <div className="thread" ref={threadRef}>
        {rows}
        {running && !hasLiveBlocks && <div className="thinking-indicator"><LoaderCircle className="spin" size={16}/>正在处理…</div>}
      </div>}
    </div>
    {composerReplacement ?? <div className="chat-composer-wrap">
      {!empty && scrolled && <button className="jump" aria-label="回到底部" title="回到底部" onClick={() => {
        setStick(true);
        setScrolled(false);
        scroll.current?.scrollTo({ top: scroll.current.scrollHeight, behavior: 'smooth' });
      }}><ArrowDown size={17}/></button>}
      {error && <ErrorBanner error={error} onClose={() => setError('')} />}
      {aboveComposer}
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
            {!sessionId && <>
              <DraftGroupPill value={draftGroup} groups={draftGroups} onChange={setDraftGroup}/>
              <button type="button" className={`draft-pill draft-skills-btn draft-skills-pill${draftSkills.length ? ' is-set' : ''}`} aria-haspopup="dialog"
                title={draftSkills.length ? draftSkills.map(id => skillCatalog?.find(item => item.id === id)?.name || id).join('、') : '为任务挂载按需 Skills'}
                onClick={() => setSkillPickerOpen(true)}>
                <Sparkles size={13}/>
                <span className="draft-pill-label">{draftSkills.length ? `Skills · ${draftSkills.length}` : 'Skills'}</span>
              </button>
            </>}
            {usage && <ContextUsage key={sessionId ?? 'none'} usage={usage} sessionId={sessionId} running={running} onError={text => setError(text)}/>}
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
    {skillPickerOpen && !sessionId && <FloatingWindow title="选择挂载 Skills" className="skill-dialog draft-skill-dialog" onClose={() => setSkillPickerOpen(false)}>
      <div className="skill-dialog-body">
        <SkillPicker selected={draftSkills} onChange={setDraftSkills}/>
        <footer className="skill-dialog-footer">
          <span>将在创建任务时挂载</span>
          <button type="button" className="btn primary" onClick={() => setSkillPickerOpen(false)}>完成</button>
        </footer>
      </div>
    </FloatingWindow>}
  </section>;
}

interface DraftGroupOption {
  key: string;
  kind: 'group' | 'create' | 'clear';
  value: string;
  label: string;
}

function DraftGroupPill({ value, groups, onChange }: { value: string; groups: string[]; onChange: (next: string) => void }) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const wrapRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const listboxId = useId();

  const trimmed = value.trim();
  const q = query.trim();
  const lower = q.toLowerCase();
  const filtered = groups.filter(name => !lower || name.toLowerCase().includes(lower));
  const exactIndex = filtered.indexOf(q);
  if (q && exactIndex > 0) {
    const [exact] = filtered.splice(exactIndex, 1);
    filtered.unshift(exact);
  }
  const canCreate = q.length > 0 && !groups.includes(q);
  const options: DraftGroupOption[] = [
    ...filtered.map(name => ({ key: `group:${name}`, kind: 'group' as const, value: name, label: name })),
    ...(canCreate ? [{ key: `create:${q}`, kind: 'create' as const, value: q, label: `使用「${q}」` }] : []),
    ...(trimmed ? [{ key: 'clear', kind: 'clear' as const, value: '', label: '不分组（清除分组）' }] : []),
  ];
  const currentIndex = options.length ? Math.min(activeIndex, options.length - 1) : -1;
  const activeOption = currentIndex >= 0 ? options[currentIndex] : undefined;

  const close = useCallback((restoreFocus = false) => {
    setOpen(false);
    if (restoreFocus) triggerRef.current?.focus({ preventScroll: true });
  }, []);

  const choose = (option: DraftGroupOption) => {
    onChange(option.kind === 'clear' ? '' : option.value);
    close(true);
  };

  useEffect(() => {
    if (!open) return;
    inputRef.current?.focus({ preventScroll: true });
    const onPointerDown = (event: PointerEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(event.target as Node)) setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !event.isComposing && event.keyCode !== 229) {
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus({ preventScroll: true });
      }
    };
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open || currentIndex < 0) return;
    listRef.current?.querySelector(`[data-index="${currentIndex}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [currentIndex, open, query]);

  return <div className="draft-pill-wrap" ref={wrapRef}>
    <button type="button" ref={triggerRef} className={`draft-pill draft-group-pill${trimmed ? ' is-set' : ''}`}
      aria-haspopup="listbox" aria-expanded={open} title={trimmed ? `分组：${trimmed}` : '设置任务分组'}
      onClick={() => {
        if (open) { setOpen(false); return; }
        setQuery('');
        setActiveIndex(Math.max(0, groups.indexOf(trimmed)));
        setOpen(true);
      }}>
      <Tags size={13}/>
      <span className="draft-pill-label">{trimmed || '分组'}</span>
      <ChevronDown size={12} className="draft-pill-chevron"/>
    </button>
    {open && <div className="draft-group-pop" role="dialog" aria-label="选择分组">
      <div className="draft-group-pop-search">
        <Search size={13}/>
        <input ref={inputRef} value={query} maxLength={64} placeholder="输入或选择分组" aria-label="草稿分组"
          role="combobox" aria-expanded="true" aria-controls={listboxId}
          aria-activedescendant={activeOption && activeOption.kind !== 'clear' ? `${listboxId}-${currentIndex}` : undefined}
          onChange={event => { setQuery(event.target.value); setActiveIndex(0); }}
          onKeyDown={event => {
            if (event.nativeEvent.isComposing || event.keyCode === 229) return;
            if (event.key === 'ArrowDown') {
              event.preventDefault();
              setActiveIndex(index => options.length ? (Math.min(index, options.length - 1) + 1) % options.length : 0);
            } else if (event.key === 'ArrowUp') {
              event.preventDefault();
              setActiveIndex(index => options.length ? (Math.min(index, options.length - 1) - 1 + options.length) % options.length : 0);
            } else if (event.key === 'Enter') {
              event.preventDefault();
              if (activeOption) choose(activeOption);
            }
          }}/>
      </div>
      <div className="draft-group-pop-list" id={listboxId} ref={listRef} role="listbox" aria-label="已有分组">
        {!options.some(option => option.kind !== 'clear') && <div className="draft-group-pop-empty">输入分组名称后回车即可新建</div>}
        {options.map((option, index) => <button type="button" key={option.key}
          id={`${listboxId}-${index}`}
          role={option.kind === 'clear' ? undefined : 'option'}
          aria-selected={option.kind === 'clear' ? undefined : option.kind === 'group' && option.value === trimmed}
          data-index={index} data-active={index === currentIndex ? 'true' : 'false'}
          className={`draft-group-option${option.kind === 'create' ? ' is-create' : ''}${option.kind === 'clear' ? ' is-clear' : ''}${option.kind === 'group' && option.value === trimmed ? ' is-selected' : ''}`}
          onMouseDown={event => event.preventDefault()}
          onMouseEnter={() => setActiveIndex(index)}
          onClick={() => choose(option)}>
          {option.kind === 'clear' && <X size={12}/>}
          <span className="draft-group-option-label">{option.label}</span>
          {option.kind === 'group' && option.value === trimmed && <Check size={13} className="draft-group-check"/>}
          {option.kind === 'create' && <Plus size={13} className="draft-group-add"/>}
        </button>)}
      </div>
    </div>}
  </div>;
}

/** One attachment above the input: a picture as its own thumbnail, anything else as a named chip. */
function AttachmentChip({ item, preview, onRemove }: { item: AttachedFile; preview: string | null; onRemove: () => void }) {
  const [broken, setBroken] = useState(false);
  const [open, setOpen] = useState(false);
  const thumbnail = preview && !broken ? preview : null;
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation();
        setOpen(false);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open]);
  return <span className={`attachment-chip${thumbnail ? ' with-preview' : ''}`} title={item.name}>
    {thumbnail
      ? <>
          <button type="button" className="attachment-preview" title={`预览 ${item.name}`} onClick={() => setOpen(true)}><img src={thumbnail} alt={item.name} onError={() => setBroken(true)}/></button>
          {open && <div className="attachment-lightbox" role="dialog" aria-modal="true" aria-label={item.name} onClick={event => { if (event.target === event.currentTarget) setOpen(false); }}>
            <button type="button" className="attachment-lightbox-close" aria-label="关闭预览" title="关闭预览" onClick={() => setOpen(false)}><X size={20}/></button>
            <img src={thumbnail} alt={item.name}/>
          </div>}
        </>
      : <>{item.modality === 'image' ? <ImageIcon size={15}/> : item.modality === 'audio' ? <AudioLines size={15}/> : <Video size={15}/>}<span>{item.name}</span></>}
    <button type="button" className="attachment-remove" aria-label={`移除附件 ${item.name}`} onClick={onRemove}><X size={13}/></button>
  </span>;
}

/** How full the model's context window is after a session's last model call. */
interface ContextUsage {
  used: number;
  window: number | null;
  ratio: number | null;
  estimated: boolean;
  breakdown?: ContextBreakdown;
}

const BREAKDOWN_PARTS: { key: keyof ContextBreakdown; label: string; color: string }[] = [
  { key: 'system', label: '系统提示词', color: '#9ca3af' },
  { key: 'tools', label: '工具定义', color: '#b794d8' },
  { key: 'user', label: '用户消息', color: '#3b9eff' },
  { key: 'reminders', label: '系统提醒', color: '#e3c15a' },
  { key: 'assistant', label: '模型回复', color: '#4ecdc4' },
  { key: 'tool_results', label: '工具结果', color: '#f28c52' },
];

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
      breakdown: readBreakdown(entry.breakdown),
    };
  }
  return null;
}

function mergeUsage(base: ContextUsage | null, snapshot: ContextUsageSnapshot | null): ContextUsage | null {
  if (!base && !snapshot) return null;
  if (!base) {
    return {
      used: snapshot!.estimate,
      window: snapshot!.window,
      ratio: snapshot!.window ? snapshot!.estimate / snapshot!.window : null,
      estimated: true,
      breakdown: snapshot!.breakdown,
    };
  }
  const window = base.window ?? snapshot?.window ?? null;
  return {
    ...base,
    window,
    ratio: base.ratio ?? (window ? base.used / window : null),
    breakdown: snapshot?.breakdown ?? base.breakdown,
  };
}

function readBreakdown(value: unknown): ContextBreakdown | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const record = value as Record<string, unknown>;
  if (!BREAKDOWN_PARTS.every(part => typeof record[part.key] === 'number')) return undefined;
  return Object.fromEntries(BREAKDOWN_PARTS.map(part => [part.key, record[part.key] as number])) as unknown as ContextBreakdown;
}

function trimZero(text: string): string {
  return text.replace(/\.0$/, '');
}

/** `~` means roughly, rounded to one decimal of k: 2940 -> `~2.9k`, 20 -> `~20`. */
function approxTokens(value: number): string {
  if (value < 1000) return `~${Math.round(value)}`;
  if (value < 1_000_000) return `~${trimZero((value / 1000).toFixed(1))}k`;
  return `~${trimZero((value / 1_000_000).toFixed(1))}M`;
}

function compactTokens(value: number): string {
  if (value >= 1_000_000) return `${trimZero((value / 1_000_000).toFixed(1))}M`;
  if (value >= 1000) return `${trimZero((value / 1000).toFixed(1))}k`;
  return String(Math.round(value));
}

function sharePercent(part: number, total: number | null): string {
  if (total === null || total <= 0) return '—';
  const percent = (part / total) * 100;
  if (percent <= 0) return '0%';
  if (percent < 0.1) return '<0.1%';
  return `${trimZero(percent.toFixed(1))}%`;
}

function ContextUsage({ usage, sessionId, running, onError }: {
  usage: ContextUsage;
  sessionId: string | null;
  running: boolean;
  onError: (text: string) => void;
}) {
  const { client, openContextPanel } = useCore();
  const [open, setOpen] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const wrap = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      if (wrap.current && !wrap.current.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setOpen(false);
      }
    };
    document.addEventListener('pointerdown', onPointer);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', onPointer);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);

  const ratio = usage.ratio ?? (usage.window ? usage.used / usage.window : null);
  const level = ratio === null ? '' : ratio >= 0.95 ? ' danger' : ratio >= 0.8 ? ' warning' : '';
  const label = ratio === null
    ? `${compactTokens(usage.used)} tokens`
    : `上下文 ${ratio > 0 && ratio < 0.005 ? '<1' : Math.round(ratio * 100)}%`;
  const title = `${usage.estimated ? '估算' : '服务商报告'}：已用 ${usage.used.toLocaleString()} tokens`
    + (usage.window ? `，窗口 ${usage.window.toLocaleString()}` : '，窗口未知');
  const usedText = ratio === null
    ? '已用'
    : `${ratio > 0 && ratio < 0.01 ? (ratio * 100).toFixed(1) : Math.round(ratio * 100)}% 已用`;
  const breakdown = usage.breakdown;
  // The bar's track is the whole window; without a known window it is the sum of the parts.
  const partSum = breakdown ? BREAKDOWN_PARTS.reduce((sum, part) => sum + breakdown[part.key], 0) : 0;
  const barBase = usage.window && usage.window > 0 ? usage.window : partSum || 1;

  const compactContext = async () => {
    if (!sessionId || running || compacting) return;
    setCompacting(true);
    const prompt = '请现在整理并压缩当前会话的上下文：用 write 或 edit 工具改写系统提示里给出的上下文文件，把过时的历史、重复的输出和不再需要的工具结果压缩成一段简短的事实摘要，保留最新的请求、已确认的决定、路径、进展和下一步；保持工具调用与结果成对。完成后简要说明整理结果。';
    try {
      await client.sendMessage(sessionId, prompt);
      setOpen(false);
      setCompacting(false);
    } catch (reason) {
      setCompacting(false);
      onError(message(reason));
    }
  };

  return <span className="context-usage-wrap" ref={wrap}>
    <button type="button" className={`context-usage${level}`} title={title} aria-expanded={open} onClick={() => setOpen(value => !value)}>
      {label}
    </button>
    {open && <div className="context-popover" role="dialog" aria-label="上下文统计">
      <div className="context-popover-head">
        <span>上下文</span>
        <button type="button" className="btn-icon small" aria-label="收起上下文统计" title="收起" onClick={() => setOpen(false)}><ChevronDown size={15}/></button>
      </div>
      <div className="context-popover-summary">
        <strong>{usedText}</strong>
        <span>{compactTokens(usage.used)}{usage.window ? ` / ${compactTokens(usage.window)}` : ''}</span>
      </div>
      {breakdown ? <>
        <div className="context-bar" aria-hidden="true">
          {BREAKDOWN_PARTS.map(part => {
            const value = breakdown[part.key];
            return value > 0 ? <span key={part.key} style={{ width: `${(value / barBase) * 100}%`, background: part.color }}/> : null;
          })}
        </div>
        <div className="context-legend">
          {BREAKDOWN_PARTS.map(part => <div className="context-legend-row" key={part.key}>
            <i style={{ background: part.color }}/>
            <span>{part.label}</span>
            <span className="context-legend-nums"><span>{approxTokens(breakdown[part.key])}</span><span>{sharePercent(breakdown[part.key], usage.window)}</span></span>
          </div>)}
        </div>
      </> : <p className="context-popover-empty">分类明细暂不可用</p>}
      <div className="context-popover-actions">
        <button type="button" disabled={!sessionId || running || compacting} onClick={() => void compactContext()}>{running ? '运行中…' : compacting ? '已发送…' : '压缩上下文'}</button>
        <button type="button" onClick={() => { setOpen(false); openContextPanel(); }}>查看详情</button>
      </div>
    </div>}
  </span>;
}

type TurnToken = { kind: 'block'; block: LiveBlock } | { kind: 'item'; item: ContextItem; key: string };

function savedTurnParts(turnItems: Array<{ item: ContextItem; gi: number }>): { blocks: LiveBlock[]; tokens: TurnToken[]; tokenBlockIndex: (number | null)[] } {
  const results = new Map<string, ContextItem>();
  const callIds = new Set<string>();
  for (const { item } of turnItems) {
    if (item.role === 'tool' && item.tool_call_id) results.set(item.tool_call_id, item);
    for (const call of item.tool_calls ?? []) callIds.add(call.id);
  }
  const blocks: LiveBlock[] = [];
  const tokens: TurnToken[] = [];
  const tokenBlockIndex: (number | null)[] = [];
  const pushBlock = (block: LiveBlock) => {
    tokenBlockIndex.push(blocks.length);
    blocks.push(block);
    tokens.push({ kind: 'block', block });
  };
  turnItems.forEach(({ item, gi }) => {
    if (item.role === 'assistant') {
      const reasoning = typeof item.reasoning === 'string' ? item.reasoning : '';
      if (reasoning) pushBlock({ kind: 'reasoning', text: reasoning });
      if (item.content) pushBlock({ kind: 'text', text: item.content });
      (item.tool_calls ?? []).forEach(call => {
        const found = results.get(call.id);
        pushBlock({
          kind: 'tool',
          call,
          output: '',
          result: found ? { content: found.content, is_error: Boolean(found.is_error), context_reason: typeof found.context_reason === 'string' ? found.context_reason : undefined } : null,
        });
      });
      return;
    }
    if (item.role === 'tool' && item.tool_call_id && callIds.has(item.tool_call_id)) return;
    // Context notes and injections keep their original slot between the rounds' blocks.
    tokenBlockIndex.push(null);
    tokens.push({ kind: 'item', item, key: `item-${gi}` });
  });
  return { blocks, tokens, tokenBlockIndex };
}

function blocksAlign(saved: LiveBlock, live: LiveBlock): boolean {
  if (saved.kind !== live.kind) return false;
  if (saved.kind === 'tool' && live.kind === 'tool') return saved.call.id === live.call.id;
  if ((saved.kind === 'text' || saved.kind === 'reasoning') && (live.kind === 'text' || live.kind === 'reasoning')) {
    return saved.text === live.text || saved.text.startsWith(live.text) || live.text.startsWith(saved.text);
  }
  return false;
}

function combineAligned(saved: LiveBlock, live: LiveBlock): LiveBlock {
  if (saved.kind === 'tool' && live.kind === 'tool') {
    const reason = live.result?.context_reason ?? saved.result?.context_reason;
    const result = live.result
      ? (reason !== undefined && reason !== live.result.context_reason ? { ...live.result, context_reason: reason } : live.result)
      : saved.result;
    return { kind: 'tool', call: live.call, output: live.output || saved.output, result };
  }
  if ((saved.kind === 'text' || saved.kind === 'reasoning') && (live.kind === 'text' || live.kind === 'reasoning')) {
    const text = live.text.length >= saved.text.length ? live.text : saved.text;
    return { kind: live.kind, text } as LiveBlock;
  }
  return live;
}

/** LCS pairs (savedIndex, liveIndex) of blocks common to both lists, in order. */
function alignBlockPairs(saved: LiveBlock[], live: LiveBlock[]): Array<[number, number]> {
  const n = saved.length, m = live.length;
  const width = m + 1;
  const dp = new Int32Array((n + 1) * width);
  for (let i = n - 1; i >= 0; i -= 1) {
    for (let j = m - 1; j >= 0; j -= 1) {
      dp[i * width + j] = blocksAlign(saved[i], live[j])
        ? dp[(i + 1) * width + (j + 1)] + 1
        : Math.max(dp[(i + 1) * width + j], dp[i * width + (j + 1)]);
    }
  }
  const pairs: Array<[number, number]> = [];
  let i = 0, j = 0;
  while (i < n && j < m) {
    if (blocksAlign(saved[i], live[j]) && dp[i * width + j] === dp[(i + 1) * width + (j + 1)] + 1) {
      pairs.push([i, j]);
      i += 1;
      j += 1;
    } else if (dp[(i + 1) * width + j] >= dp[i * width + (j + 1)]) {
      i += 1;
    } else {
      j += 1;
    }
  }
  return pairs;
}

/**
 * One ordered list of blocks and notes for a running turn. Saved context items (including harness
 * notes in place between rounds) stay in order; live-only blocks are inserted via LCS alignment so
 * neither source hides or duplicates the other, and notes never bunch at the end.
 */
function buildTurnTokens(turnItems: Array<{ item: ContextItem; gi: number }>, live: LiveBlock[]): TurnToken[] {
  const { blocks: saved, tokens, tokenBlockIndex } = savedTurnParts(turnItems);
  const pairs = new Map<number, number>();
  for (const [si, li] of alignBlockPairs(saved, live)) pairs.set(si, li);
  const out: TurnToken[] = [];
  let cursor = 0;
  const pushLiveBlock = (block: LiveBlock) => {
    out.push({ kind: 'block', block });
  };
  for (let ti = 0; ti < tokens.length; ti += 1) {
    const bi = tokenBlockIndex[ti];
    if (bi !== null && pairs.has(bi)) {
      const li = pairs.get(bi)!;
      while (cursor < li) {
        pushLiveBlock(live[cursor]);
        cursor += 1;
      }
      pushLiveBlock(combineAligned(saved[bi], live[li]));
      cursor = li + 1;
    } else {
      const token = tokens[ti];
      if (token.kind === 'item') out.push(token);
      else pushLiveBlock(bi !== null ? saved[bi] : token.block);
    }
  }
  while (cursor < live.length) {
    pushLiveBlock(live[cursor]);
    cursor += 1;
  }
  return out;
}

/** Context items (with their global item index) after one user message, before the next one. */
function turnItemEntries(items: ContextItem[], turnIndex: number): Array<{ item: ContextItem; gi: number }> {
  let turn = -1;
  let start = -1;
  let end = items.length;
  for (let index = 0; index < items.length; index += 1) {
    if (!isUserMessage(items[index])) continue;
    turn += 1;
    if (turn === turnIndex) start = index + 1;
    else if (turn === turnIndex + 1 && start >= 0) { end = index; break; }
  }
  if (start < 0) return [];
  const entries: Array<{ item: ContextItem; gi: number }> = [];
  for (let gi = start; gi < end; gi += 1) entries.push({ item: items[gi], gi });
  return entries;
}

const MemoItemRenderer = memo(function MemoItemRenderer({ renderer, view, host }: {
  renderer?: ItemRenderer;
  view: ItemView;
  host: PluginHostApi;
}) {
  return renderer ? <>{renderer.render(view, host)}</> : <div className="message-note">{view.item.role}</div>;
}, (prev, next) => (
  prev.renderer === next.renderer
  && prev.host === next.host
  && sameItemView(prev.view, next.view)
));

function sameItemView(a: ItemView, b: ItemView): boolean {
  if (a.sessionId !== b.sessionId || a.live !== b.live || a.output !== b.output
    || a.reasoning !== b.reasoning || a.turnMs !== b.turnMs) return false;
  if (a.item !== b.item && !sameContextItem(a.item, b.item)) return false;
  if (a.call !== b.call && !(a.call && b.call && a.call.id === b.call.id && a.call.name === b.call.name
    && JSON.stringify(a.call.arguments) === JSON.stringify(b.call.arguments))) return false;
  if (a.call || b.call) {
    const ra = a.call ? a.resultOf(a.call.id) : undefined;
    const rb = b.call ? b.resultOf(b.call.id) : undefined;
    if (ra !== rb && !(ra && rb && sameContextItem(ra, rb))) return false;
  }
  return true;
}

function sameContextItem(a: ContextItem, b: ContextItem): boolean {
  if (a === b) return true;
  if (a.role !== b.role || a.content !== b.content) return false;
  const keysA = Object.keys(a);
  const keysB = Object.keys(b);
  if (keysA.length !== keysB.length) return false;
  const ra = a as Record<string, unknown>;
  const rb = b as Record<string, unknown>;
  for (const key of keysA) {
    if (!(key in rb)) return false;
    const va = ra[key], vb = rb[key];
    if (va === vb) continue;
    if (typeof va === 'object' || typeof vb === 'object') {
      if (va === null || vb === null || JSON.stringify(va) !== JSON.stringify(vb)) return false;
    } else {
      return false;
    }
  }
  return true;
}

/** Reuse previous item objects when unchanged; return `prev` itself when nothing changed at all. */
function preserveItemRefs(prev: ContextItem[], next: ContextItem[]): ContextItem[] {
  if (!prev.length) return next;
  const merged = next.map((item, index) => prev[index] && sameContextItem(prev[index], item) ? prev[index] : item);
  if (merged.length === prev.length && merged.every((item, index) => item === prev[index])) return prev;
  return merged;
}

function sameJournal(prev: JournalEntry[], next: JournalEntry[]): boolean {
  if (prev === next) return true;
  if (prev.length !== next.length) return false;
  if (!prev.length) return true;
  return JSON.stringify(prev[prev.length - 1]) === JSON.stringify(next[next.length - 1]);
}

function sameBreakdown(a?: ContextBreakdown, b?: ContextBreakdown): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return BREAKDOWN_PARTS.every(part => a[part.key] === b[part.key]);
}

function sameUsage(prev: ContextUsage | null, next: ContextUsage | null): boolean {
  if (prev === next) return true;
  if (!prev || !next) return false;
  return prev.used === next.used && prev.window === next.window && prev.ratio === next.ratio
    && prev.estimated === next.estimated && sameBreakdown(prev.breakdown, next.breakdown);
}

function isUserMessage(item: ContextItem): boolean {
  return item.role === 'user' && !item.name && !item.content.startsWith('[harness]');
}

function countUserMessages(items: ContextItem[]): number {
  return items.filter(isUserMessage).length;
}

/** When the last turn started, in ms; `null` when the journal has no turn. */
function lastUserAt(journal: JournalEntry[]): number | null {
  for (let index = journal.length - 1; index >= 0; index -= 1) {
    const entry = journal[index];
    if (entry.kind === 'user' && typeof entry.at_ms === 'number') {
      return typeof entry.started_at_ms === 'number' ? entry.started_at_ms : entry.at_ms;
    }
  }
  return null;
}

interface JournalTurn {
  startMs: number;
  text: string;
  duration: number | null;
}

/** Journal turns paired with the user entry that started them; orphan finishes and unfinished turns keep null. */
function readJournalTurns(journal: JournalEntry[]): JournalTurn[] {
  const turns: JournalTurn[] = [];
  let open: number | null = null;
  for (const entry of journal) {
    if (entry.kind === 'user' && typeof entry.at_ms === 'number') {
      turns.push({
        startMs: typeof entry.started_at_ms === 'number' ? entry.started_at_ms : entry.at_ms,
        text: typeof entry.text === 'string' ? entry.text : '',
        duration: null,
      });
      open = turns.length - 1;
      continue;
    }
    if (entry.kind !== 'turn_finished') continue;
    let target = open;
    if (typeof entry.started_at_ms === 'number') {
      target = null;
      for (let index = turns.length - 1; index >= 0; index -= 1) {
        if (turns[index].duration === null && turns[index].startMs === entry.started_at_ms) {
          target = index;
          break;
        }
      }
    }
    if (target === null) continue;
    turns[target].duration = typeof entry.duration_ms === 'number' ? entry.duration_ms : null;
    if (target === open) open = null;
  }
  return turns;
}

/**
 * Duration of each user message in the context, in context order. Compaction and edits remove old
 * user messages from the context file, so align surviving user texts to journal user texts (LCS).
 */
function alignedTurnDurations(items: ContextItem[], journal: JournalEntry[]): (number | null)[] {
  const texts = items.filter(isUserMessage).map(item => item.content);
  const turns = readJournalTurns(journal);
  const n = texts.length;
  const m = turns.length;
  if (!n) return [];
  if (n * m > 250_000) {
    const result: (number | null)[] = [];
    let cursor = 0;
    for (let i = 0; i < n; i += 1) {
      let found = -1;
      for (let j = cursor; j < m && j < cursor + 64; j += 1) {
        if (turns[j].text === texts[i]) { found = j; break; }
      }
      result.push(found >= 0 ? turns[found].duration : null);
      if (found >= 0) cursor = found + 1;
    }
    return result;
  }
  const dp: Uint32Array[] = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i -= 1) {
    for (let j = m - 1; j >= 0; j -= 1) {
      dp[i][j] = texts[i] === turns[j].text
        ? dp[i + 1][j + 1] + 1
        : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const result: (number | null)[] = [];
  let i = 0, j = 0;
  while (i < n) {
    if (j < m && texts[i] === turns[j].text && dp[i][j] === dp[i + 1][j + 1] + 1) {
      result.push(turns[j].duration);
      i += 1;
      j += 1;
    } else if (j < m && dp[i][j + 1] >= dp[i + 1][j]) {
      j += 1;
    } else {
      result.push(null);
      i += 1;
    }
  }
  return result;
}

function appendText(blocks: LiveBlock[], kind: 'text' | 'reasoning', text: string): LiveBlock[] {
  const last = blocks[blocks.length - 1];
  if (last?.kind === kind) return [...blocks.slice(0, -1), { kind, text: last.text + text }];
  return [...blocks, { kind, text }];
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
