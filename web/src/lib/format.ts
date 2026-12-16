// 时间、数字、颜色这些小工具

export function ago(ms: number, now = Date.now()): string {
  const s = Math.max(0, (now - ms) / 1000);
  if (s < 60) return '刚刚';
  if (s < 3600) return `${Math.floor(s / 60)} 分钟前`;
  if (s < 86400) return `${Math.floor(s / 3600)} 小时前`;
  const d = new Date(ms), t = new Date(now);
  const y = new Date(t); y.setDate(t.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return '昨天';
  return `${d.getMonth() + 1}月${d.getDate()}日`;
}

/** 侧栏里每个会话后面的短时间：刚刚 / 5 分钟 / 3 小时 / 昨天 / 3 天 / 12/7 / 2025/12/7 */
export function short(ms: number, now = Date.now()): string {
  const s = Math.max(0, (now - ms) / 1000);
  if (s < 60) return '刚刚';
  if (s < 3600) return `${Math.floor(s / 60)} 分钟`;
  const d = new Date(ms), t = new Date(now);
  if (d.toDateString() === t.toDateString()) return `${Math.floor(s / 3600)} 小时`;
  const days = Math.round((new Date(t.toDateString()).getTime() - new Date(d.toDateString()).getTime()) / 86400e3);
  if (days === 1) return '昨天';
  if (days < 7) return `${days} 天`;
  const md = `${d.getMonth() + 1}/${d.getDate()}`;
  return d.getFullYear() === t.getFullYear() ? md : `${d.getFullYear()}/${md}`;
}

/** 完整时间，鼠标悬停时看：2026年12月15日 09:44 */
export function stamp(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日 ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

export function until(iso: string, now = Date.now()): string {
  const t = Date.parse(iso);
  if (!t) return '';
  const m = Math.round((t - now) / 60000);
  if (m <= 0) return '马上重置';
  if (m < 60) return `${m} 分钟后重置`;
  if (m < 24 * 60) return `${Math.floor(m / 60)} 小时 ${m % 60} 分后重置`;
  const d = new Date(t);
  const w = '日一二三四五六'[d.getDay()];
  return `周${w} ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')} 重置`;
}

/** 干了多久：12 秒 / 3 分 05 秒 / 1 小时 20 分 */
export function elapsed(from: number, now = Date.now()): string {
  const s = Math.max(0, Math.floor((now - from) / 1000));
  if (s < 60) return `${s} 秒`;
  if (s < 3600) return `${Math.floor(s / 60)} 分 ${String(s % 60).padStart(2, '0')} 秒`;
  return `${Math.floor(s / 3600)} 小时 ${Math.floor(s % 3600 / 60)} 分`;
}

export const kTok = (n?: number | null) => n == null ? '—' : n >= 1e6 ? `${(n / 1e6).toFixed(n % 1e6 ? 1 : 0)}M` : `${(n / 1000).toFixed(n >= 1e5 ? 0 : 1).replace(/\.0$/, '')}k`;

export const pct = (used?: number | null, total?: number | null) => used && total ? Math.min(100, Math.round(used / total * 100)) : 0;

/** 用量越高越醒目：平时用文字色，75% 起橙色，90% 起红色 */
export const level = (p: number) => p >= 90 ? 'var(--red)' : p >= 75 ? 'var(--orange)' : 'var(--label)';
/** 同上，但用作文字颜色：橙、红原色当文字太浅，换加深的版本 */
export const levelText = (p: number) => p >= 90 ? 'var(--red-text)' : p >= 75 ? 'var(--orange-text)' : 'var(--label)';

const HUES = ['#5E5CE6', '#FF9F0A', '#30B0C7', '#34C759', '#FF375F', '#AF52DE', '#0A84FF', '#A2845E'];
export function hue(s: string): string {
  let h = 0;
  for (const c of s) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return HUES[h % HUES.length];
}

export const project = (cwd: string) => cwd.split('/').filter(Boolean).pop() || cwd || '?';

/** 把公式源码渲染成 HTML；display = 独占一行的公式 */
export type Tex = (src: string, display: boolean) => string;

// 公式写法：$$…$$ 与 \[…\] 独占一行，$…$ 与 \(…\) 在行内。
// $…$ 两头紧贴内容、右边不跟字母数字，这样 $HOME、$5 和 $10 之类不会被当成公式
const DISPLAY = /\$\$([\s\S]+?)\$\$|\\\[([\s\S]+?)\\\]/g;
const INLINE = /\\\((.+?)\\\)|(?<![\\$\w])\$(?![\s$])([^$\n]*?[^\s\\$])\$(?![\w$])/g;
const CODE_SPAN = /`[^`\n]+`/g;

/** 一段正文，或一个 ``` 代码块（lang 是开头标的语言，没标是 ''；没写完的代码块也算） */
export type Part = { code: false; text: string } | { code: true; lang: string; text: string };

/** 按 ``` 把正文和代码块分开；语言名允许 c++、c#、objective-c 这类写法 */
export function fences(src: string): Part[] {
  const out: Part[] = [];
  const re = /```([\w+#.-]*)[ \t]*\n?/g;
  let at = 0, open: string | null = null, m: RegExpExecArray | null;
  while ((m = re.exec(src))) {
    const text = src.slice(at, m.index);
    if (open === null) { out.push({ code: false, text }); open = m[1]; }
    else { out.push({ code: true, lang: open, text: text.replace(/\n$/, '') }); open = null; }
    at = m.index + m[0].length;
  }
  const rest = src.slice(at);
  out.push(open === null ? { code: false, text: rest } : { code: true, lang: open, text: rest.replace(/\n$/, '') });
  return out;
}

/** 正文（代码块以外）里有没有公式：有才去加载 KaTeX */
export function hasMath(src: string): boolean {
  return fences(src).some(p => {
    if (p.code) return false;
    const t = p.text.replace(CODE_SPAN, '');
    return new RegExp(DISPLAY.source).test(t) || new RegExp(INLINE.source).test(t);
  });
}

/** 表格的分隔行 `|---|:--:|--:|`：返回每列的对齐方式（'' / 'c' / 'r'），不是分隔行返回 null */
function tableAligns(line: string): string[] | null {
  const t = line.trim();
  if (!t.includes('|') || !/^\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?$/.test(t)) return null;
  return t.replace(/^\|/, '').replace(/\|$/, '').split('|').map(c => {
    c = c.trim();
    return c.endsWith(':') ? (c.startsWith(':') ? 'c' : 'r') : '';
  });
}

/** 表格一行切成 n 格。先按每个 `|` 切；格数对不上（比如正文里有 `||x||`），
 *  改成只在两边都有空格的 `|` 处切；还不对就按前一种补齐或截断 */
function tableCells(line: string, n: number): string[] {
  const t = line.trim().replace(/^\|/, '').replace(/(?<!\\)\|$/, '');
  let cells = t.split(/(?<!\\)\|/);
  if (cells.length !== n) {
    const loose = t.split(/(?<=\s)\|(?=\s)/);
    if (loose.length === n) cells = loose;
  }
  cells = cells.slice(0, n);
  while (cells.length < n) cells.push('');
  return cells.map(c => c.trim().replace(/\\\|/g, '|'));
}

/** 很小的 Markdown：先转义，再处理代码块、标题、列表、表格、段落、行内代码、粗体、链接、公式。
 *  tex 还没加载时公式先按源码显示 */
export function md(src: string, tex?: Tex): string {
  const esc = (s: string) => s.replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]!));
  // 行内代码和公式先换成占位符，免得被转义或被粗体、列表规则改掉
  const held: string[] = [];
  const hold = (html: string) => `\u0000${held.push(html) - 1}\u0000`;
  const math = (body: string, display: boolean) => {
    const s = body.trim();
    const html = tex ? tex(s, display) : `<span class="tex">${esc(s)}</span>`;
    return display ? `<span class="md-math">${html}</span>` : html;
  };
  const restore = (s: string) => s.replace(/\u0000(\d+)\u0000/g, (_, i) => held[+i]);
  const inline = (s: string) => restore(esc(s)
    .replace(/\*\*([^*\n]+)\*\*/g, '<b>$1</b>')
    .replace(/\[([^\]\n]+)\]\((https?:\/\/[^)\s]+)\)/g, '<a href="$2" target="_blank" rel="noreferrer">$1</a>'));
  const out: string[] = [];
  fences(src).forEach(p => {
    if (p.code) { out.push(`<pre><code>${esc(p.text)}</code></pre>`); return; }
    const part = p.text
      .replace(CODE_SPAN, c => hold(`<code>${esc(c.slice(1, -1))}</code>`))
      .replace(DISPLAY, (_, a, b) => hold(math(a ?? b, true)))
      .replace(INLINE, (_, a, b) => hold(math(a ?? b, false)))
      .replace(/\\\$/g, () => hold('$'));
    let para: string[] = [];
    let list: { tag: 'ul' | 'ol'; items: string[] } | null = null;
    const flushPara = () => { if (para.length) out.push(`<p>${para.map(inline).join('<br>')}</p>`); para = []; };
    const flushList = () => { if (list) out.push(`<${list.tag}>${list.items.map(x => `<li>${inline(x)}</li>`).join('')}</${list.tag}>`); list = null; };
    const lines = part.split('\n');
    for (let j = 0; j < lines.length; j++) {
      const line = lines[j];
      const aligns = line.includes('|') ? tableAligns(lines[j + 1] ?? '') : null;
      if (aligns) {
        flushPara(); flushList();
        const n = aligns.length;
        const row = (l: string, tag: 'th' | 'td') =>
          `<tr>${tableCells(l, n).map((c, k) => `<${tag}${aligns[k] ? ` class="${aligns[k]}"` : ''}>${inline(c)}</${tag}>`).join('')}</tr>`;
        let body = '';
        for (j += 2; j < lines.length && lines[j].trim() && lines[j].includes('|'); j++) body += row(lines[j], 'td');
        j--;
        out.push(`<div class="md-table"><table><thead>${row(line, 'th')}</thead>${body && `<tbody>${body}</tbody>`}</table></div>`);
        continue;
      }
      const h = /^#{1,6}\s+(.*)/.exec(line);
      const ul = /^\s*[-*•]\s+(.*)/.exec(line);
      const ol = /^\s*\d+[.)]\s+(.*)/.exec(line);
      if (!line.trim()) { flushPara(); flushList(); }
      else if (/^\s*\u0000\d+\u0000\s*$/.test(line) && held[+line.trim().slice(1, -1)].startsWith('<span class="md-math">')) {
        flushPara(); flushList(); out.push(`<div class="md-block">${restore(line.trim())}</div>`);
      }
      else if (h) { flushPara(); flushList(); out.push(`<div class="md-h">${inline(h[1])}</div>`); }
      else if (ul || ol) {
        flushPara();
        const tag = ul ? 'ul' : 'ol';
        if (list && list.tag !== tag) flushList();
        if (!list) list = { tag, items: [] };
        list.items.push((ul ?? ol)![1]);
      } else { flushList(); para.push(line); }
    }
    flushPara(); flushList();
  });
  return out.join('');
}
