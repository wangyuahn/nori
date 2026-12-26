import assert from 'node:assert/strict';
import test from 'node:test';
import { createMarkdown } from '../src/markdown.js';

const md = createMarkdown();
const render = text => md.render(text);
const count = (html, pattern) => html.split(pattern).length - 1;

/** The reply in the screenshot: formulas in `\[…\]` and `\(…\)` in the middle of sentences. */
const geometry = `连接 (AC)。因为 (AB) 是直径，所以
\\[ \\angle ACB=90^\\circ . \\]

由 \\( \\angle DCB=45^\\circ \\)，点 (D) 的位置有两种情况：

**情况一：(CD) 在 \\(\\angle ACB\\) 内**

此时
\\[ \\angle ACD=90^\\circ-45^\\circ=45^\\circ . \\] 在 \\(\\triangle ACD\\) 中，由余弦定理：[
AD^2=AC^2+CD^2-2\\cdot AC\\cdot CD\\cos45^\\circ
=8^2+(6\\sqrt2)^2-2\\cdot8\\cdot6\\sqrt2\\cdot\\frac{\\sqrt2}{2} =64+72-96=40. ]

所以：[ \\boxed{BC=4} \\text{或} 20} ]

若题目原图明确 (D) 在 \\(\\angle ACB\\) 内，则取 \\(\\boxed{4}\\)；若 (D) 在 \\(\\angle ACB\\) 外，则取
\\(\\boxed{20}\\)。文字条件本身不能唯一确定。`;

test('the reply from the screenshot is all formulas, none left as source', () => {
  const html = render(geometry);
  // Eleven formulas; the model's stray `}` in `\boxed{BC=4} \text{或} 20}` is the one KaTeX refuses.
  assert.equal(count(html, 'class="katex"'), 10);
  assert.equal(count(html, 'katex-error'), 1);
  // What the reader sees: no formula source left outside KaTeX's hidden annotation of it.
  const visible = html.replace(/<annotation[\s\S]*?<\/annotation>/g, '').replace(/<[^>]*>/g, '');
  assert.ok(!visible.includes('\\[') && !visible.includes('\\(') && !visible.includes('\\angle'), visible);
  assert.ok(html.includes('情况一') && html.includes('<strong>'));
});

test('every prefix of a streaming reply renders', () => {
  for (let length = 0; length <= geometry.length; length += 7) assert.doesNotThrow(() => render(geometry.slice(0, length)));
});

test('each delimiter is a formula', () => {
  assert.match(render('$a+b$'), /<span class="katex">/);
  assert.ok(!render('$a+b$').includes('katex-display'));
  for (const source of ['$$a+b$$', '\\[a+b\\]', '\\begin{aligned}a&=b\\\\c&=d\\end{aligned}']) {
    const html = render(source);
    assert.equal(count(html, 'katex-display'), 1, source);
    assert.ok(!html.includes(source), source);
  }
  assert.match(render('\\(a+b\\)'), /<span class="katex">/);
  assert.equal(count(render('text \\(x\\) and \\[y\\] more'), 'class="katex"'), 2);
});

test('a formula that opens a line can hold blank lines', () => {
  const html = render('$$\na = b\n\nc = d\n$$');
  assert.equal(count(html, 'katex-display'), 1);
  assert.ok(!html.includes('<p>'));
});

test('two formulas on one line are two formulas', () => {
  assert.equal(count(render('\\[a\\] and \\[b\\]'), 'class="katex"'), 2);
});

test('prices and code are not formulas', () => {
  assert.ok(!render('It costs $5 and $10 in total.').includes('katex'));
  assert.ok(!render('It costs $5, or $ 10.').includes('katex'));
  assert.ok(!render('Use `$x$` or `$$y$$` here.').includes('katex'));
  assert.ok(!render('    $x$ is indented code\n').includes('katex'));
  assert.ok(render('\\$5 and \\$10').includes('$5 and $10'));
});

test('a formula KaTeX cannot parse shows its source', () => {
  const html = render('$\\frac{1}{$');
  assert.doesNotThrow(() => render('$\\frac{1}{$'));
  assert.ok(html.includes('katex-error') || html.includes('math-error'));
});

test('code is highlighted when the language is known and escaped when it is not', () => {
  const rust = render('```rust\nfn main() { let x = 1; }\n```');
  assert.match(rust, /<pre class="hljs" data-lang="rust"><code>/);
  assert.match(rust, /hljs-keyword/);
  assert.ok(render('```unknown-lang\n<b> & "x" $y$\n```').includes('&lt;b&gt; &amp; &quot;x&quot; $y$'));
});

test('GitHub additions: tables, task lists, strikethrough, autolinks, footnotes', () => {
  assert.match(render('| a | b |\n| :- | -: |\n| 1 | 2 |'), /<div class="table-wrap"><table>[\s\S]*<th style="text-align:left">a<\/th>/);
  const tasks = render('- [ ] todo\n- [x] done');
  assert.equal(count(tasks, 'type="checkbox" disabled'), 2);
  assert.equal(count(tasks, 'checked'), 1);
  assert.match(tasks, /<ul class="contains-task-list">/);
  assert.match(tasks, /<li class="task-list-item">/);
  assert.match(render('~~old~~'), /<s>old<\/s>/);
  assert.match(render('see https://example.org/x'), /<a href="https:\/\/example.org\/x" target="_blank" rel="noopener noreferrer">/);
  assert.match(render('note[^1]\n\n[^1]: the note'), /class="footnote-ref"[\s\S]*class="footnotes"/);
});

