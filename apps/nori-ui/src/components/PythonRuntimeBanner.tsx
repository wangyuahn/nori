import { useCallback, useEffect, useRef, useState } from 'react';
import { Check, CircleAlert, RefreshCw, X } from 'lucide-react';
import { useCore } from '../core';
import type { PluginInfo } from '../plugin-api';

function isPythonMissing(plugin: PluginInfo): boolean {
  return plugin.enabled && (plugin.error ?? '').toLowerCase().includes('python >= 3.9');
}

export function PythonRuntimeBanner() {
  const { client, reloadPlugins } = useCore();
  const [plugins, setPlugins] = useState<PluginInfo[]>([]);
  const [busy, setBusy] = useState(false);
  const [dismissedKey, setDismissedKey] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<{ kind: 'ok' | 'warn' | 'error'; text: string } | null>(null);
  const timerRef = useRef(0);
  const mountedRef = useRef(true);

  const clearTimer = () => {
    if (timerRef.current) {
      window.clearTimeout(timerRef.current);
      timerRef.current = 0;
    }
  };

  const refresh = useCallback(async () => {
    try {
      const list = await client.list();
      if (mountedRef.current) setPlugins(list);
    } catch { /* server unreachable: keep last known plugin states */ }
  }, [client]);

  useEffect(() => {
    mountedRef.current = true;
    void refresh();
    const off = client.onChange(() => void refresh());
    const onModelsChanged = () => void refresh();
    window.addEventListener('nori:models-changed', onModelsChanged);
    return () => {
      mountedRef.current = false;
      off();
      window.removeEventListener('nori:models-changed', onModelsChanged);
      clearTimer();
    };
  }, [client, refresh]);

  const affected = plugins.filter(isPythonMissing);
  const errorKey = affected.map(p => `${p.id}:${p.error ?? ''}`).join('|');
  const showWarning = affected.length > 0 && dismissedKey !== errorKey;

  const dismiss = () => {
    clearTimer();
    setFeedback(null);
    setDismissedKey(errorKey);
  };

  const retry = async () => {
    if (busy) return;
    clearTimer();
    setBusy(true);
    setFeedback(null);
    setDismissedKey(null);
    try {
      const list = await client.retryPlugins();
      const stillMissing = list.some(isPythonMissing);
      setPlugins(list);
      await reloadPlugins().catch(() => undefined);
      window.dispatchEvent(new Event('nori:models-changed'));
      if (!mountedRef.current) return;
      if (stillMissing) {
        setFeedback({ kind: 'warn', text: '仍未检测到 Python，请确认已安装 Python >= 3.9 后重试' });
      } else {
        setFeedback({ kind: 'ok', text: '已检测到 Python，插件已恢复运行' });
        timerRef.current = window.setTimeout(() => {
          if (mountedRef.current) setFeedback(null);
        }, 3000);
      }
    } catch (error) {
      if (!mountedRef.current) return;
      const isTimeout = error instanceof Error && (error.name === 'AbortError' || error.name === 'TimeoutError');
      setFeedback({
        kind: 'error',
        text: isTimeout
          ? '重新检测超时，请确认 Python 已正确安装后重试'
          : `重新检测失败：${error instanceof Error ? error.message : String(error)}`,
      });
    } finally {
      if (mountedRef.current) setBusy(false);
    }
  };

  if (!showWarning && !feedback) return null;

  if (!showWarning && feedback) {
    return <div className={`banner ${feedback.kind === 'ok' ? '' : 'error'} python-runtime-banner`} role={feedback.kind === 'error' ? 'alert' : 'status'}>
      {feedback.kind === 'ok' ? <Check size={15}/> : <CircleAlert size={15}/>}
      <div className="python-banner-body"><div className="python-banner-feedback">{feedback.text}</div></div>
      <button className="btn-icon small" type="button" aria-label="关闭提示" title="关闭提示" onClick={dismiss}><X size={14}/></button>
    </div>;
  }

  return <div className="banner error python-runtime-banner" role="alert">
    <CircleAlert size={16}/>
    <div className="python-banner-body">
      <div className="python-banner-title">
        未检测到 Python 3.9+ 运行环境，内置插件（如模型服务商 / Manager）无法启动。
        <a href="https://www.python.org/downloads/" target="_blank" rel="noopener noreferrer">前往 python.org 下载安装</a>
      </div>
      <div className="python-banner-affected">受影响插件：{affected.map(p => p.name || p.id).join('、')}</div>
      {feedback && <div className={`python-banner-feedback ${feedback.kind}`}>{feedback.text}</div>}
    </div>
    <div className="python-banner-actions">
      <button className="btn" type="button" disabled={busy} onClick={() => void retry()}>
        <RefreshCw size={14} className={busy ? 'spin' : undefined}/>{busy ? '检测中…' : '重新检测'}
      </button>
      <button className="btn-icon small" type="button" aria-label="关闭提示" title="关闭提示" onClick={dismiss}><X size={14}/></button>
    </div>
  </div>;
}
