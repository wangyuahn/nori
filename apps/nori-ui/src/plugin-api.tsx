/**
 * What a UI plugin gets. A plugin is an ES module whose default export is a {@link NoriPlugin}; the
 * core imports it from the installed package and calls `activate(host)`.
 *
 * Everything the core does in the UI goes through one of these APIs, and each one can be added to or
 * replaced: routes, slots, a route's component, the whole shell, commands, the send pipeline, and the
 * storage a plugin keeps.
 */
import type * as React from 'react';
import type { CSSProperties, ComponentType, ReactNode } from 'react';

export type Role = 'system' | 'user' | 'assistant' | 'tool';
export type SessionStatus = 'idle' | 'running' | 'failed';

export interface ToolCall {
  id: string;
  name: string;
  arguments: unknown;
}

export interface ToolResult {
  context_reason?: string;
  content: string;
  is_error: boolean;
}

/** One entry of the context file. Unknown fields are kept as they are. */
export interface ContextItem {
  sender?: 'user' | 'manager';
  attachments?: { id:string; name:string; mime_type:string; modality:'image'|'audio'|'video'; size:number; path:string }[];
  role: Role;
  content: string;
  tool_calls?: ToolCall[];
  tool_call_id?: string;
  tool_name?: string;
  is_error?: boolean;
  [key: string]: unknown;
}
export type AttachedFile = NonNullable<ContextItem['attachments']>[number];

export interface ModelSelection {
  model: string | null;
  reasoning_effort: string | null;
}

export interface ModelOverride extends ModelSelection {
  modalities?: {input:string[]|null;output:string[]|null};
}

export interface Session {
  model_override?: ModelOverride;
  profile?: string;
  summary?: string;
  id: string;
  title: string;
  workspace: string;
  status: SessionStatus;
  last_error?: string;
  group?: string;
  archived?: boolean;
  skills?: string[];
  created_at_ms: number;
  updated_at_ms: number;
}

export interface SkillInfo {
  id: string;
  name: string;
  description: string;
  plugin_id: string | null;
  origin: 'plugin' | 'local';
  tools: string[];
  priority: number;
  default_enabled: boolean;
  prompt_chars: number;
  prompt?: string;
}

export interface ContextFile {
  path: string;
  raw: string | null;
  items: ContextItem[];
}

/** Estimated token counts of the six parts of a model request; their sum is the request estimate. */
export interface ContextBreakdown {
  system: number;
  tools: number;
  user: number;
  reminders: number;
  assistant: number;
  tool_results: number;
}

/** Live token estimate of a session's current context by category, computed without running a turn. */
export interface ContextUsageSnapshot {
  window: number | null;
  estimate: number;
  breakdown: ContextBreakdown;
}

export interface ContextEdit {
  reason?: string;
  when: string;
  items_before: number;
  items_after: number;
  kept_tail: number;
}

/** One line of the session's append-only journal. */
export interface JournalEntry {
  at_ms: number;
  kind: string;
  [key: string]: unknown;
}

/** What the agent is doing, as it happens. */
export type AgentEvent =
  | { type: 'turn_started'; session_id: string }
  | { type: 'text_delta'; session_id: string; text: string }
  | { type: 'reasoning_delta'; session_id: string; text: string }
  | { type: 'tool_started'; session_id: string; call: ToolCall }
  | { type: 'tool_output'; session_id: string; call_id: string; chunk: string }
  | { type: 'tool_finished'; session_id: string; call: ToolCall; result: ToolResult }
  | { type: 'context_inserted'; session_id: string; source: string; items: ContextItem[] }
  | { type: 'context_edited'; session_id: string; edit: ContextEdit }
  | { type: 'turn_finished'; session_id: string; outcome: 'completed' | 'cancelled' }
  | { type: 'turn_failed'; session_id: string; error: string }
  /** How full the model's context window is after a model call; `estimated` when the provider reported no usage. */
  | { type: 'context_usage'; session_id: string; used: number; output: number; window: number | null; ratio: number | null; estimated: boolean; breakdown?: ContextBreakdown }
  /** The server dropped events this client fell behind on. Reload from the context file. */
  | { type: 'stream_lagged'; session_id: string; missed: number }
  /** The event stream was reconnected after it broke. Reload from the context file. */
  | { type: 'stream_reset'; session_id: string };