test('model output cannot run or phone home', () => {
  const html = render('<script>alert(1)</script>\n\n![alt](https://evil.example/pixel.png)\n\n[click](javascript:alert(1))\n\n[x](data:text/html;base64,PHNjcmlwdD4=)');
  assert.ok(!html.includes('<script>') && !html.includes('<img'));
  assert.match(html, /<a class="md-image" href="https:\/\/evil.example\/pixel.png" target="_blank" rel="noopener noreferrer">alt<\/a>/);
  assert.ok(!/<a[^>]*href="(?:javascript|data):/.test(html), html);
});

test('web and mailto links render as safe external anchors and # anchors stay in page', () => {
  for (const [markdown, href] of [
    ['[web](https://example.com/a?b=1)', 'https://example.com/a?b=1'],
    ['[http](http://example.com)', 'http://example.com'],
    ['[mail](mailto:dev@example.com)', 'mailto:dev@example.com'],
    ['[upper](HTTPS://EXAMPLE.COM/Path)', 'HTTPS://EXAMPLE.COM/Path'],
    ['<https://example.org/auto>', 'https://example.org/auto'],
  ]) {
    const html = render(markdown);
    assert.ok(html.includes(`<a href="${href}" target="_blank" rel="noopener noreferrer">`), html);
    assert.equal(count(html, '<a '), count(html, '</a>'), html);
  }
  const anchor = render('[anchor](#section-2)');
  assert.match(anchor, /<a href="#section-2">anchor<\/a>/);
  assert.ok(!anchor.includes('target='), anchor);
});

test('relative file links render as spans without href or target', () => {
  for (const target of ['src/main.rs', './docs/readme.md', '/docs/readme.md', '../README.md']) {
    const html = render(`[打开文件](${target})`);
    assert.ok(!html.includes('<a '), html);
    assert.ok(!html.includes(`href="${target}"`), html);
    assert.ok(!html.includes('href=') && !html.includes('target="_blank"'), html);
    assert.ok(html.includes('<span>打开文件</span>'), html);
    assert.equal(count(html, '<span'), count(html, '</span>'), html);
  }
});

test('only http(s) images wrap in a link; data, file and relative images render without href', () => {
  for (const source of ['https://example.com/a.png', 'http://example.com/a.png', 'HTTP://example.com/a.png']) {
    const html = render(`![图](${source})`);
    assert.match(html, /<a class="md-image" href="[^"]+" target="_blank" rel="noopener noreferrer">图<\/a>/, html);
  }
  const permissive = createMarkdown();
  permissive.validateLink = () => true;
  for (const source of ['data:image/png;base64,iVBORw0KGgo=', 'file:///etc/passwd.png', './img/logo.png']) {
    const html = permissive.render(`![图](${source})`);
    assert.ok(!html.includes(`href="${source}"`), html);
    assert.ok(!html.includes('href=') && !html.includes('target="_blank"'), html);
    assert.ok(!html.includes('<img'), html);
    assert.ok(html.includes('<span class="md-image">图</span>'), html);
  }
});

test('non-whitelisted link schemes become paired spans with their label text', () => {
  for (const target of [
    'smb://server/share',
    'search-ms:query=nori',
    'ms-settings:display',
    'C:/Users/alice/notes.txt',
    'C:\\Users\\alice\\notes.txt',
    'javascript:alert(1)',
    'VBScript:msgbox(1)',
    'data:text/html;base64,PHNjcmlwdD4=',
  ]) {
    const html = render(`[link text](${target})`);
    assert.ok(!html.includes('<a '), `${target}: ${html}`);
    assert.ok(!html.includes('href='), `${target}: ${html}`);
    assert.ok(html.includes('link text'), `${target}: ${html}`);
    assert.equal(count(html, '<span'), count(html, '</span>'), html);
    assert.equal(count(html, '<a'), count(html, '</a>'), html);

    const permissive = createMarkdown();
    permissive.validateLink = () => true;
    const parsed = permissive.render(`[link text](${target})`);
    assert.ok(parsed.includes('<span>link text</span>'), `${target}: ${parsed}`);
    assert.ok(!parsed.includes('href='), `${target}: ${parsed}`);
    assert.equal(count(parsed, '<span'), count(parsed, '</span>'), parsed);
  }
});

test('blocked links nested in emphasis or alongside safe links stay balanced', () => {
  const html = render('**[bad](smb://host/share)** and [good](https://example.com) and [again](#top) and [file](src/main.rs)');
  assert.equal(count(html, '<span'), count(html, '</span>'), html);
  assert.equal(count(html, '<a '), count(html, '</a>'), html);
  assert.ok(html.includes('<strong><span>bad</span></strong>'), html);
  assert.equal(count(html, 'target="_blank" rel="noopener noreferrer"'), 1, html);
});
