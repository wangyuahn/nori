import { useEffect, useImperativeHandle, useRef, type RefObject } from 'react';

export interface CaretInfo {
  line: number;
  col: number;
  selected: number;
}

export interface ContextEditorHandle {
  getText(): string;
  setText(text: string, opts?: { scroll?: 'top' | 'bottom' | 'preserve'; focus?: boolean; caret?: 'start' | 'end' }): void;
  focus(): void;
}

export interface ContextEditorProps {
  handleRef: RefObject<ContextEditorHandle | null>;
  wrap: boolean;
  onEdit: () => void;
  onCaretInfo: (info: CaretInfo | null) => void;
}

/**
 * Line-block plain text editor backed by native contenteditable.
 *
 * A single giant <textarea> is unusable for Chinese IME on large contexts: Blink's native
 * textarea composition path scales superlinearly with document size (measured ~0.84s median
 * per pinyin keystroke on a 1.5MB transcript, up to 1.5s, whereas plain ASCII insertion stays
 * ~16ms). One <div> row per logical line plus `content-visibility: auto` lets Blink lay out only
 * visible rows, cutting 1.5MB preedit updates to ~33ms while keeping native IME, selection,
 * clipboard and undo behavior on the real DOM.
 */
export function ContextEditor({ handleRef, wrap, onEdit, onCaretInfo }: ContextEditorProps) {
  const rootRef = useRef<HTMLDivElement>(null);
  const onEditRef = useRef(onEdit);
  onEditRef.current = onEdit;
  const onCaretInfoRef = useRef(onCaretInfo);
  onCaretInfoRef.current = onCaretInfo;
  const composingRef = useRef(false);
  const caretRafRef = useRef<number | null>(null);

  useImperativeHandle(handleRef, () => ({
    getText: () => (rootRef.current ? serializeRows(rootRef.current) : ''),
    setText: (text: string, opts?: { scroll?: 'top' | 'bottom' | 'preserve'; focus?: boolean; caret?: 'start' | 'end' }) => {
      const root = rootRef.current;
      if (!root) return;
      const prevScroll = root.scrollTop;
      root.replaceChildren(buildRowsFragment(text));
      if (opts?.scroll === 'top') root.scrollTop = 0;
      else if (opts?.scroll === 'preserve') root.scrollTop = prevScroll;
      else root.scrollTop = root.scrollHeight;
      if (opts?.focus !== false) {
        root.focus({ preventScroll: true });
        if (opts?.caret === 'start') placeCaretAtStart(root);
        else placeCaretAtEndOfLastLine(root);
      }
      onCaretInfoRef.current(caretInfo(root));
    },
    focus: () => rootRef.current?.focus(),
  }), []);

  useEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    const scheduleCaret = () => {
      if (composingRef.current || caretRafRef.current !== null) return;
      caretRafRef.current = requestAnimationFrame(() => {
        caretRafRef.current = null;
        onCaretInfoRef.current(caretInfo(root));
      });
    };
    const onInput = () => {
      onEditRef.current();
      scheduleCaret();
    };
    const onCompositionStart = () => { composingRef.current = true; };
    const onCompositionEnd = () => {
      composingRef.current = false;
      onEditRef.current();
      scheduleCaret();
    };
    const onSelectionChange = () => {
      const sel = window.getSelection();
      if (sel && sel.anchorNode && root.contains(sel.anchorNode)) scheduleCaret();
    };
    const onPaste = (event: ClipboardEvent) => {
      if (!event.clipboardData) return;
      event.preventDefault();
      const text = event.clipboardData.getData('text/plain');
      if (!text) return;
      document.execCommand('insertText', false, text);
    };

    root.addEventListener('input', onInput);
    root.addEventListener('compositionstart', onCompositionStart);
    root.addEventListener('compositionend', onCompositionEnd);
    root.addEventListener('paste', onPaste);
    document.addEventListener('selectionchange', onSelectionChange);
    return () => {
      root.removeEventListener('input', onInput);
      root.removeEventListener('compositionstart', onCompositionStart);
      root.removeEventListener('compositionend', onCompositionEnd);
      root.removeEventListener('paste', onPaste);
      document.removeEventListener('selectionchange', onSelectionChange);
      if (caretRafRef.current !== null) {
        cancelAnimationFrame(caretRafRef.current);
        caretRafRef.current = null;
      }
    };
  }, []);

  return <div
    ref={rootRef}
    className={`context-editor context-ce${wrap ? ' wrap-soft' : ''}`}
    contentEditable
    suppressContentEditableWarning
    role="textbox"
    aria-multiline="true"
    aria-label="上下文文件内容"
    spellCheck={false}
  />;
}

