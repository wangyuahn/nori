/**
 * The Markdown engine of the plugin: CommonMark, plus GitHub's tables, task lists, strikethrough and
 * autolinks, footnotes, highlighted code, and LaTeX formulas in every delimiter a model writes them in.
 *
 * Model output is untrusted, so raw HTML stays off, only http(s)/mailto links open in a new tab, and an
 * http(s) image is drawn as a link instead of being fetched on its own.
 */
import MarkdownIt from 'markdown-it';
import footnote from 'markdown-it-footnote';
import katex from 'katex';
import hljs from 'highlight.js/lib/common';
import clojure from 'highlight.js/lib/languages/clojure';
import cmake from 'highlight.js/lib/languages/cmake';
import dart from 'highlight.js/lib/languages/dart';
import dockerfile from 'highlight.js/lib/languages/dockerfile';
import elixir from 'highlight.js/lib/languages/elixir';
import erlang from 'highlight.js/lib/languages/erlang';
import fsharp from 'highlight.js/lib/languages/fsharp';
import gradle from 'highlight.js/lib/languages/gradle';
import groovy from 'highlight.js/lib/languages/groovy';
import haskell from 'highlight.js/lib/languages/haskell';
import julia from 'highlight.js/lib/languages/julia';
import latex from 'highlight.js/lib/languages/latex';
import lisp from 'highlight.js/lib/languages/lisp';
import nginx from 'highlight.js/lib/languages/nginx';
import ocaml from 'highlight.js/lib/languages/ocaml';
import powershell from 'highlight.js/lib/languages/powershell';
import protobuf from 'highlight.js/lib/languages/protobuf';
import scala from 'highlight.js/lib/languages/scala';
import scheme from 'highlight.js/lib/languages/scheme';
import vim from 'highlight.js/lib/languages/vim';

/** Languages the common bundle leaves out that turn up often enough in a coding agent's replies. */
const EXTRA_LANGUAGES = {
  clojure, cmake, dart, dockerfile, elixir, erlang, fsharp, gradle, groovy, haskell, julia, latex, lisp,
  nginx, ocaml, powershell, protobuf, scala, scheme, vim,
};
for (const [name, language] of Object.entries(EXTRA_LANGUAGES)) hljs.registerLanguage(name, language);

/** KaTeX never runs what a formula asks for (`\href`, `\includegraphics`, …) and never throws on bad input. */
const KATEX_OPTIONS = { throwOnError: false, strict: false, trust: false };

const DOLLAR = 0x24;
const BACKSLASH = 0x5c;
const OPEN_BRACKET = 0x5b;
const OPEN_PAREN = 0x28;
/** What makes `[ … ]` a formula rather than text in brackets. */
const LATEX_LIKE = /\\[a-zA-Z]|[_^]/;

