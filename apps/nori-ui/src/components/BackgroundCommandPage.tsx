import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ArrowLeft, CircleAlert, Square, Terminal } from 'lucide-react';
import type { BackgroundStreamEvent, BackgroundTaskInfo } from '../api';
import { useCore } from '../core';

function formatDuration(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  if (total < 60) return `${total}s`;
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}m ${s}s`;
}

/** Live view of one background command (an activity of kind "command", not a chat session). */
export function BackgroundCommandPage({ taskId }: { taskId: string }) {
  const core = useCore();
  const { client } = core;
  const [info, setInfo] = useState<BackgroundTaskInfo | null>(null);
  const [output, setOutput] = useState('');
  const [error, setError] = useState('');
  const [now, setNow] = useState(() => Date.now());
  const [stopping, setStopping] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const receivedBytes = useRef(0);

  useEffect(() => {
    let alive = true;
    const encoder = new TextEncoder();
    const decoder = new TextDecoder();
    let snapshotReady = false;
    const pending: BackgroundStreamEvent[] = [];

    const applyBatch = (events: BackgroundStreamEvent[]) => {
      if (!events.length) return;
      let appended = '';
      let statusUpdate: { status: 'running' | 'exited'; exit_code?: number | null } | null = null;
      for (const ev of events) {
        if (ev.type === 'output') {
          const bytes = encoder.encode(ev.text);
          const end = ev.offset + bytes.length;
          const current = receivedBytes.current;
          if (end <= current) continue;
          if (ev.offset >= current) {
            appended += ev.text;
          } else {
            appended += decoder.decode(bytes.subarray(current - ev.offset));
          }
          receivedBytes.current = end;
        } else if (ev.type === 'status') {
          statusUpdate = { status: ev.status, exit_code: ev.exit_code };
        }
      }
      if (appended) setOutput(prev => prev + appended);
      if (statusUpdate) {
        const su = statusUpdate;
        setInfo(prev => prev ? { ...prev, status: su.status, exit_code: su.exit_code ?? null } : prev);
      }
    };

    const closeSse = client.openBackgroundEvents(taskId, event => {
      if (!alive) return;
      if (!snapshotReady) pending.push(event);
      else applyBatch([event]);
    });

    client.getBackground(taskId)
      .then(snap => {
        if (!alive) return;
        receivedBytes.current = snap.info.log_bytes;
        setInfo(snap.info);
        setOutput(snap.truncated ? `…[较早输出已省略，完整日志见 ${snap.info.output_path}]…\n` + snap.output : snap.output);
        setError('');
        snapshotReady = true;
        const queued = pending.splice(0);
        applyBatch(queued);
      })
      .catch(reason => {
        if (alive) setError(reason instanceof Error ? reason.message : String(reason));
      });

    return () => {
      alive = false;
      closeSse();
    };
  }, [client, taskId]);

  const running = info?.status === 'running';
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [running]);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [output, info?.status]);

  const stop = async () => {
    setStopping(true);
    try {
      await client.cancelBackground(taskId);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setStopping(false);
    }
  };

  const title = info?.label || info?.command || '后台命令';
  const durationMs = info ? ((info.ended_ms ?? now) - info.started_ms) : 0;

  return <section className="command-page" aria-label="后台命令详情">
    <header className="command-header">
      <button type="button" className="btn small" onClick={() => core.openCommand(null)}><ArrowLeft size={15}/>返回会话</button>
      <span className="activity-kind" data-kind="command">命令</span>
      <div className="command-title-block">
        <strong className="ellipsis" title={info?.command}>{title}</strong>
        <small className="ellipsis" title={info?.workspace}>{info?.workspace}{info?.pid ? ` · PID ${info.pid}` : ''}</small>
      </div>
      <span className={`command-status ${running ? 'running' : 'exited'}`}>
        <i className="status-dot" data-status={running ? 'running' : 'ready'}/>
        {info ? (running ? `运行中 · ${formatDuration(durationMs)}` : `已结束${info.exit_code !== null && info.exit_code !== undefined ? `（退出码 ${info.exit_code}）` : ''}`) : '加载中…'}
      </span>
      {running && <button type="button" className="btn danger small" disabled={stopping} onClick={() => void stop()}><Square size={13}/>停止命令</button>}
    </header>
    {!running && info?.status === 'exited' && <div className="banner command-done-banner" role="status">
      <Terminal size={14}/><span>命令已结束，已自动从活动列表移除（会话活动不会移除）。本次输出视图保留供你查看；Agent 仍可用 wait 工具取到结果。</span>
    </div>}
    {error && <div className="banner error" role="alert"><CircleAlert size={14}/><span>{error}</span></div>}
    {info && <div className="command-cmdline" title={info.command}><span>$</span> {info.command}</div>}
    <div
      className="command-output-scroll"
      ref={scroller}
      onScroll={event => {
        const el = event.currentTarget;
        stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
      }}
    >
      <pre className="command-output">{output || (info ? '（命令暂无输出）' : '')}</pre>
    </div>
  </section>;
}
