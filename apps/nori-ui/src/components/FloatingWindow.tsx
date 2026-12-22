import { useEffect, useRef, useState, type ReactNode } from 'react';
import { X } from 'lucide-react';

const EXIT_MS = 120;

export function FloatingWindow({ title, children, onClose, className }: {
  title: string;
  children: ReactNode;
  onClose(): void;
  className?: string;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const timer = useRef(0);
  const [closing, setClosing] = useState(false);
  const requestClose = () => {
    if (closing) return;
    setClosing(true);
    timer.current = window.setTimeout(onClose, EXIT_MS);
  };
  useEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => {
      window.clearTimeout(timer.current);
      element.close();
    };
  }, []);
  return <dialog
    ref={dialog}
    className={`${className ?? ''}${closing ? ' closing' : ''}`.trim() || undefined}
    aria-label={title}
    onCancel={event => { event.preventDefault(); requestClose(); }}
    onClick={event => { if (event.target === event.currentTarget) requestClose(); }}
  >
    <div className="window-content">
      <header className="panel-header"><h1>{title}</h1>
        <button className="btn-icon" onClick={requestClose} aria-label="关闭" title="关闭"><X size={18}/></button>
      </header>
      <div className="window-scroll">{children}</div>
    </div>
  </dialog>;
}
