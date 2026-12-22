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

const Reply = React.memo(function Reply({ text, live }) {
  const html = useMemo(() => md.render(text), [text]);
  const ref = useRef(null);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const tpl = document.createElement('template');
    tpl.innerHTML = html;
    patchChildren(el, Array.from(tpl.content.childNodes));
  }, [html]);

  return <article className="message message-agent">
    <div ref={ref} className={`capsule nori-markdown${live ? ' streaming' : ''}`}/>
  </article>;
});

export default {
  manifest: { id: 'markdown', name: 'Markdown', version: '0.2.0', description: '以 Markdown 显示 Nori 的回复：公式、代码高亮、表格、任务列表、脚注' },
  activate(host) {
    host.ui.registerSlot('workspace', () => <style>{katexStyles}{styles}</style>);
    host.ui.registerRenderer({
      id: 'markdown-reply',
      priority: 110,
      match: (item, view) => item.role === 'assistant' && !view.call && view.reasoning === undefined && Boolean(item.content),
      render: ({ item, live }) => <Reply text={item.content} live={live}/>,
    });
  },
};
