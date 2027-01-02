import { createContext, useContext } from 'react';
import type { BridgeClient, Health, Runtime, RuntimeSettings, ModelOption } from './api';
import type { PluginHost } from './plugin-host';
import type { Session } from './plugin-api';

export interface CoreState {
  client: BridgeClient;
  /** The registry behind the plugin API, for the core's own components. */
  pluginHost: PluginHost;
  health: Health | null;
  runtime: Runtime | null;
  models: ModelOption[];
  sessionModels: Record<string,ModelOption|undefined>;
  updateSettings(patch: Partial<RuntimeSettings>): Promise<void>;
  newActivity(): void;
  /** Opens the right-hand context file inspector for the current session. */
  openContextPanel(): void;
  sessions: Session[];
  refreshSessions(): Promise<void>;
  /** Replaces (or inserts) one session in the local list without changing the open conversation. */
  upsertSession?(session: Session): void;
  /** Why a plugin's UI module could not be loaded or activated, by package id. */
  pluginErrors: Record<string, string>;
  reloadPlugins: () => Promise<void>;
  /** The components plugins put in a named slot. */
  renderSlot(name: string): React.ReactNode;
  /** Whether a plugin replaced the slot's content, which hides what the core puts there. */
  slotReplaced(name: string): boolean;
  /** The directory a new activity starts in; the server's own when it is not set. */
  pendingWorkspace?: string;
  /** Group and on-demand skills staged for the next new task draft. */
  pendingGroup?: string;
  setPendingGroup?: (group: string) => void;
  pendingSkills?: string[];
  setPendingSkills?: (skills: string[]) => void;
  /** Forget a session that was removed; clears the selection when it was the current one. */
  onSessionRemoved(sessionId: string): void;
  /** Background command open in the main area (instead of a chat session), if any. */
  viewingCommand: string | null;
  /** Open a background command's live view in the main area (null returns to the chat view). */
  openCommand(taskId: string | null): void;
}

export const CoreContext = createContext<CoreState | null>(null);

export function useCore(): CoreState {
  const core = useContext(CoreContext);
  if (!core) throw new Error('This component must be rendered inside NoriApp.');
  return core;
}
