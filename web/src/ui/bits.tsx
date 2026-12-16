import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { elapsed, fences, hue, level, md, project } from '../lib/format';
import { useTex } from '../lib/math';
import { useStore } from '../lib/store';
import { CodeBox } from './Code';

const P: Record<string, ReactNode> = {
  back: <path d="M15 5l-7 7 7 7" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />,
  down: <path d="M6.5 9.5l5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />,
  updown: <path d="M8 9.5l4-4 4 4M8 14.5l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />,
  chev: <path d="M9 5l7 7-7 7" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />,
  x: <path d="M6.5 6.5l11 11M17.5 6.5l-11 11" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" />,
  compose: <><path d="M12 4H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-6" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" /><path d="M17.5 3.5l3 3L12 15l-4 1 1-4z" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" /></>,
  plus: <path d="M12 5v14M5 12h14" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" />,
  up: <path d="M12 19V6M6 11.5L12 5.5l6 6" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" />,
  stop: <rect x="7" y="7" width="10" height="10" rx="2" fill="currentColor" />,
  read: <><path d="M7 3h7l5 5v13H7z" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" /><path d="M14 3v5h5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" /></>,
  edit: <path d="M16.5 4.5l3 3L9 18l-4 1 1-4z" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />,
  bash: <><rect x="3" y="4.5" width="18" height="15" rx="3" fill="none" stroke="currentColor" strokeWidth="1.8" /><path d="M7 10l3 2.5L7 15M12.5 15H17" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" /></>,
  search: <><circle cx="11" cy="11" r="6.5" fill="none" stroke="currentColor" strokeWidth="2" /><path d="M16 16l4.5 4.5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" /></>,
  globe: <><circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" strokeWidth="1.8" /><path d="M3.5 12h17M12 3.5c2.5 2.6 2.5 14.4 0 17M12 3.5c-2.5 2.6-2.5 14.4 0 17" fill="none" stroke="currentColor" strokeWidth="1.5" /></>,
  list: <path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />,
  tool: <path d="M14.5 6.5a4 4 0 0 0 5 5L12 19l-3-3 7.5-7.5a4 4 0 0 0-2-2zM9 16l-4.5 4.5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />,
  tray: <><path d="M4 13l2.5-8h11L20 13v6H4z" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" /><path d="M4 13h5a3 3 0 0 0 6 0h5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" /></>,
  bubble: <path d="M4 6.5A2.5 2.5 0 0 1 6.5 4h11A2.5 2.5 0 0 1 20 6.5v8a2.5 2.5 0 0 1-2.5 2.5H10l-4.5 3.5V17A2.5 2.5 0 0 1 4 14.5z" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />,
  clock: <><circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="2" /><path d="M12 7.5V12l3 2" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" /></>,
  gauge: <><path d="M4.5 16a8 8 0 1 1 15 0" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" /><path d="M12 15l3.5-5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" /><circle cx="12" cy="15.2" r="1.6" fill="currentColor" /></>,
  check: <><circle cx="12" cy="12" r="9.5" fill="none" stroke="currentColor" strokeWidth="1.6" /><path d="M7.5 12.5l3 3 6-6.5" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" /></>,
  hand: <path d="M12 3v9M8.5 5v8M15.5 5v8M5 9v6a6 6 0 0 0 6 6h1a6 6 0 0 0 6-6V8" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />,
  upload: <><path d="M12 15V4.5M7.5 9L12 4.5 16.5 9" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" /><path d="M4.5 14v4A1.5 1.5 0 0 0 6 19.5h12a1.5 1.5 0 0 0 1.5-1.5v-4" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" /></>,
  folder: <path d="M3.5 7A1.5 1.5 0 0 1 5 5.5h4.5l2 2.5H19A1.5 1.5 0 0 1 20.5 9.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />,
  gear: <><circle cx="12" cy="12" r="7.6" fill="none" stroke="currentColor" strokeWidth="3.2" strokeDasharray="2.75 1.72" /><circle cx="12" cy="12" r="6" fill="none" stroke="currentColor" strokeWidth="1.8" /><circle cx="12" cy="12" r="2.4" fill="none" stroke="currentColor" strokeWidth="1.8" /></>,
  // 外观：左半实心的圆（同 SF Symbols 的 circle.lefthalf.filled）
  appearance: <><circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="1.9" /><path d="M12 4a8 8 0 0 0 0 16z" fill="currentColor" /></>,
  spark: <path d="M12 3.5l1.9 5.6 5.6 1.9-5.6 1.9L12 18.5l-1.9-5.6L4.5 11l5.6-1.9z" fill="currentColor" />,
  trash: <path d="M4.5 6.5h15M9.5 6.5V4.5h5v2M6.5 6.5l1 13h9l1-13M10.5 10.5v5.5M13.5 10.5v5.5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />,
  person: <><circle cx="12" cy="8.5" r="3.8" fill="currentColor" /><path d="M4.5 20c.6-4 3.7-6.2 7.5-6.2s6.9 2.2 7.5 6.2z" fill="currentColor" /></>,
  laptop: <><rect x="5" y="5" width="14" height="10" rx="1.6" fill="none" stroke="currentColor" strokeWidth="2" /><path d="M2.5 18.5h19" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" /></>,
  phone: <><rect x="7" y="2.8" width="10" height="18.4" rx="2.6" fill="none" stroke="currentColor" strokeWidth="2" /><path d="M10.5 17.6h3" stroke="currentColor" strokeWidth="2" strokeLinecap="round" /></>,
  shrink: <path d="M4 9.5h5.5V4M20 9.5h-5.5V4M4 14.5h5.5V20M20 14.5h-5.5V20" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />,
  stack: <><path d="M12 3.5l8.5 4.5-8.5 4.5L3.5 8z" fill="currentColor" /><path d="M3.5 12l8.5 4.5 8.5-4.5M3.5 16l8.5 4.5 8.5-4.5" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" /></>,
  photo: <><rect x="3" y="5" width="18" height="14" rx="3" fill="none" stroke="currentColor" strokeWidth="1.8" /><circle cx="9" cy="10" r="1.8" fill="currentColor" /><path d="M4 17l5-5 4 4 3-3 4 4" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" /></>,
};

