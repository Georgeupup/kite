import type { ReactNode } from 'react';
import { hue, level, project } from '../lib/format';

const P: Record<string, ReactNode> = {
  back: <path d="M15 5l-7 7 7 7" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />,
  down: <path d="M6.5 9.5l5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />,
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
  gauge: <><path d="M4.5 16a8 8 0 1 1 15 0" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" /><path d="M12 15l3.5-5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" /><circle cx="12" cy="15.2" r="1.6" fill="currentColor" /></>,
  check: <><circle cx="12" cy="12" r="9.5" fill="none" stroke="currentColor" strokeWidth="1.6" /><path d="M7.5 12.5l3 3 6-6.5" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" /></>,
  hand: <path d="M12 3v9M8.5 5v8M15.5 5v8M5 9v6a6 6 0 0 0 6 6h1a6 6 0 0 0 6-6V8" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />,
  folder: <path d="M3.5 7A1.5 1.5 0 0 1 5 5.5h4.5l2 2.5H19A1.5 1.5 0 0 1 20.5 9.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5z" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />,
  photo: <><rect x="3" y="5" width="18" height="14" rx="3" fill="none" stroke="currentColor" strokeWidth="1.8" /><circle cx="9" cy="10" r="1.8" fill="currentColor" /><path d="M4 17l5-5 4 4 3-3 4 4" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" /></>,
};

export type IconName = keyof typeof P;
export const Icon = ({ n }: { n: IconName }) => <svg className="ic" viewBox="0 0 24 24" aria-hidden="true">{P[n]}</svg>;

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