export interface AgentRequest {
  sessionId: string;
  text: string;
}

export type AgentMiddleware = (
  request: AgentRequest,
  next: (request: AgentRequest) => Promise<void>,
) => Promise<void>;

export interface AgentApi {
  listSessions(): Promise<Session[]>;
  getSession(sessionId: string): Promise<Session>;
  /** With `profile`, returns the existing chat for that profile if one exists (never assume the returned session is new or disposable). */
  createSession(options?: { title?: string; workspace?: string; profile?: string; model_override?: ModelSelection; group?: string; skills?: string[] }): Promise<Session>;
  setSessionModel(id: string, selection: ModelSelection | null): Promise<Session>;
  renameSession(sessionId: string, title: string): Promise<Session>;
  updateSummary(sessionId: string, summary: string, previous?: string): Promise<Session>;
  updateWorkspace(sessionId: string, workspace: string): Promise<Session>;
  patchSession(id: string, patch: { title?: string; summary?: string; previous_summary?: string; workspace?: string; group?: string; archived?: boolean; skills?: string[] }): Promise<Session>;
  listSkills(): Promise<SkillInfo[]>;
  getSkill?(id: string): Promise<SkillInfo & { prompt: string }>;
  /** Removes the session and everything it holds. Fails while a turn is running in it. */
  deleteSession(sessionId: string): Promise<void>;
  /** Start a turn. Events arrive through `subscribe`. */
  sendMessage(sessionId: string, text: string, attachments?: ContextItem['attachments']): Promise<void>;
  uploadAttachment(sessionId:string,file:File):Promise<AttachedFile>;
  attachmentUrl(sessionId:string,id:string):string;
  cancelTurn(sessionId: string): Promise<void>;
  readContext(sessionId: string): Promise<ContextFile>;
  /** Estimated context usage and category breakdown from the session's current context, prompt and tools. */
  readContextUsage(sessionId: string): Promise<ContextUsageSnapshot>;
  /** Everything that happened in the session, including what was later edited out of the context. */
  readJournal(sessionId: string): Promise<JournalEntry[]>;
  /** Replace the context file. The next turn sends this version. */
  writeContext(sessionId: string, items: ContextItem[]): Promise<void>;
  /** Insert items into the context through the same path the `context_insert` tool takes. Fails while a turn is running. */
  insertContext(sessionId: string, source: string, items: ContextItem[]): Promise<void>;
  /** The named pieces the system prompt is made of, lowest priority first. */
  listPrompts(): Promise<PromptSection[]>;
  /** Receive the events of every session stream that is open. */
  subscribe(listener: (event: AgentEvent) => void): () => void;
  /** Start receiving a session's events. Returns a function that stops it. */
  openEvents(sessionId: string): () => void;
}

export interface PluginInfo {
  id: string;
  name: string;
  version: string;
  description: string;
  enabled: boolean;
  running: boolean;
  has_process: boolean;
  ui: string | null;
  error: string | null;
  dependencies: Record<string, string>;
  /** How many named pieces of the system prompt the plugin contributes. */
  prompts: number;
  source: PackageSource;
}

export interface PromptSection {
  name: string;
  text: string;
  priority: number;
}

export type PackageSource =
  | { type: 'registry'; registry: string; archive: string }
  | { type: 'local'; path: string }
  | { type: 'link'; path: string };

export interface Installed {
  id: string;
  name: string;
  version: string;
  description: string;
  enabled: boolean;
  dependencies: Record<string, string>;
  source: PackageSource;
}

export interface SearchHit {
  id: string;
  description: string;
  latest: string;
  installed: string | null;
}

export interface Registry {
  name: string;
  url: string;
}

export interface InstallReport {
  installed: Installed[];
  removed: string[];
  unchanged: string[];
}