export type IconName = keyof typeof P;
export const Icon = ({ n }: { n: IconName }) => <svg className="ic" viewBox="0 0 24 24" aria-hidden="true">{P[n]}</svg>;

/** iOS 设置那种彩色圆角方块图标；c 是底色（CSS 颜色或变量） */
/** 小问号：电脑上鼠标放上去、手机上点一下，显示说明；点外面或按 Esc 收起。气泡相对最近的定位祖先（小节标题）铺开 */
export function Help({ label, children }: { label: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => { if (!ref.current?.contains(e.target as Node)) setOpen(false); };
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape') { e.stopPropagation(); setOpen(false); } };
    document.addEventListener('pointerdown', away);
    document.addEventListener('keydown', key, true);
    return () => { document.removeEventListener('pointerdown', away); document.removeEventListener('keydown', key, true); };
  }, [open]);
  return (
    <span className={`help ${open ? 'open' : ''}`} ref={ref}>
      <button type="button" className="help-q" aria-label={`${label}的说明`} aria-expanded={open} onClick={() => setOpen(o => !o)}>?</button>
      <span className="help-pop" role="tooltip">{children}</span>
    </span>
  );
}

export const Tile = ({ n, c }: { n: IconName; c: string }) => <span className="tile" style={{ backgroundColor: c }}><Icon n={n} /></span>;

export function toolIcon(name: string): IconName {
  if (name === 'Bash') return 'bash';
  if (name === 'Read') return 'read';
  if (['Edit', 'Write', 'MultiEdit', 'NotebookEdit'].includes(name)) return 'edit';
  if (['Grep', 'Glob'].includes(name)) return 'search';
  if (['WebFetch', 'WebSearch'].includes(name)) return 'globe';
  if (name === 'TodoWrite') return 'list';
  return 'tool';
}

export function Ring({ p, size = 22, stroke = 3, label = false }: { p: number; size?: number; stroke?: number; label?: boolean }) {
  const r = (size - stroke) / 2, c = 2 * Math.PI * r, col = level(p);
  return (
    <span className="ring-wrap">
      <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} aria-hidden="true">
        <circle cx={size / 2} cy={size / 2} r={r} fill="none" stroke="var(--fill2)" strokeWidth={stroke} />
        <circle cx={size / 2} cy={size / 2} r={r} fill="none" stroke={col} strokeWidth={stroke} strokeLinecap="round"
          strokeDasharray={`${c * p / 100} ${c}`} transform={`rotate(-90 ${size / 2} ${size / 2})`} />
      </svg>
      {label && <em>{p}</em>}
    </span>
  );
}

export const Mono = ({ cwd, size }: { cwd: string; size?: number }) => {
  const name = project(cwd);
  return <div className="mono-ic" style={{ background: hue(name), ...(size ? { width: size, height: size } : {}) }}>{name[0]?.toUpperCase()}</div>;
};

/** 从 from（毫秒）到现在过了多久，每秒走一下 */
export function Elapsed({ from }: { from: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const h = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(h);
  }, []);
  return <span className="num">{elapsed(from, now)}</span>;
}

/** 对话底部的“正在干活”，带上这一轮已经干了多久 */
export const Working = ({ from }: { from?: number | null }) => (
  <div className="m-now"><div className="spin" />Claude 正在干活…{from ? <span className="m-took">已经 <Elapsed from={from} /></span> : null}</div>
);

export const Edges = () => <><div className="edge top" /><div className="edge bottom" /></>;

export function Sheet({ title, sub, onClose, children }: { title: string; sub?: string; onClose: () => void; children: ReactNode }) {
  return (
    <>
      <div className="dim" onClick={onClose} />
      <div className="sheet glass thick" role="dialog" aria-label={title}>
        <div className="grab" />
        <div className="sheet-h"><h2>{title}{sub && <span className="sub">{sub}</span>}</h2>
          <button className="xbtn" onClick={onClose} aria-label="关闭"><Icon n="x" /></button></div>
        <div className="sheet-body">{children}</div>
      </div>
    </>
  );
}

/** Markdown 正文；有公式时用 KaTeX 渲染，``` 代码块放进代码框 */
export function Md({ text, className }: { text: string; className: string }) {
  // 公式里的自定义宏按当前会话的目录找
  const cwd = useStore(s => (s.open ? s.sessions[s.open.sid]?.cwd : undefined)) ?? '';
  const tex = useTex(text, cwd);
  const parts = useMemo(() => fences(text), [text]);
  const htmls = useMemo(() => parts.map(p => p.code ? '' : md(p.text, tex)), [parts, tex]);
  if (parts.length === 1) return <div className={className} dangerouslySetInnerHTML={{ __html: htmls[0] }} />;
  return (
    <div className={className}>
      {parts.map((p, i) => p.code
        ? <CodeBox key={i} code={p.text} tag={p.lang} />
        : htmls[i] && <div key={i} className="md-part" dangerouslySetInnerHTML={{ __html: htmls[i] }} />)}
    </div>
  );
}
