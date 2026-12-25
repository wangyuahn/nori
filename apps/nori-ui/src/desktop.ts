export interface DesktopBridge {
  window: {
    minimize(): Promise<void>;
    toggleMaximize(): Promise<void>;
    close(): Promise<void>;
  };
  dialog: {
    open(options: { directory: boolean; defaultPath?: string; title?: string }): Promise<string | null>;
  };
}

export function getDesktopBridge(): DesktopBridge | undefined {
  return (globalThis as { noriDesktop?: DesktopBridge }).noriDesktop;
}