/** The package manager: the same operations the `nori pkg` command has. */
export interface PackageApi {
  list(): Promise<PluginInfo[]>;
  setEnabled(pluginId: string, enabled: boolean): Promise<void>;
  /** Each spec is `id`, `id@version`, a package directory or a `.tar.gz` archive. */
  install(specs: string[]): Promise<InstallReport>;
  update(pluginIds?: string[]): Promise<InstallReport>;
  /** Removes the package and the dependencies only it needed. */
  remove(pluginId: string): Promise<{ removed: string[] }>;
  search(query: string): Promise<SearchHit[]>;
  registries(): Promise<Registry[]>;
  addRegistry(name: string, url: string): Promise<Registry[]>;
  removeRegistry(name: string): Promise<Registry[]>;
  /** Use a directory as a package without copying it; edits to it are picked up as they happen. */
  link(path: string): Promise<Installed>;
  /** Called when packages are installed, removed, enabled, disabled or their files change. */
  onChange(listener: () => void): () => void;
}

/** Any component that draws an icon. The core uses `lucide-react`; a plugin may use its own. */
export type IconComponent = ComponentType<{ size?: number; className?: string; strokeWidth?: number }>;

export interface RouteProps {
  host: PluginHostApi;
  navigate: (routeId: string) => void;
  sessionId: string | null;
  onSessionChange: (session: Session) => void;
}

/** An item of the context as the conversation shows it. */
export interface ItemView {
  item: ContextItem;
  /** The session the item is in; `null` when none is open. */
  sessionId: string | null;
  /** The item is being produced right now; its text or output can still grow. */
  live: boolean;
  /** What a running tool has printed so far. */
  output: string;
  /** The result of one of the item's tool calls, when it has one. */
  resultOf(callId: string): ContextItem | undefined;
  /** The tool call with this id, when some item in the context made it. */
  callOf(callId: string): ToolCall | undefined;
  /** The reasoning text this view is about, when the item carries one. */
  reasoning?: string;
  /** The one tool call this view is about, when the item made several. */
  call?: ToolCall;
  /** How long the turn this item belongs to has taken, in ms; `null` when it is not known. */
  turnMs: number | null;
}

/** Draws the items of the context it accepts. The renderer with the highest priority whose `match` accepts an item draws it. */
export interface ItemRenderer {
  id: string;
  priority?: number;
  match(item: ContextItem, view: ItemView): boolean;
  render(view: ItemView, host: PluginHostApi): ReactNode;
  /** Lets the user change this renderer's color in the settings; the CSS variable is `--bubble-<id>`. */
  color?: { label: string; dark: string; light: string };
  /**
   * Where the item goes: `message` (the default) stands on its own, `work` is a row inside the
   * turn's one work group, `hidden` is not drawn (the item is drawn by another one).
   */
  placement?: 'message' | 'work' | 'hidden';
  /**
   * Required with `placement: 'work'`. The group's summary line counts the rows of each `kind`
   * with its `label`, e.g. `{ kind: 'tool', label: '次工具调用' }`.
   */
  work?: { kind: string; label: string };
}

/** The line that opens an agent turn: who is working and for how long. */
export interface TurnHeaderProps {
  agentLabel?: string;
  host: PluginHostApi;
  live: boolean;
  durationMs: number | null;
}

/** Drawn right after a turn's output in the message flow; `live` is true only while that turn is still running. */
export interface TurnFooterProps {
  host: PluginHostApi;
  sessionId: string | null;
  /** Zero-based index among the context's user messages. */
  turn: number;
  userText: string;
  live: boolean;
}

/** One step of a turn's work, as the work group counts it. */
export interface WorkRow {
  id: string;
  kind: string;
  label: string;
}

/** The one container that holds everything an agent did in a turn before its reply. */
export interface WorkGroupProps {
  host: PluginHostApi;
  /** Still actively producing this trailing work segment (no message bubble after it yet). */
  live: boolean;
  /** How long the turn has taken, in ms; `null` when it is not known. */
  durationMs: number | null;
  /** The steps in the order they happened. */
  rows: WorkRow[];
  /** The steps, drawn by their renderers. */
  children: ReactNode;
}

/** A color a plugin offers in the message color settings; applied as the CSS variable `--bubble-<id>`. */
export interface BubbleColor {
  id: string;
  label: string;
  dark: string;
  light: string;
}

