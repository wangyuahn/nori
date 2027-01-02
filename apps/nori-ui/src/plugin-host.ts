import * as React from 'react';
import type { CSSProperties, ComponentType, ReactNode } from 'react';
import type { BridgeClient } from './api';
import type {
  AgentApi, AgentMiddleware, AgentRequest, BubbleColor, CommandsApi, IconComponent, ItemRenderer, ItemView, MiddlewareApi,
  NoriPlugin, PackageApi, PanelContribution, PluginHostApi, RouteProps, SlotProps, StorageApi, TurnFooterProps, TurnHeaderProps, UiApi, WorkGroupProps,
} from './plugin-api';

const RENDERER_ID = /^[a-z0-9][a-z0-9_-]{0,63}$/;

export interface HostRoute {
  id: string;
  label: string;
  icon: IconComponent;
  component: ComponentType<RouteProps>;
  order: number;
  pluginId: string;
}

export interface SlotEntry {
  id: string;
  pluginId: string;
  component: ComponentType<SlotProps>;
  order: number;
  placement: 'append' | 'prepend' | 'replace';
}

interface Override {
  pluginId: string;
  component: ComponentType<RouteProps>;
  priority: number;
}

type TurnHeaderComponent = ComponentType<TurnHeaderProps>;
type TurnFooterComponent = ComponentType<TurnFooterProps>;
type WorkGroupComponent = ComponentType<WorkGroupProps>;

export type ShellComponent = ComponentType<{
  children: ReactNode;
  activeRoute: string;
  navigate: (routeId: string) => void;
}>;

/**
 * Holds what every plugin has registered and gives each plugin an API scoped to itself. Disabling a
 * plugin removes everything it registered, so the core's own routes and shell are back in place.
 */
export class PluginHost {
  readonly agent: AgentApi;
  readonly packages: PackageApi;
  readonly #coreRoutes: HostRoute[] = [];
  readonly #routes: HostRoute[] = [];
  readonly #slots = new Map<string, SlotEntry[]>();
  readonly #overrides = new Map<string, Override[]>();
  readonly #renderers: { renderer: ItemRenderer; pluginId: string }[] = [];
  readonly #bubbleColors: { color: BubbleColor; pluginId: string }[] = [];
  readonly #panels = new Map<string, PanelContribution & { pluginId: string }>();
  #panelOpener?: ((id: string) => void) | null;
  #sessionOpener?: ((id: string) => void) | null;
  readonly #coreRenderers: ItemRenderer[] = [];
  readonly #commands = new Map<string, { run: () => void | Promise<void>; pluginId: string; unbind?: () => void }>();
  readonly #middlewares: { run: AgentMiddleware; priority: number; pluginId: string }[] = [];
  readonly #cleanups = new Map<string, (() => void)[]>();
  readonly #plugins = new Map<string, NoriPlugin>();
  readonly #listeners = new Set<() => void>();
  #shell?: { component: ShellComponent; priority: number; pluginId: string };
  #turnHeader?: { component: TurnHeaderComponent; priority: number; pluginId: string };
  #turnFooter?: { component: TurnFooterComponent; priority: number; pluginId: string };
  #workGroup?: { component: WorkGroupComponent; priority: number; pluginId: string };
  #coreTurnHeader?: TurnHeaderComponent;
  #coreWorkGroup?: WorkGroupComponent;
  #defaultRoute?: string;
  #revision = 0;

