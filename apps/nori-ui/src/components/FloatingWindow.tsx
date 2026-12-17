import { useEffect, useRef, type ReactNode } from 'react';
import { X } from 'lucide-react';

export function FloatingWindow({ title, children, onClose }: { title: string; children: ReactNode; onClose(): void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => element.close();
  }, []);
  return <dialog ref={dialog} aria-label={title} onCancel={onClose}
    onClick={event => { if (event.target === event.currentTarget) onClose(); }}>
    <div className="window-content">
      <header className="panel-header"><h1>{title}</h1>
        <button className="btn-icon" onClick={onClose} aria-label="关闭" title="关闭"><X size={18}/></button>
      </header>
      <div className="window-scroll">{children}</div>
    </div>
  </dialog>;
}