function buildRowsFragment(text: string): DocumentFragment {
  const frag = document.createDocumentFragment();
  for (const line of text.split('\n')) {
    const row = document.createElement('div');
    row.className = 'context-ce-line';
    // Never insert zero-width characters: empty lines keep height via CSS min-height, and a native
    // <br> placeholder that Blink may add is ignored by serializeBlockText.
    row.textContent = line;
    frag.appendChild(row);
  }
  return frag;
}

function placeCaretAtStart(root: HTMLElement) {
  const sel = window.getSelection();
  if (!sel || root.childNodes.length === 0) return;
  const first = root.childNodes[0];
  const range = document.createRange();
  range.selectNodeContents(first);
  range.collapse(true);
  sel.removeAllRanges();
  sel.addRange(range);
}

function placeCaretAtEndOfLastLine(root: HTMLElement) {
  const sel = window.getSelection();
  if (!sel || root.childNodes.length === 0) return;
  const last = root.childNodes[root.childNodes.length - 1];
  const range = document.createRange();
  range.selectNodeContents(last);
  range.collapse(false);
  sel.removeAllRanges();
  sel.addRange(range);
}

/** Text of one logical line / block. A single trailing layout <br> never encodes a logical newline. */
function serializeBlockText(node: Node): string {
  if (node.nodeType === Node.TEXT_NODE) return node.nodeValue || '';
  if (node.nodeType !== Node.ELEMENT_NODE) return '';
  if (node.nodeName === 'BR') return '\n';
  let out = '';
  const visit = (n: Node) => {
    if (n.nodeType === Node.TEXT_NODE) out += n.nodeValue || '';
    else if (n.nodeName === 'BR') out += '\n';
    else n.childNodes.forEach(visit);
  };
  node.childNodes.forEach(visit);
  if (out.endsWith('\n')) out = out.slice(0, -1);
  return out;
}

/** Serialize direct children of the editor root into exact text joined by '\n'. */
export function serializeRows(root: HTMLElement): string {
  const parts: string[] = [];
  for (const child of Array.from(root.childNodes)) {
    if (child.nodeName === 'BR' && child.parentNode === root) parts.push('');
    else parts.push(serializeBlockText(child));
  }
  return parts.join('\n');
}

function caretInfo(root: HTMLElement): CaretInfo | null {
  const sel = window.getSelection();
  if (!sel || sel.rangeCount === 0 || !sel.anchorNode || !root.contains(sel.anchorNode)) return null;
  let top: Node = sel.anchorNode;
  while (top.parentNode && top.parentNode !== root) top = top.parentNode;
  if (top.parentNode !== root) return null;

  let line = 1;
  for (let n = top.previousSibling; n; n = n.previousSibling) line++;

  let col = 1;
  try {
    const r = document.createRange();
    r.selectNodeContents(top);
    const maxOffset = sel.anchorNode.nodeType === Node.TEXT_NODE
      ? (sel.anchorNode.nodeValue || '').length
      : sel.anchorNode.childNodes.length;
    r.setEnd(sel.anchorNode, Math.min(sel.anchorOffset, maxOffset));
    col = r.toString().length + 1;
  } catch { /* leave default col */ }

  const selected = sel.isCollapsed ? 0 : sel.toString().length;
  return { line, col, selected };
}
