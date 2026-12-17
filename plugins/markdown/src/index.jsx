import React from 'react';
import { createMarkdown } from './markdown.js';
import { styles } from './styles.js';
import katexStyles from './generated/katex-css.js';

const md = createMarkdown();

const Reply = React.memo(function Reply({ text, live }) {
  return <article className="message message-agent">
    <div className={`capsule nori-markdown${live ? ' streaming' : ''}`} dangerouslySetInnerHTML={{ __html: md.render(text) }}/>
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
