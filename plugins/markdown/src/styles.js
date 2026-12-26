/** Everything the plugin adds to the page besides KaTeX's own stylesheet. */
export const styles = `
  .nori-markdown { overflow-wrap: anywhere; }
  .nori-markdown > :first-child { margin-top: 0; }
  .nori-markdown > :last-child { margin-bottom: 0; }
  .nori-markdown :is(p, pre, ul, ol, blockquote, hr, .table-wrap, .footnotes) { margin: .65em 0; }
  .nori-markdown :is(h1, h2, h3, h4, h5, h6) { font-size: 1.1em; font-weight: 650; line-height: 1.5; margin: 1.2em 0 .4em; }
  .nori-markdown :is(ul, ol) { padding-left: 1.6em; }
  .nori-markdown ul { list-style: disc; }
  .nori-markdown ol { list-style: decimal; }
  .nori-markdown li { margin: .2em 0; }
  .nori-markdown li > :is(p, ul, ol) { margin: .2em 0; }
  .nori-markdown li::marker { color: var(--text-muted); }
  .nori-markdown a { color: var(--accent); text-decoration: underline; text-underline-offset: 2px; }
  .nori-markdown blockquote { padding-left: 12px; border-left: 3px solid var(--border-strong); color: var(--text-secondary); }
  .nori-markdown hr { border: 0; border-top: 1px solid var(--border-strong); }
  .nori-markdown :is(s, del) { color: var(--text-muted); }

  .nori-markdown .table-wrap { max-width: 100%; overflow-x: auto; }
  .nori-markdown table { border-collapse: collapse; font-size: 14px; }
  .nori-markdown :is(th, td) { border: 1px solid var(--border-strong); padding: 6px 10px; }
  .nori-markdown :is(th, :not(pre) > code) { background: var(--surface); }
  .nori-markdown :not(pre) > code { border-radius: 4px; padding: 2px 4px; font-size: .9em; }

  .nori-markdown pre {
    position: relative; max-width: 100%; overflow: auto; padding: 12px;
    border: 1px solid var(--border); border-radius: 7px; background: var(--surface);
  }
  .nori-markdown pre[data-lang]::before {
    content: attr(data-lang); position: absolute; top: 4px; right: 9px; pointer-events: none;
    font: 11px/1.4 var(--mono); letter-spacing: .04em; text-transform: uppercase; color: var(--text-muted);
  }

  .nori-markdown .task-list-item { list-style: none; margin-left: -1.3em; }
  .nori-markdown .task-checkbox { margin: 0 .45em 0 0; vertical-align: middle; accent-color: var(--accent); }

  .nori-markdown .footnotes { font-size: .9em; color: var(--text-secondary); border-top: 1px solid var(--border); padding-top: .3em; }
  .nori-markdown .footnotes-sep { display: none; }
  .nori-markdown .footnote-ref a { text-decoration: none; }

  .nori-markdown .md-image {
    display: inline-flex; align-items: center; gap: 4px; padding: 1px 9px; max-width: 100%;
    border: 1px solid var(--border); border-radius: 12px; background: var(--surface);
    font-size: .9em; text-decoration: none;
  }
  .nori-markdown .md-image::before { content: '🖼'; }

  .nori-markdown .katex { font-size: 1.12em; }
  .nori-markdown .katex-display { margin: .8em 0; padding: 2px 0; overflow-x: auto; overflow-y: hidden; }
  .nori-markdown :is(.katex-error, .math-error) { color: var(--danger); }

  /* Code colors for both themes, from the page's own text colors. */
  .nori-markdown {
    --hl-keyword: #a626a4; --hl-string: #2f7d32; --hl-number: #986801;
    --hl-title: #2b6cb0; --hl-type: #b7791f; --hl-variable: #c0392b;
  }
  [data-theme='dark'] .nori-markdown {
    --hl-keyword: #c678dd; --hl-string: #98c379; --hl-number: #d19a66;
    --hl-title: #61afef; --hl-type: #e5c07b; --hl-variable: #e06c75;
  }
  .nori-markdown .hljs { color: var(--text); }
  .nori-markdown :is(.hljs-comment, .hljs-quote) { color: var(--text-muted); font-style: italic; }
  .nori-markdown :is(.hljs-keyword, .hljs-selector-tag, .hljs-literal, .hljs-doctag) { color: var(--hl-keyword); }
  .nori-markdown :is(.hljs-string, .hljs-regexp, .hljs-addition) { color: var(--hl-string); }
  .nori-markdown :is(.hljs-number, .hljs-symbol, .hljs-bullet) { color: var(--hl-number); }
  .nori-markdown :is(.hljs-title, .hljs-section, .hljs-name) { color: var(--hl-title); }
  .nori-markdown :is(.hljs-type, .hljs-built_in, .hljs-title.class_) { color: var(--hl-type); }
  .nori-markdown :is(.hljs-variable, .hljs-template-variable, .hljs-attr, .hljs-attribute, .hljs-property, .hljs-params) { color: var(--hl-variable); }
  .nori-markdown :is(.hljs-meta, .hljs-subst) { color: var(--text-muted); }
  .nori-markdown .hljs-deletion { color: var(--danger); }
  .nori-markdown .hljs-emphasis { font-style: italic; }
  .nori-markdown .hljs-strong { font-weight: 700; }
  .nori-markdown .hljs-link { text-decoration: underline; }

  /* Thinking blocks inside work groups: keep markdown compact and code blocks horizontally scrollable. */
  .thinking-markdown { font-size: 12.5px; line-height: 1.7; }
  .work-row-detail .thinking-markdown pre { white-space: pre; max-height: 320px; overflow: auto; font-size: 12px; }
  .thinking-markdown :is(ul, ol) { margin: .35em 0; }
`;
