// 回复里的代码框：认语言、上色、记住用户手动选的语言。
// 代码块开头标了语言（```rust）就按标的来；没标的按 Python 3 显示。
// 用户在代码框上改过语言，就按这段代码的内容记在这台设备的浏览器里（和外观设置一样不上传），下次打开还是改过的样子。
// 上色用 highlight.js，和 KaTeX 一样有代码框时才加载。
import { useEffect, useMemo, useState, useSyncExternalStore } from 'react';

/** 代码框里能选的语言；id 是 highlight.js 里的名字，'' 是纯文本（不上色） */
export const LANGS: { id: string; name: string }[] = [
  { id: 'python', name: 'Python 3' },
  { id: 'bash', name: 'Shell' },
  { id: 'javascript', name: 'JavaScript' },
  { id: 'typescript', name: 'TypeScript' },
  { id: 'json', name: 'JSON' },
  { id: 'xml', name: 'HTML / XML' },
  { id: 'css', name: 'CSS' },
  { id: 'sql', name: 'SQL' },
  { id: 'c', name: 'C' },
  { id: 'cpp', name: 'C++' },
  { id: 'java', name: 'Java' },
  { id: 'kotlin', name: 'Kotlin' },
  { id: 'swift', name: 'Swift' },
  { id: 'go', name: 'Go' },
  { id: 'rust', name: 'Rust' },
  { id: 'yaml', name: 'YAML' },
  { id: 'ini', name: 'TOML / INI' },
  { id: 'dockerfile', name: 'Dockerfile' },
  { id: 'powershell', name: 'PowerShell' },
  { id: 'latex', name: 'LaTeX' },
  { id: 'markdown', name: 'Markdown' },
  { id: 'diff', name: 'Diff' },
  { id: '', name: '纯文本' },
];

/** 没标语言的代码块按这个显示 */
export const DEFAULT_LANG = 'python';

const ALIAS: Record<string, string> = {
  py: 'python', python3: 'python', py3: 'python', ipython: 'python',
  sh: 'bash', shell: 'bash', zsh: 'bash', console: 'bash', shellsession: 'bash', terminal: 'bash',
  js: 'javascript', jsx: 'javascript', mjs: 'javascript', cjs: 'javascript', node: 'javascript',
  ts: 'typescript', tsx: 'typescript', mts: 'typescript',
  jsonc: 'json', json5: 'json',
  html: 'xml', htm: 'xml', svg: 'xml', vue: 'xml', xhtml: 'xml',
  scss: 'css', less: 'css',
  h: 'c', 'c++': 'cpp', cc: 'cpp', cxx: 'cpp', hpp: 'cpp', hh: 'cpp',
  kt: 'kotlin', kts: 'kotlin', golang: 'go', rs: 'rust', yml: 'yaml', toml: 'ini', docker: 'dockerfile',
  ps: 'powershell', ps1: 'powershell', pwsh: 'powershell', tex: 'latex', md: 'markdown', patch: 'diff',
  text: '', txt: '', plain: '', plaintext: '', output: '', log: '',
};

/** 代码块开头标的语言 → 代码框用的语言 id。没标返回 null（用默认）；认不出的原样返回（只显示名字，不上色） */
export function langOf(tag: string): string | null {
  const t = tag.trim().toLowerCase();
  if (!t) return null;
  return t in ALIAS ? ALIAS[t] : t;
}

export const langName = (id: string) => LANGS.find(l => l.id === id)?.name ?? id;

/** 代码内容的指纹：同一段代码换个会话、刷新页面都一样 */
export function codeKey(code: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < code.length; i++) h = Math.imul(h ^ code.charCodeAt(i), 0x01000193);
  return `${(h >>> 0).toString(36)}.${code.length.toString(36)}`;
}

// ---- 用户手动选的语言：按代码指纹存在 localStorage ----

const KEY = 'kite.codeLang';
/** 最多记这么多段，超了丢最早的 */
const MAX = 1000;
const listeners = new Set<() => void>();

