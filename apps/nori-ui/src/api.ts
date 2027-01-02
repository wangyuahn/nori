import type {
  AgentApi, AgentEvent, AttachedFile, ContextFile, ContextItem, ContextUsageSnapshot, Installed, InstallReport, JournalEntry, PackageApi,
  PluginInfo, PromptSection, Registry, SearchHit, Session, ModelSelection, SkillInfo,
} from './plugin-api';

export interface ModelOption {
  id: string;
  label: string;
  context?: number;
  efforts?: string[];
  modalities?: { input: string[] | null; output: string[] | null };
  modality_sources?: { input: 'auto'|'manual'|'unknown'; output: 'auto'|'manual'|'unknown' };
}
export type ModalitySet={input:string[]|null;output:string[]|null};

export interface BackgroundTaskInfo {
  id: string;
  session_id: string;
  workspace: string;
  label?: string | null;
  command: string;
  pid: number;
  status: 'running' | 'exited';
  exit_code?: number | null;
  started_ms: number;
  ended_ms?: number | null;
  output_path: string;
  log_bytes: number;
}

export type BackgroundStreamEvent =
  | { type: 'output'; offset: number; text: string }
  | { type: 'status'; status: 'running' | 'exited'; exit_code?: number | null };

export interface RuntimeSettings extends ModelSelection {
  profile_models: Record<string, ModelSelection>;
  disabled_tools: string[];
  profile_choices: Record<string, string>;
}
export interface Runtime {
  settings: RuntimeSettings;
  profiles: Record<string, { label: string; color?: string; default: boolean; choices: string[]; independent_model?: boolean }>;
  providers: string[];
  default_model: string | null;
  tools: string[];
}

/** What a directory holds, as the activity chooser browses it. */
export interface DirectoryListing {
  path: string;
  parent: string | null;
  entries: { name: string; path: string }[];
}

export interface Health {
  ok: boolean;
  model: string | null;
  workspace: string;
  root: string;
}

/** A failed call. `kind` is what the server said the failure was (`not_found`, `conflict`,
 * `bad_request`, `internal`) or `offline` when it could not be reached. */
export class ApiError extends Error {
  constructor(readonly kind: string, message: string, readonly status: number) {
    super(message);
    this.name = 'ApiError';
  }
}

/** Talks to the Nori server. Every method throws with the server's message when a call fails. */
export class BridgeClient implements AgentApi, PackageApi {
  readonly #listeners = new Set<(event: AgentEvent) => void>();
  readonly #streams = new Map<string, { source: EventSource; refs: number }>();
  readonly #pluginListeners = new Set<() => void>();
  #pluginStream: EventSource | null = null;

  constructor(private readonly base = '') {}

