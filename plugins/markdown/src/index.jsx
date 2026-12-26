import React, { useLayoutEffect, useMemo, useRef } from 'react';
import { createMarkdown } from './markdown.js';
import { styles } from './styles.js';
import katexStyles from './generated/katex-css.js';

const md = createMarkdown();

function syncAttrs(target, fresh) {
  const existing = target.attributes;
  for (let i = existing.length - 1; i >= 0; i -= 1) {
    const attr = existing[i];
    if (!fresh.hasAttribute(attr.name)) target.removeAttribute(attr.name);
  }
  for (let i = 0; i < fresh.attributes.length; i += 1) {
    const attr = fresh.attributes[i];
    if (target.getAttribute(attr.name) !== attr.value) target.setAttribute(attr.name, attr.value);
  }
}

/** Updates only changed text nodes/attrs/subtrees so unchanged blocks never leave the DOM. */
function patchNode(target, fresh) {
  if (target.nodeType === 3 && fresh.nodeType === 3) {
    if (target.nodeValue !== fresh.nodeValue) target.nodeValue = fresh.nodeValue;
    return;
  }
  if (target.nodeType !== fresh.nodeType || target.tagName !== fresh.tagName) {
    target.parentNode.replaceChild(fresh.cloneNode(true), target);
    return;
  }
  if (target.nodeType !== 1) return;
  syncAttrs(target, fresh);
  patchChildren(target, Array.from(fresh.childNodes));
}

function patchChildren(target, newNodes) {
  let i = 0;
  for (; i < newNodes.length && i < target.childNodes.length; i += 1) {
    patchNode(target.childNodes[i], newNodes[i]);
  }
  while (target.childNodes.length > newNodes.length) target.removeChild(target.lastChild);
  while (target.childNodes.length < newNodes.length) target.appendChild(newNodes[target.childNodes.length].cloneNode(true));
}

const MarkdownBody = React.memo(function MarkdownBody({ text, live, className }) {
  const html = useMemo(() => md.render(text || ''), [text]);
  const ref = useRef(null);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const tpl = document.createElement('template');
    tpl.innerHTML = html;
    patchChildren(el, Array.from(tpl.content.childNodes));
  }, [html]);

  return <div ref={ref} className={`nori-markdown${className ? ` ${className}` : ''}${live ? ' streaming' : ''}`}/>;
});

const Reply = React.memo(function Reply({ text, live }) {
  return <article className="message message-agent">
    <MarkdownBody text={text} live={live} className="capsule"/>
  </article>;
});

function SparklesIcon() {
  return <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    <path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/>
  </svg>;
}

function SpinnerIcon() {
  return <svg className="spin" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
    <path d="M21 12a9 9 0 1 1-6.219-8.56"/>
  </svg>;
}

function ChevronIcon() {
  return <svg className="work-row-chevron" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    <path d="m9 18 6-6-6-6"/>
  </svg>;
}

const Thinking = React.memo(function Thinking({ text, live }) {
  const source = typeof text === 'string' ? text : '';
  const headline = source.replace(/\s+/g, ' ').trim().slice(0, 200) || '思考过程';
  return <details className={`work-row thinking${live ? ' running' : ''}`} open={live}>
    <summary>
      <span className="work-row-icon">{live ? <SpinnerIcon/> : <SparklesIcon/>}</span>
      <span className="work-row-headline">{headline}</span>
      <ChevronIcon/>
    </summary>
    <div className="work-row-detail">
      <MarkdownBody text={source} live={live} className="thinking-markdown"/>
    </div>
  </details>;
});

export default {
  manifest: { id: 'markdown', name: 'Markdown', version: '0.2.1', description: '以 Markdown 显示 Nori 的回复与思考：公式、代码高亮、表格、任务列表、脚注' },
  activate(host) {
    host.ui.registerSlot('workspace', () => <style>{katexStyles}{styles}</style>);
    host.ui.registerRenderer({
      id: 'markdown-reply',
      priority: 110,
      match: (item, view) => item.role === 'assistant' && !view.call && view.reasoning === undefined && Boolean(item.content),
      render: ({ item, live }) => <Reply text={item.content} live={live}/>,
    });
    host.ui.registerRenderer({
      id: 'markdown-thinking',
      priority: 110,
      placement: 'work',
      work: { kind: 'thinking', label: '段思考' },
      match: (item, view) => item.role === 'assistant' && view.reasoning !== undefined,
      render: ({ reasoning, live }) => <Thinking text={reasoning} live={live}/>,
    });
  },
};
