export interface DesktopBridge {
  platform?: string;
  window: {
    minimize(): Promise<void>;
    toggleMaximize(): Promise<boolean | void>;
    close(): Promise<void>;
    isMaximized?(): Promise<boolean>;
    onMaximizedChange?(cb: (maximized: boolean) => void): () => void;
  };
  dialog: {
    open(options: { directory: boolean; defaultPath?: string; title?: string }): Promise<string | null>;
  };
}

export function getDesktopBridge(): DesktopBridge | undefined {
  return (globalThis as { noriDesktop?: DesktopBridge }).noriDesktop;
}