function escapeHtml(value) {
  return value.replace(/[&<>"]/g, character => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[character]);
}

/**
 * One formula as HTML. A formula KaTeX cannot parse is shown as its source instead of failing.
 * A reply is drawn again with every chunk it receives, so each formula is laid out once.
 */
const laidOut = new Map();
export function renderMath(source, display) {
  const key = `${display ? 'block' : 'inline'}\n${source}`;
  const known = laidOut.get(key);
  if (known) return known;
  let html;
  try {
    html = katex.renderToString(source, { ...KATEX_OPTIONS, displayMode: display });
  } catch (reason) {
    const message = reason instanceof Error ? reason.message : String(reason);
    html = `<code class="math-error" title="${escapeHtml(message)}">${escapeHtml(source)}</code>`;
  }
  if (laidOut.size >= 2000) laidOut.clear();
  laidOut.set(key, html);
  return html;
}

/**
 * `\(…\)`, `\[…\]`, `$…$`, `$$…$$`, `\begin{env}…\end{env}` and `[…]` inside a paragraph. Runs
 * before the escape rule, which would otherwise turn `\[` and `\(` into plain brackets.
 */
function mathInline(state, silent) {
  const start = state.pos;
  const source = state.src;
  const max = state.posMax;
  const first = source.charCodeAt(start);
  // The formula is `source[from, to)`, followed by a closing marker that ends at `end`.
  let from = -1;
  let to = -1;
  let end = -1;
  let display = false;

  if (first === DOLLAR) {
    if (source.charCodeAt(start + 1) === DOLLAR) {
      const at = source.indexOf('$$', start + 2);
      if (at >= 0) { from = start + 2; to = at; end = at + 2; display = true; }
    } else {
      // Only what looks like a formula: `$5 and $10` is two prices, not math.
      if (isSpace(source.charAt(start + 1))) return false;
      for (let at = start + 1; at < max; at += 1) {
        if (source.charCodeAt(at) !== DOLLAR) continue;
        const before = source.charAt(at - 1);
        if (isSpace(before) || before === '\\' || /\d/.test(source.charAt(at + 1))) continue;
        from = start + 1;
        to = at;
        end = at + 1;
        break;
      }
    }
  } else if (first === BACKSLASH) {
    const second = source.charCodeAt(start + 1);
    if (second === OPEN_BRACKET || second === OPEN_PAREN) {
      const close = second === OPEN_BRACKET ? '\\]' : '\\)';
      const at = source.indexOf(close, start + 2);
      if (at >= 0) { from = start + 2; to = at; end = at + 2; display = second === OPEN_BRACKET; }
    } else {
      const open = /^\\begin\{([a-zA-Z*]+)\}/.exec(source.slice(start, max));
      if (open) {
        const close = `\\end{${open[1]}}`;
        const at = source.indexOf(close, start + open[0].length);
        // The environment is part of the formula, and KaTeX only takes the ones that align or number
        // lines in display mode.
        if (at >= 0) { from = start; to = at + close.length; end = to; display = true; }
      }
    }
  } else if (first === OPEN_BRACKET) {
    // Some models write a formula as `[ … ]`. Only what could not be plain text is taken: one with a
    // LaTeX command, a superscript or a subscript in it, and not the start of a link.
    const at = source.charAt(start + 1) === '^' ? -1 : source.indexOf(']', start + 1);
    if (at < 0) return false;
    const after = source.charAt(at + 1);
    if (after === '(' || after === '[' || after === ':') return false;
    const inner = source.slice(start + 1, at);
    if (inner.includes('[') || !LATEX_LIKE.test(inner)) return false;
    from = start + 1;
    to = at;
    end = at + 1;
    display = aloneOnItsLines(source, start, end);
  }

  if (end < 0 || end > max) return false;
  const content = source.slice(from, to);
  if (!content.trim()) return false;
  if (silent) return true;
  const token = state.push('math_inline', 'math', 0);
  token.markup = source.slice(start, from);
  token.content = content;
  token.meta = { display };
  state.pos = end;
  return true;
}

/**
 * `$$…$$` or `\[…\]` that opens a line, even with blank lines in between, which the paragraph rule
 * would split before the inline rule saw the pair.
 */
function mathBlock(state, startLine, endLine, silent) {
  const start = state.bMarks[startLine] + state.tShift[startLine];
  const source = state.src;
  const open = source.startsWith('$$', start) ? '$$' : source.startsWith('\\[', start) ? '\\[' : null;
  if (!open) return false;
  const close = open === '$$' ? '$$' : '\\]';

  const first = source.slice(start + open.length, state.eMarks[startLine]);
  const at = first.indexOf(close);
  let content;
  let lastLine = startLine;
  if (at >= 0) {
    // Text after the closing marker: an ordinary paragraph whose formulas the inline rule draws.
    if (first.slice(at + close.length).trim()) return false;
    content = first.slice(0, at);
  } else {
    const lines = [];
    for (let line = startLine + 1; line < endLine; line += 1) {
      const text = source.slice(state.bMarks[line] + state.tShift[line], state.eMarks[line]);
      const found = text.indexOf(close);
      if (found >= 0) {
        if (text.slice(found + close.length).trim()) return false;
        lines.push(text.slice(0, found));
        lastLine = line;
        break;
      }
      lines.push(text);
    }
    if (lastLine === startLine) return false;
    content = lines.join('\n');
  }
  if (!content.trim()) return false;
  if (silent) return true;

  state.line = lastLine + 1;
  const token = state.push('math_block', 'math', 0);
  token.block = true;
  token.markup = open;
  token.content = content;
  token.map = [startLine, state.line];
  return true;
}

function isSpace(character) {
  return character === '' || /\s/.test(character);
}

/** Whether nothing but whitespace is on the line before `start` and on the line after `end`. */
function aloneOnItsLines(source, start, end) {
  const before = source.slice(source.lastIndexOf('\n', start - 1) + 1, start);
  const lineEnd = source.indexOf('\n', end);
  const after = source.slice(end, lineEnd < 0 ? source.length : lineEnd);
  return !before.trim() && !after.trim();
}

const SAFE_LINK_PREFIX = /^(?:https?:\/\/|mailto:)/i;

function isAllowedLink(href) {
  const value = (href ?? '').trim();
  return SAFE_LINK_PREFIX.test(value) || value.startsWith('#');
}

/** Only http(s), mailto and in-page #anchors stay links; other targets become paired spans. */
function linkWhitelist(state) {
  const visit = tokens => {
    const openLinks = [];
    for (const token of tokens) {
      if (token.type === 'link_open') openLinks.push(token);
      else if (token.type === 'link_close') {
        const open = openLinks.pop();
        if (open && !isAllowedLink(open.attrGet('href'))) {
          open.tag = 'span';
          open.attrs = null;
          token.tag = 'span';
          token.attrs = null;
        }
      }
      if (token.children) visit(token.children);
    }
  };
  visit(state.tokens);
}

function addClass(token, name) {
  if (token.attrGet('class')?.split(' ').includes(name)) return;
  token.attrJoin('class', name);
}

/** `- [ ] todo` and `- [x] done` become checkboxes nobody can tick: the reply is a record, not a form. */
function taskLists(state) {
  const tokens = state.tokens;
  for (let index = 0; index + 2 < tokens.length; index += 1) {
    if (tokens[index].type !== 'list_item_open' || tokens[index + 1].type !== 'paragraph_open') continue;
    const inline = tokens[index + 2];
    const lead = inline.children?.[0];
    if (inline.type !== 'inline' || lead?.type !== 'text') continue;
    const mark = /^\[([ xX])\][ \t]+/.exec(lead.content);
    if (!mark) continue;
    lead.content = lead.content.slice(mark[0].length);
    const box = new state.Token('html_inline', '', 0);
    box.content = `<input class="task-checkbox" type="checkbox" disabled${mark[1] === ' ' ? '' : ' checked'}>`;
    inline.children.unshift(box);
    addClass(tokens[index], 'task-list-item');
    for (let parent = index - 1; parent >= 0; parent -= 1) {
      if (tokens[parent].type !== 'bullet_list_open' && tokens[parent].type !== 'ordered_list_open') continue;
      addClass(tokens[parent], 'contains-task-list');
      break;
    }
  }
}

/** A fenced block, highlighted when the language is one highlight.js knows. */
function highlight(code, language) {
  const name = language && hljs.getLanguage(language) ? language : '';
  const html = name ? hljs.highlight(code, { language: name, ignoreIllegals: true }).value : escapeHtml(code);
  return `<pre class="hljs"${name ? ` data-lang="${escapeHtml(name)}"` : ''}><code>${html}</code></pre>`;
}

/** A Markdown engine for model replies. */
export function createMarkdown() {
  const md = new MarkdownIt({ html: false, linkify: true, highlight });
  md.use(footnote);

  md.inline.ruler.before('escape', 'math_inline', mathInline);
  md.block.ruler.before('fence', 'math_block', mathBlock, { alt: ['paragraph', 'reference', 'blockquote', 'list'] });
  md.core.ruler.after('inline', 'task_lists', taskLists);
  md.core.ruler.after('inline', 'link_whitelist', linkWhitelist);

  md.renderer.rules.math_inline = (tokens, index) => renderMath(tokens[index].content, tokens[index].meta.display);
  md.renderer.rules.math_block = (tokens, index) => `${renderMath(tokens[index].content, true)}\n`;

  // The reply is not part of the page: web and mail links leave it, in-page anchors stay put, and an
  // http(s) image is a link instead of being fetched until the reader chooses to.
  md.renderer.rules.link_open = (tokens, index, options, env, renderer) => {
    const token = tokens[index];
    if (token.tag === 'a' && SAFE_LINK_PREFIX.test((token.attrGet('href') ?? '').trim())) {
      token.attrSet('target', '_blank');
      token.attrSet('rel', 'noopener noreferrer');
    }
    return renderer.renderToken(tokens, index, options);
  };
  md.renderer.rules.image = (tokens, index) => {
    const token = tokens[index];
    const source = token.attrGet('src') ?? '';
    const label = token.content || token.attrGet('title') || source;
    if (/^https?:\/\//i.test(source.trim())) {
      return `<a class="md-image" href="${escapeHtml(source)}" target="_blank" rel="noopener noreferrer">${escapeHtml(label)}</a>`;
    }
    return `<span class="md-image">${escapeHtml(label)}</span>`;
  };

  // A wide table scrolls on its own instead of stretching the whole reply.
  md.renderer.rules.table_open = () => '<div class="table-wrap"><table>';
  md.renderer.rules.table_close = () => '</table></div>';

  return md;
}
