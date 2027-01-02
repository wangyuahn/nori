import { useState } from 'react';
import { RefreshCw, Save } from 'lucide-react';
import { FloatingWindow } from './FloatingWindow';
import { ErrorBanner } from './ErrorBanner';
import { SkillPicker } from './SkillPicker';
import { useCore } from '../core';
import type { Session } from '../plugin-api';

export function SkillDialog({ session, onClose }: { session: Session; onClose(): void }) {
  const { client, upsertSession } = useCore();
  const [checked, setChecked] = useState<string[]>(() => [...new Set((session.skills ?? []).filter(Boolean))]);
  const [error, setError] = useState('');
  const [saving, setSaving] = useState(false);

  const save = async () => {
    if (saving) return;
    setSaving(true);
    setError('');
    try {
      const updated = await client.patchSession(session.id, { skills: checked });
      upsertSession?.(updated);
      onClose();
    } catch (reason) {
      setError(message(reason));
      setSaving(false);
    }
  };

  return <FloatingWindow title={`Skills · ${session.title || '未命名会话'}`} className="skill-dialog" onClose={onClose}>
    <div className="skill-dialog-body">
      <div className="skill-dialog-sub ellipsis" title={session.workspace}>{session.workspace}</div>
      {error && <ErrorBanner error={error} onClose={() => setError('')}/>}
      <SkillPicker selected={checked} onChange={setChecked} disabled={saving} running={session.status === 'running'}/>
      <footer className="skill-dialog-footer">
        <button type="button" className="btn" onClick={onClose} disabled={saving}>取消</button>
        <button type="button" className="btn primary" onClick={() => void save()} disabled={saving}>
          {saving ? <RefreshCw size={14} className="spin"/> : <Save size={14}/>}保存
        </button>
      </footer>
    </div>
  </FloatingWindow>;
}

function message(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}