  constructor(private readonly client: BridgeClient) {
    this.agent = {
      listSessions: () => client.listSessions(),
      getSession: id => client.getSession(id),
      createSession: options => client.createSession(options),
      setSessionModel: (id, selection) => client.setSessionModel(id, selection),
      renameSession: (id, title) => client.renameSession(id, title),
      updateSummary: (id, summary, previous) => client.updateSummary(id, summary, previous),
      updateWorkspace: (id, workspace) => client.updateWorkspace(id, workspace),
      patchSession: (id, patch) => client.patchSession(id, patch),
      listSkills: () => client.listSkills(),
      getSkill: id => client.getSkill(id),
      deleteSession: id => client.deleteSession(id),
      sendMessage: (sessionId, text, attachments) => attachments?.length ? client.sendMessage(sessionId,text,attachments) : this.#send({ sessionId, text }),
      uploadAttachment:(id,file)=>client.uploadAttachment(id,file),
      attachmentUrl:(id,file)=>client.attachmentUrl(id,file),
      cancelTurn: id => client.cancelTurn(id),
      readContext: id => client.readContext(id),
      readContextUsage: id => client.readContextUsage(id),
      readJournal: id => client.readJournal(id),
      writeContext: (id, items) => client.writeContext(id, items),
      insertContext: (id, source, items) => client.insertContext(id, source, items),
      listPrompts: () => client.listPrompts(),
      subscribe: listener => client.subscribe(listener),
      openEvents: id => client.openEvents(id),
    };
    this.packages = {
      list: () => client.list(),
      setEnabled: (id, enabled) => client.setEnabled(id, enabled),
      install: specs => client.install(specs),
      update: ids => client.update(ids),
      remove: id => client.remove(id),
      search: query => client.search(query),
      registries: () => client.registries(),
      addRegistry: (name, url) => client.addRegistry(name, url),
      removeRegistry: name => client.removeRegistry(name),
      link: path => client.link(path),
      onChange: listener => client.onChange(listener),
    };
  }

  setCoreRoutes(routes: Omit<HostRoute, 'pluginId'>[]): void {
    this.#coreRoutes.splice(0, this.#coreRoutes.length, ...routes.map(route => ({ ...route, pluginId: 'core' })));
  }

