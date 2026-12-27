import { useState } from 'react';
import { Check, ChevronDown, ChevronUp, CircleAlert, Copy, X } from 'lucide-react';

const WRAPPER_PREFIXES = ['plugin registry failed: ', 'model provider failed: '];

function headlineOf(raw: string): string {
  let first = (raw.split('\n')[0] || '').trim();
  let changed = true;
  let guard = 0;
  while (changed && guard++ < 4) {
    changed = false;
    for (const prefix of WRAPPER_PREFIXES) {
      if (first.startsWith(prefix)) {
        first = first.slice(prefix.length).trim();
        changed = true;
      }
    }
  }
  if (raw.includes('\n') && first) return first;
  return first.length > 220 ? `${first.slice(0, 219)}…` : first || '未知错误';
}

export function ErrorBanner({ error, onClose, className }: { error: string; onClose?: () => void; className?: string }) {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const raw = String(error || '');
  const hasDetail = raw.includes('\n') || raw.length > 220;

  const copy = async () => {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(raw);
      } else {
        throw new Error('clipboard unavailable');
      }
    } catch {
      const ta = document.createElement('textarea');
      ta.value = raw;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      try { document.execCommand('copy'); } catch { /* ignore */ }
      ta.remove();
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  };

  return <div className={['banner', 'error', 'error-banner-detailed', className].filter(Boolean).join(' ')} role="alert">
    <div className="error-banner-top">
      <CircleAlert size={15} className="error-banner-icon" />
      <div className="error-banner-headline">{headlineOf(raw)}</div>
      <div className="error-banner-actions">
        {hasDetail && <button type="button" className="btn small error-banner-btn" aria-expanded={open} onClick={() => setOpen(v => !v)}>
          {open ? <ChevronUp size={13} /> : <ChevronDown size={13} />}{open ? '收起详情' : '详细信息'}
        </button>}
        <button type="button" className="btn-icon small" title={copied ? '已复制完整错误' : '复制完整错误信息'} aria-label={copied ? '已复制完整错误' : '复制完整错误信息'} onClick={() => void copy()}>
          {copied ? <Check size={13} /> : <Copy size={13} />}
        </button>
        {onClose && <button type="button" className="btn-icon small" aria-label="关闭提示" title="关闭提示" onClick={onClose}><X size={13} /></button>}
      </div>
    </div>
    {open && <pre className="error-banner-pre">{raw}</pre>}
  </div>;
}