  async #call<T>(path: string, init?: RequestInit, timeoutMs?: number): Promise<T> {
    const controller = timeoutMs === undefined ? null : new AbortController();
    let timedOut = false;
    const timer = controller
      ? setTimeout(() => { timedOut = true; controller.abort(); }, timeoutMs)
      : null;
    const method = init?.method ?? 'GET';
    const url = `${this.base}${path}`;
    let response: Response;
    try {
      response = await fetch(url, {
        ...init,
        signal: controller?.signal ?? init?.signal,
        headers: { 'Content-Type': 'application/json', ...init?.headers },
      });
    } catch (error) {
      if (timedOut) {
        throw new ApiError(
          'timeout',
          `请求超时（超过 ${Math.round((timeoutMs ?? 0) / 1000)} 秒未响应）：${method} ${path}\n\n── 详细信息 ──\n请求地址: ${url}\n超时阈值: ${timeoutMs} ms\n说明: 后端在阈值内没有返回响应（插件安装、重载或外部包解析可能仍在后台进行）。请稍后查看状态或重试。`,
          0,
        );
      }
      if (init?.signal?.aborted) throw error;
      const reason = error instanceof Error ? `${error.name}: ${error.message}` : String(error);
      throw new ApiError(
        'offline',
        `无法连接到 Nori 服务：${method} ${path} 连接失败\n\n── 详细信息 ──\n请求地址: ${url}\n原始网络错误: ${reason}\n排查提示: 后端进程未启动、正在重启或已退出时会这样；若刚刚重启桌面端，稍等几秒会自动重连。`,
        0,
      );
    } finally {
      if (timer !== null) clearTimeout(timer);
    }
    const text = await response.text().catch((error) => `（读取响应体失败: ${String(error)}）`);
    if (!response.ok) {
      let parsed: { error?: string; kind?: string } | null = null;
      try {
        const value = JSON.parse(text);
        if (value && typeof value === 'object') parsed = value as { error?: string; kind?: string };
      } catch { /* non-JSON body: keep raw text below */ }
      if (parsed && typeof parsed.error === 'string' && parsed.error.trim()) {
        throw new ApiError(parsed.kind ?? 'error', parsed.error, response.status);
      }
      const firstLine = text.trim().split('\n')[0]?.slice(0, 200) || response.statusText || '无响应体';
      const contentType = response.headers.get('content-type') || '未知';
      throw new ApiError(
        'error',
        `HTTP ${response.status} ${response.statusText}（${method} ${path}）：${firstLine}\n\n── 详细信息 ──\n请求接口: ${url}\nHTTP 状态: ${response.status} ${response.statusText}\nContent-Type: ${contentType}\n响应原文（最多保留前 32000 字符，原长 ${text.length}）:\n${text.slice(0, 32000) || '（空响应体）'}`,
        response.status,
      );
    }
    if (response.status === 204 || !text.trim()) return undefined as T;
    try {
      return JSON.parse(text) as T;
    } catch (error) {
      throw new ApiError(
        'bad_response',
        `服务返回了无法解析的 JSON（HTTP 200 ${method} ${path}）\n\n── 详细信息 ──\n解析错误: ${error instanceof Error ? error.message : String(error)}\nContent-Type: ${response.headers.get('content-type') || '未知'}\n响应原文（前 16000 字符）:\n${text.slice(0, 16000)}`,
        response.status,
      );
    }
  }

  health(): Promise<Health> {
    return this.#call('/api/health');
  }

  runtime(): Promise<Runtime> { return this.#call('/api/settings'); }
  /** The directories inside `path`; the server's workspace when no path is given. */
  listDirectories(path?: string): Promise<DirectoryListing> {
    return this.#call(`/api/directories${path ? `?path=${encodeURIComponent(path)}` : ''}`);
  }
  models(): Promise<string[]> { return this.#call('/api/models'); }
  catalog(id: string): Promise<ModelOption[]> {
    return this.#call(`/api/providers/${encodeURIComponent(id)}`, {method:'POST', body:JSON.stringify({op:'catalog'})});
  }
  updateSettings(patch: Partial<RuntimeSettings>): Promise<RuntimeSettings> {
    return this.#call('/api/settings', {method:'PATCH', body:JSON.stringify(patch)});
  }

  listSessions(): Promise<Session[]> {
    return this.#call('/api/sessions');
  }

  getSession(sessionId: string): Promise<Session> {
    return this.#call(`/api/sessions/${sessionId}`);
  }

  createSession(options: { title?: string; workspace?: string; profile?: string; model_override?: ModelSelection; group?: string; skills?: string[] } = {}): Promise<Session> {
    return this.#call('/api/sessions', { method: 'POST', body: JSON.stringify(options) });
  }

  setSessionModel(id: string, selection: ModelSelection | null): Promise<Session> {
    return this.#call(`/api/sessions/${id}/model`, {method:'PUT',body:JSON.stringify(selection)});
  }

  renameSession(sessionId: string, title: string): Promise<Session> {
    return this.#call(`/api/sessions/${sessionId}`, { method: 'PATCH', body: JSON.stringify({ title }) });
  }

  updateSummary(sessionId: string, summary: string, previous?: string): Promise<Session> {
    return this.#call(`/api/sessions/${sessionId}`, {
      method: 'PATCH', body: JSON.stringify({ summary, previous_summary: previous }),
    });
  }

  updateWorkspace(sessionId: string, workspace: string): Promise<Session> {
    return this.#call(`/api/sessions/${sessionId}`, {
      method: 'PATCH', body: JSON.stringify({ workspace }),
    });
  }

  patchSession(id: string, patch: { title?: string; summary?: string; previous_summary?: string; workspace?: string; group?: string; archived?: boolean; skills?: string[] }): Promise<Session> {
    return this.#call(`/api/sessions/${id}`, { method: 'PATCH', body: JSON.stringify(patch) });
  }

  listSkills(): Promise<SkillInfo[]> {
    return this.#call('/api/skills');
  }

  getSkill(id: string): Promise<SkillInfo & { prompt: string }> {
    return this.#call(`/api/skills/${encodeURIComponent(id)}`);
  }

  async deleteSession(sessionId: string): Promise<void> {
    await this.#call(`/api/sessions/${sessionId}`, { method: 'DELETE' });
  }

  async sendMessage(sessionId: string, text: string, attachments:AttachedFile[]=[]): Promise<void> {
    await this.#call(`/api/sessions/${sessionId}/messages`, {
      method: 'POST',
      body: JSON.stringify({ text, attachments }),
    });
  }

  async uploadAttachment(sessionId:string,file:File):Promise<AttachedFile>{
    const data=await new Promise<string>((resolve,reject)=>{const reader=new FileReader();reader.onerror=()=>reject(new Error('读取附件失败'));reader.onload=()=>resolve(String(reader.result));reader.readAsDataURL(file);});
    return this.#call(`/api/sessions/${sessionId}/attachments`,{method:'POST',body:JSON.stringify({name:file.name,mime_type:file.type,data})});
  }

  async sendMessageWithAttachments(sessionId:string,text:string,attachments:AttachedFile[]):Promise<void>{
    return this.sendMessage(sessionId,text,attachments);
  }
  attachmentUrl(sessionId:string,id:string):string{return `/api/sessions/${sessionId}/attachments/${encodeURIComponent(id)}`;}

  async cancelTurn(sessionId: string): Promise<void> {
    await this.#call(`/api/sessions/${sessionId}/cancel`, { method: 'POST' });
  }

  readContext(sessionId: string): Promise<ContextFile> {
    return this.#call(`/api/sessions/${sessionId}/context`);
  }
  readContextUsage(sessionId: string): Promise<ContextUsageSnapshot> {
    return this.#call(`/api/sessions/${sessionId}/context/usage`);
  }

  readJournal(sessionId: string): Promise<JournalEntry[]> {
    return this.#call(`/api/sessions/${sessionId}/journal`);
  }

  async writeContext(sessionId: string, items: ContextItem[]): Promise<void> {
    await this.#call(`/api/sessions/${sessionId}/context`, { method: 'PUT', body: JSON.stringify({ items }) });
  }

  async insertContext(sessionId: string, source: string, items: ContextItem[]): Promise<void> {
    await this.#call(`/api/sessions/${sessionId}/context/insert`, {
      method: 'POST',
      body: JSON.stringify({ source, items }),
    });
  }

  listPrompts(): Promise<PromptSection[]> {
    return this.#call('/api/prompts');
  }

  subscribe(listener: (event: AgentEvent) => void): () => void {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }

  listBackground(): Promise<BackgroundTaskInfo[]> {
    return this.#call('/api/background');
  }

  getBackground(taskId: string): Promise<{ info: BackgroundTaskInfo; output: string; truncated: boolean }> {
    return this.#call(`/api/background/${encodeURIComponent(taskId)}`);
  }

  async cancelBackground(taskId: string): Promise<void> {
    await this.#call(`/api/background/${encodeURIComponent(taskId)}/cancel`, { method: 'POST', body: '{}' });
  }

  openBackgroundEvents(taskId: string, onEvent: (event: BackgroundStreamEvent) => void): () => void {
    const source = new EventSource(`${this.base}/api/background/${encodeURIComponent(taskId)}/events`);
    source.onmessage = message => {
      try {
        onEvent(JSON.parse(message.data) as BackgroundStreamEvent);
      } catch { /* ignore malformed frame */ }
    };
    return () => source.close();
  }

  openEvents(sessionId: string): () => void {
    const existing = this.#streams.get(sessionId);
    if (existing) {
      existing.refs += 1;
    } else {
      const source = new EventSource(`${this.base}/api/sessions/${sessionId}/events`);
      const stream = { source, refs: 1, broken: false };
      source.onmessage = message => {
        const event = JSON.parse(message.data) as AgentEvent;
        for (const listener of this.#listeners) listener(event);
      };
      // The browser reconnects on its own. What happened while the stream was down is not replayed
      // here, so the listeners are told to reload from the context file once it is back.
      source.onerror = () => { stream.broken = true; };
      source.onopen = () => {
        if (!stream.broken) return;
        stream.broken = false;
        for (const listener of this.#listeners) listener({ type: 'stream_reset', session_id: sessionId });
      };
      this.#streams.set(sessionId, stream);
    }
    let open = true;
    return () => {
      if (!open) return;
      open = false;
      const stream = this.#streams.get(sessionId);
      if (!stream) return;
      stream.refs -= 1;
      if (stream.refs <= 0) {
        stream.source.close();
        this.#streams.delete(sessionId);
      }
    };
  }

  onChange(listener: () => void): () => void {
    this.#pluginListeners.add(listener);
    if (!this.#pluginStream) {
      this.#pluginStream = new EventSource(`${this.base}/api/events`);
      let broken = false;
      this.#pluginStream.onerror = () => { broken = true; };
      this.#pluginStream.onopen = () => {
        if (!broken) return;
        broken = false;
        for (const notify of this.#pluginListeners) notify();
      };
      this.#pluginStream.onmessage = () => {
        for (const notify of this.#pluginListeners) notify();
      };
    }
    return () => this.#pluginListeners.delete(listener);
  }

  list(): Promise<PluginInfo[]> {
    return this.#call('/api/plugins');
  }

  retryPlugins(): Promise<PluginInfo[]> {
    return this.#call('/api/plugins/retry', { method: 'POST', body: '{}' }, 45_000);
  }

  async setEnabled(pluginId: string, enabled: boolean): Promise<void> {
    await this.#call(`/api/plugins/${pluginId}/enable`, { method: 'POST', body: JSON.stringify({ enabled }) });
  }

  install(specs: string[]): Promise<InstallReport> {
    return this.#call('/api/plugins/install', { method: 'POST', body: JSON.stringify({ specs }) });
  }

  update(pluginIds: string[] = []): Promise<InstallReport> {
    return this.#call('/api/plugins/update', { method: 'POST', body: JSON.stringify({ ids: pluginIds }) });
  }

  remove(pluginId: string): Promise<{ removed: string[] }> {
    return this.#call(`/api/plugins/${pluginId}`, { method: 'DELETE' });
  }

  search(query: string): Promise<SearchHit[]> {
    return this.#call(`/api/plugins/search?q=${encodeURIComponent(query)}`);
  }

  registries(): Promise<Registry[]> {
    return this.#call('/api/plugins/registries');
  }

  addRegistry(name: string, url: string): Promise<Registry[]> {
    return this.#call('/api/plugins/registries', { method: 'POST', body: JSON.stringify({ name, url }) });
  }

  removeRegistry(name: string): Promise<Registry[]> {
    return this.#call(`/api/plugins/registries/${encodeURIComponent(name)}`, { method: 'DELETE' });
  }

  link(path: string): Promise<Installed> {
    return this.#call('/api/plugins/link', { method: 'POST', body: JSON.stringify({ path }) });
  }
}
