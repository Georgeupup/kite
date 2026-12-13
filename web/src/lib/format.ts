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

/** 很小的 Markdown：先转义，再处理代码块、标题、列表、段落、行内代码、粗体、链接 */
export function md(src: string): string {
  const esc = (s: string) => s.replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]!));
  const inline = (s: string) => esc(s)
    .replace(/`([^`\n]+)`/g, '<code>$1</code>')
    .replace(/\*\*([^*\n]+)\*\*/g, '<b>$1</b>')
    .replace(/\[([^\]\n]+)\]\((https?:\/\/[^)\s]+)\)/g, '<a href="$2" target="_blank" rel="noreferrer">$1</a>');
  const out: string[] = [];
  src.split(/```[\w-]*\n?/).forEach((part, i) => {
    if (i % 2) { out.push(`<pre><code>${esc(part.replace(/\n$/, ''))}</code></pre>`); return; }
    let para: string[] = [];
    let list: { tag: 'ul' | 'ol'; items: string[] } | null = null;
    const flushPara = () => { if (para.length) out.push(`<p>${para.map(inline).join('<br>')}</p>`); para = []; };
    const flushList = () => { if (list) out.push(`<${list.tag}>${list.items.map(x => `<li>${inline(x)}</li>`).join('')}</${list.tag}>`); list = null; };
    for (const line of part.split('\n')) {
      const h = /^#{1,6}\s+(.*)/.exec(line);
      const ul = /^\s*[-*•]\s+(.*)/.exec(line);
      const ol = /^\s*\d+[.)]\s+(.*)/.exec(line);
      if (!line.trim()) { flushPara(); flushList(); }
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