  pluginApi(pluginId: string): PluginHostApi {
    const ui: UiApi = {
      registerRoute: route => this.#registerRoute(pluginId, route),
      registerSlot: (slot, component, options = {}) => this.#registerSlot(pluginId, slot, component, options),
      registerPanel: panel => this.#registerPanel(pluginId, panel),
      openPanel: id => {
        if (id !== 'activity' && id !== 'context' && !this.#panels.has(id)) throw new Error(`Unknown panel: ${id}`);
        this.#panelOpener?.(id);
      },
      openSession: id => {
        if (typeof id !== 'string' || !id) return;
        this.#sessionOpener?.(id);
      },
      overrideRoute: (routeId, component, priority = 100) => this.#overrideRoute(pluginId, routeId, component, priority),
      registerRenderer: renderer => this.#registerRenderer(pluginId, renderer),
      bubbleStyle: rendererId => {
        if (!RENDERER_ID.test(rendererId)) throw new Error(`Invalid renderer id: ${rendererId}`);
        return { '--bubble': `var(--bubble-${rendererId})` } as CSSProperties;
      },
      registerBubbleColor: color => this.#registerBubbleColor(pluginId, color),
      registerTurnHeader: (component, priority = 100) => this.#setTurnHeader(pluginId, component, priority),
      registerTurnFooter: (component, priority = 100) => {
        if (!this.#turnFooter || priority > this.#turnFooter.priority) {
          this.#turnFooter = { component, priority, pluginId };
          this.#changed();
        }
      },
      registerWorkGroup: (component, priority = 100) => this.#setWorkGroup(pluginId, component, priority),
      setShell: (component, priority = 100) => this.#setShell(pluginId, component, priority),
    };
    const commands: CommandsApi = {
      register: command => {
        if (this.#commands.has(command.id)) throw new Error(`Command already registered: ${command.id}`);
        const unbind = command.shortcut ? bindShortcut(command.shortcut, () => void command.run()) : undefined;
        this.#commands.set(command.id, { run: command.run, pluginId, unbind });
        this.#changed();
      },
      run: async commandId => {
        const command = this.#commands.get(commandId);
        if (!command) return false;
        await command.run();
        return true;
      },
    };
    const middleware: MiddlewareApi = {
      use: (run, priority = 100) => {
        const entry = { run, priority, pluginId };
        this.#middlewares.push(entry);
        this.#middlewares.sort((a, b) => a.priority - b.priority);
        this.#changed();
        return () => this.#remove(this.#middlewares, entry);
      },
    };
    const storage: StorageApi = {
      get: (key, fallback) => {
        const value = localStorage.getItem(`nori.plugin.${pluginId}.${key}`);
        if (value === null) return fallback;
        try { return JSON.parse(value) as typeof fallback; } catch { return fallback; }
      },
      set: (key, value) => localStorage.setItem(`nori.plugin.${pluginId}.${key}`, JSON.stringify(value)),
      remove: key => localStorage.removeItem(`nori.plugin.${pluginId}.${key}`),
    };
    return { agent: this.agent, packages: this.packages, ui, commands, middleware, storage, react: React };
  }

  activate(plugin: NoriPlugin): void {
    this.deactivate(plugin.manifest.id);
    this.#plugins.set(plugin.manifest.id, plugin);
    let cleanup: (() => void) | undefined;
    try {
      cleanup = plugin.activate(this.pluginApi(plugin.manifest.id)) ?? undefined;
    } catch (reason) {
      // A plugin that failed half-way leaves nothing behind.
      this.deactivate(plugin.manifest.id);
      throw reason;
    }
    this.#cleanups.set(plugin.manifest.id, cleanup ? [cleanup] : []);
    if (plugin.manifest.defaultRoute) this.#defaultRoute = plugin.manifest.defaultRoute;
    this.#changed();
  }

  deactivate(pluginId: string): void {
    const wasDefault = this.#defaultRoute === this.#plugins.get(pluginId)?.manifest.defaultRoute;
    for (const cleanup of (this.#cleanups.get(pluginId) ?? []).reverse()) cleanup();
    this.#cleanups.delete(pluginId);
    this.#plugins.delete(pluginId);
    this.#routes.splice(0, this.#routes.length, ...this.#routes.filter(route => route.pluginId !== pluginId));
    for (const [slot, entries] of this.#slots) {
      const remaining = entries.filter(entry => entry.pluginId !== pluginId);
      if (remaining.length) this.#slots.set(slot, remaining); else this.#slots.delete(slot);
    }
    for (const [routeId, entries] of this.#overrides) {
      const remaining = entries.filter(entry => entry.pluginId !== pluginId);
      if (remaining.length) this.#overrides.set(routeId, remaining); else this.#overrides.delete(routeId);
    }
    for (let index = this.#renderers.length - 1; index >= 0; index--) {
      if (this.#renderers[index].pluginId === pluginId) this.#renderers.splice(index, 1);
    }
    for (let index = this.#bubbleColors.length - 1; index >= 0; index--) {
      if (this.#bubbleColors[index].pluginId === pluginId) this.#bubbleColors.splice(index, 1);
    }
    for (const [id, entry] of this.#panels) {
      if (entry.pluginId === pluginId) this.#panels.delete(id);
    }
    for (const [id, command] of this.#commands) {
      if (command.pluginId !== pluginId) continue;
      command.unbind?.();
      this.#commands.delete(id);
    }
    for (let index = this.#middlewares.length - 1; index >= 0; index--) {
      if (this.#middlewares[index].pluginId === pluginId) this.#middlewares.splice(index, 1);
    }
    if (this.#shell?.pluginId === pluginId) this.#shell = undefined;
    if (this.#turnHeader?.pluginId === pluginId) this.#turnHeader = undefined;
    if (this.#turnFooter?.pluginId === pluginId) this.#turnFooter = undefined;
    if (this.#workGroup?.pluginId === pluginId) this.#workGroup = undefined;
    if (wasDefault) this.#defaultRoute = undefined;
    this.#changed();
  }

  deactivateAll(): void {
    for (const pluginId of [...this.#plugins.keys()]) this.deactivate(pluginId);
  }

  get activePluginIds(): string[] {
    return [...this.#plugins.keys()];
  }

  get routes(): HostRoute[] {
    return [...this.#coreRoutes, ...this.#routes].sort((a, b) => a.order - b.order);
  }

  get defaultRoute(): string | undefined {
    return this.#defaultRoute;
  }

  get shell(): ShellComponent | undefined {
    return this.#shell?.component;
  }

  setCoreRenderers(renderers: ItemRenderer[]): void {
    for (const renderer of renderers) checkRendererId(renderer.id);
    this.#coreRenderers.splice(0, this.#coreRenderers.length, ...renderers);
  }

  setCoreTurnHeader(component: TurnHeaderComponent): void {
    this.#coreTurnHeader = component;
  }

  setCoreWorkGroup(component: WorkGroupComponent): void {
    this.#coreWorkGroup = component;
  }

  /** Every renderer, highest priority first. */
  get renderers(): ItemRenderer[] {
    return [...this.#coreRenderers, ...this.#renderers.map(entry => entry.renderer)]
      .sort((a, b) => (b.priority ?? 0) - (a.priority ?? 0));
  }

  panelFor(id: string): (PanelContribution & { pluginId: string }) | undefined {
    return this.#panels.get(id);
  }

  setPanelOpener(opener: ((id: string) => void) | null): void {
    this.#panelOpener = opener;
  }

  setSessionOpener(opener: ((id: string) => void) | null): void {
    this.#sessionOpener = opener;
  }

  #registerPanel(pluginId: string, panel: PanelContribution): void {
    if (!panel.id || panel.id === 'activity' || panel.id === 'context' || this.#panels.has(panel.id)) throw new Error(`Invalid or duplicate panel id: ${panel.id}`);
    if (!panel.label || typeof panel.component !== 'function') throw new Error(`Panel ${panel.id} needs a label and component`);
    this.#panels.set(panel.id, { ...panel, pluginId });
    this.#changed();
  }

  /** Colors registered by plugins without an item renderer, applied as `--bubble-<id>`. */
  get bubbleColors(): BubbleColor[] {
    return this.#bubbleColors.map(entry => entry.color);
  }

  rendererFor(view: ItemView): ItemRenderer | undefined {
    return this.renderers.find(renderer => renderer.match(view.item, view));
  }

  get turnFooter(): TurnFooterComponent | undefined {
    return this.#turnFooter?.component;
  }

  get turnHeader(): TurnHeaderComponent | undefined {
    return this.#turnHeader?.component ?? this.#coreTurnHeader;
  }

  get workGroup(): WorkGroupComponent | undefined {
    return this.#workGroup?.component ?? this.#coreWorkGroup;
  }

  componentFor(routeId: string): ComponentType<RouteProps> | undefined {
    const override = this.#overrides.get(routeId)?.[0];
    if (override) return override.component;
    return this.routes.find(route => route.id === routeId)?.component;
  }

  /** The plugin whose component a route shows: the one that overrode it, else the one that added it. */
  ownerOf(routeId: string): string | undefined {
    return this.#overrides.get(routeId)?.[0]?.pluginId
      ?? this.routes.find(route => route.id === routeId)?.pluginId;
  }

  /** Components of a slot. A `replace` contribution hides the others, including the core's own. */
  contributions(slot: string): SlotEntry[] {
    const entries = this.#slots.get(slot) ?? [];
    const replacements = entries.filter(entry => entry.placement === 'replace');
    return replacements.length ? replacements : entries.filter(entry => entry.placement !== 'replace');
  }

  hostForComponents(): PluginHostApi {
    return this.pluginApi('core');
  }

  onChange(listener: () => void): () => void {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }

  get revision(): number {
    return this.#revision;
  }

  async #send(request: AgentRequest): Promise<void> {
    let next = (value: AgentRequest) => this.client.sendMessage(value.sessionId, value.text);
    for (const { run } of [...this.#middlewares].reverse()) {
      const downstream = next;
      next = value => run(value, downstream);
    }
    await next(request);
  }

  #registerRoute(pluginId: string, route: { id: string; label: string; icon: IconComponent; component: ComponentType<RouteProps>; order?: number }): void {
    if (this.routes.some(existing => existing.id === route.id)) throw new Error(`Route already registered: ${route.id}`);
    this.#routes.push({ ...route, order: route.order ?? 100, pluginId });
    this.#changed();
  }

  #registerSlot(
    pluginId: string,
    slot: string,
    component: ComponentType<SlotProps>,
    options: { order?: number; placement?: 'append' | 'prepend' | 'replace' },
  ): void {
    const entries = this.#slots.get(slot) ?? [];
    entries.push({
      id: `${pluginId}:${slot}:${entries.length}`,
      pluginId,
      component,
      order: options.order ?? 100,
      placement: options.placement ?? 'append',
    });
    entries.sort((a, b) => a.order - b.order);
    this.#slots.set(slot, entries);
    this.#changed();
  }

  #overrideRoute(pluginId: string, routeId: string, component: ComponentType<RouteProps>, priority: number): void {
    const entries = this.#overrides.get(routeId) ?? [];
    entries.push({ pluginId, component, priority });
    entries.sort((a, b) => b.priority - a.priority);
    this.#overrides.set(routeId, entries);
    this.#changed();
  }

  #setShell(pluginId: string, component: ShellComponent, priority: number): void {
    if (!this.#shell || priority > this.#shell.priority) this.#shell = { component, priority, pluginId };
    this.#changed();
  }

  #registerRenderer(pluginId: string, renderer: ItemRenderer): void {
    checkRendererId(renderer.id);
    if (renderer.placement === 'work' && !renderer.work) throw new Error(`Renderer ${renderer.id} is placed in the work group but has no work label`);
    if (this.renderers.some(existing => existing.id === renderer.id) || this.#bubbleColors.some(entry => entry.color.id === renderer.id)) throw new Error(`Renderer already registered: ${renderer.id}`);
    this.#renderers.push({ renderer, pluginId });
    this.#changed();
  }

  #registerBubbleColor(pluginId: string, color: BubbleColor): void {
    checkRendererId(color.id);
    if (!color.label) throw new Error(`Bubble color ${color.id} needs a label`);
    if (this.bubbleColors.some(existing => existing.id === color.id) || this.renderers.some(renderer => renderer.id === color.id)) throw new Error(`Bubble color already registered: ${color.id}`);
    this.#bubbleColors.push({ color: { ...color }, pluginId });
    this.#changed();
  }

  #setTurnHeader(pluginId: string, component: TurnHeaderComponent, priority: number): void {
    if (!this.#turnHeader || priority > this.#turnHeader.priority) this.#turnHeader = { component, priority, pluginId };
    this.#changed();
  }

  #setWorkGroup(pluginId: string, component: WorkGroupComponent, priority: number): void {
    if (!this.#workGroup || priority > this.#workGroup.priority) this.#workGroup = { component, priority, pluginId };
    this.#changed();
  }

  #remove<T>(list: T[], entry: T): void {
    const index = list.indexOf(entry);
    if (index >= 0) list.splice(index, 1);
    this.#changed();
  }

  #changed(): void {
    this.#revision += 1;
    for (const listener of this.#listeners) listener();
  }
}

/** A renderer id becomes part of a CSS variable, so it has to be a CSS identifier. */
function checkRendererId(id: string): void {
  if (!RENDERER_ID.test(id)) throw new Error(`Invalid renderer id: ${id}`);
}

const MODIFIERS = ['mod', 'ctrl', 'cmd', 'meta', 'shift', 'alt'];

/** Binds `Mod+K` style shortcuts. Returns the function that unbinds. */
function bindShortcut(shortcut: string, run: () => void): () => void {
  const keys = shortcut.toLowerCase().split('+').map(key => key.trim()).filter(Boolean);
  const key = keys.find(part => !MODIFIERS.includes(part));
  if (!key || keys.some(part => !MODIFIERS.includes(part) && part !== key)) {
    throw new Error(`Invalid shortcut: ${shortcut}`);
  }
  const mod = keys.some(part => part === 'mod' || part === 'ctrl' || part === 'cmd' || part === 'meta');
  const shift = keys.includes('shift');
  const alt = keys.includes('alt');
  const listener = (event: KeyboardEvent) => {
    if (event.key.toLowerCase() !== key) return;
    if (mod !== (event.ctrlKey || event.metaKey) || shift !== event.shiftKey || alt !== event.altKey) return;
    // Typing the same combination into a field is not a command.
    const target = event.target as HTMLElement | null;
    if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) return;
    event.preventDefault();
    run();
  };
  window.addEventListener('keydown', listener);
  return () => window.removeEventListener('keydown', listener);
}