function read(): Record<string, string> {
  try { const v = JSON.parse(localStorage.getItem(KEY) || '{}'); return v && typeof v === 'object' ? v : {}; } catch { return {}; }
}

let picks = read();

if (typeof window !== 'undefined') window.addEventListener('storage', e => { if (e.key === KEY) { picks = read(); listeners.forEach(f => f()); } });

/** 记住这段代码用 lang 显示；lang 和它本来的语言一样就不用记了 */
export function pickLang(code: string, lang: string, natural: string) {
  const k = codeKey(code);
  const next = { ...picks };
  delete next[k];
  if (lang !== natural) next[k] = lang;
  const keys = Object.keys(next);
  for (const old of keys.slice(0, Math.max(0, keys.length - MAX))) delete next[old];
  picks = next;
  try { localStorage.setItem(KEY, JSON.stringify(picks)); } catch { /* 无痕模式：这次打开有效 */ }
  listeners.forEach(f => f());
}

/** 这段代码要用的语言：手动选过的 > 开头标的 > 默认 */
export function useCodeLang(code: string, tag: string): { lang: string; natural: string } {
  const natural = langOf(tag) ?? DEFAULT_LANG;
  const k = codeKey(code);
  const picked = useSyncExternalStore(f => { listeners.add(f); return () => listeners.delete(f); }, () => picks[k]);
  return { lang: picked ?? natural, natural };
}

// ---- 代码字号：设置 › 外观 里改，和主题一样只存在这台设备上 ----

export type CodeSize = 'small' | 'medium' | 'large' | 'xlarge';
export const CODE_SIZES: { value: CodeSize; name: string; px: number }[] = [
  { value: 'small', name: '小', px: 12 },
  { value: 'medium', name: '标准', px: 14 },
  { value: 'large', name: '大', px: 16 },
  { value: 'xlarge', name: '特大', px: 18 },
];
const SIZE_KEY = 'kite.codeSize';
const sizeListeners = new Set<() => void>();

function readSize(): CodeSize {
  try { const v = localStorage.getItem(SIZE_KEY); if (CODE_SIZES.some(s => s.value === v)) return v as CodeSize; } catch { /* 无痕模式 */ }
  return 'medium';
}

let size = readSize();

/** 代码框的字号挂在 <html> 的 --code-size 上，styles.css 里的代码框用它 */
function applySize() {
  if (typeof document === 'undefined') return;
  document.documentElement.style.setProperty('--code-size', `${CODE_SIZES.find(s => s.value === size)!.px}px`);
}

applySize();
if (typeof window !== 'undefined') window.addEventListener('storage', e => {
  if (e.key === SIZE_KEY) { size = readSize(); applySize(); sizeListeners.forEach(f => f()); }
});

export function setCodeSize(v: CodeSize) {
  size = v;
  try { if (v === 'medium') localStorage.removeItem(SIZE_KEY); else localStorage.setItem(SIZE_KEY, v); } catch { /* 无痕模式 */ }
  applySize();
  sizeListeners.forEach(f => f());
}

export function useCodeSize(): CodeSize {
  return useSyncExternalStore(f => { sizeListeners.add(f); return () => sizeListeners.delete(f); }, () => size);
}

// ---- 上色 ----

type Hl = (code: string, lang: string) => string | null;
let hl: Promise<Hl> | undefined;
let ready: Hl | undefined;

function loadHl(): Promise<Hl> {
  return hl ??= import('./hl').then(m => (ready = m.highlight), e => { hl = undefined; throw e; });
}

/** 上过色的 HTML（已转义，可以直接塞进 innerHTML）；highlight.js 还没加载好、或这种语言不认识时返回 null，先按原文显示 */
export function useHighlight(code: string, lang: string): string | null {
  const [loaded, bump] = useState(0);
  useEffect(() => {
    if (ready || !lang) return;
    let live = true;
    loadHl().then(() => { if (live) bump(n => n + 1); }, () => {});
    return () => { live = false; };
  }, [lang]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  return useMemo(() => ready && lang ? ready(code, lang) : null, [code, lang, loaded]);
}