export interface SlotProps {
  host: PluginHostApi;
  /** Currently open session, if the slot is rendered for one. */
  sessionId: string | null;
  activeRoute: string;
}

export interface PanelProps {
  host: PluginHostApi;
  sessionId: string | null;
}

export interface PanelContribution {
  id: string;
  label: string;
  icon: IconComponent;
  component: ComponentType<PanelProps>;
}

export interface UiApi {
  /** Add a view with its own entry in the navigation rail. */
  registerRoute(route: {
    id: string;
    label: string;
    icon: IconComponent;
    component: ComponentType<RouteProps>;
    order?: number;
  }): void;
  /** Add a component to a named place: `topbar`, `navigation`, `workspace`, `composer`, `aboveComposer`, `modelSettings`, `settings`. */
  registerSlot(slot: string, component: ComponentType<SlotProps>, options?: {
    order?: number;
    /** `replace` hides the other components in the slot. */
    placement?: 'append' | 'prepend' | 'replace';
  }): void;
  /** Register a panel that can open in the right sidebar, like the core's activity and context panels. */
  registerPanel(panel: PanelContribution): void;
  /** Open a right-sidebar panel by id (`activity`, `context`, or a registered panel id). */
  openPanel(id: string): void;
  /** Switch to an existing session in the main conversation view. */
  openSession(sessionId: string): void;
  /** Replace what a route shows. The highest priority wins; the core route stays when the plugin is disabled. */
  overrideRoute(routeId: string, component: ComponentType<RouteProps>, priority?: number): void;
  /** Add a way to draw context items, or replace a built-in one with a higher priority. */
  registerRenderer(renderer: ItemRenderer): void;
  /** The style that makes a `.capsule` use the color of the renderer with this id. */
  bubbleStyle(rendererId: string): CSSProperties;
  /** Offers a color in the settings without registering an item renderer; sets `--bubble-<id>`. */
  registerBubbleColor(color: BubbleColor): void;
  /** Replace the line that opens an agent turn. The highest priority wins. */
  registerTurnHeader(component: ComponentType<TurnHeaderProps>, priority?: number): void;
  /** Draw content after each agent turn in the conversation flow (e.g. that turn's file changes). */
  registerTurnFooter(component: ComponentType<TurnFooterProps>, priority?: number): void;
  /** Replace the container that holds a turn's work. The highest priority wins. */
  registerWorkGroup(component: ComponentType<WorkGroupProps>, priority?: number): void;
  /** Replace the frame around the workspace (top bar, rail, status bar). The highest priority wins. */
  setShell(
    component: ComponentType<{ children: ReactNode; activeRoute: string; navigate: (routeId: string) => void }>,
    priority?: number,
  ): void;
}

export interface CommandsApi {
  /** `shortcut` is `Mod+Key` style, e.g. `Mod+K`, `Mod+Shift+P`; `Mod` is Cmd on macOS and Ctrl elsewhere. */
  register(command: { id: string; label: string; shortcut?: string; run: () => void | Promise<void> }): void;
  run(commandId: string): Promise<boolean>;
}

export interface MiddlewareApi {
  /** Runs around every message the UI sends, lowest priority first. Call `next` to continue. */
  use(middleware: AgentMiddleware, priority?: number): () => void;
}

export interface StorageApi {
  get<T>(key: string, fallback: T): T;
  set<T>(key: string, value: T): void;
  remove(key: string): void;
}

export interface PluginHostApi {
  agent: AgentApi;
  packages: PackageApi;
  ui: UiApi;
  commands: CommandsApi;
  middleware: MiddlewareApi;
  /** Namespaced to the plugin. */
  storage: StorageApi;
  /** The core's React. A plugin must render with this instance (see docs/plugin-api.md). */
  react: typeof React;
}

export interface NoriPlugin {
  manifest: {
    id: string;
    name: string;
    version: string;
    description: string;
    /** Route to open when the app starts with this plugin enabled. */
    defaultRoute?: string;
  };
  /** May return a cleanup function; the core also removes everything the plugin registered. */
  activate(host: PluginHostApi): void | (() => void);
}
