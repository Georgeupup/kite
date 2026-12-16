// 自己画的弹出列表（不用浏览器自带的 <select> / 时间框，那些在 Windows 上又丑又和别处不一样）：
// 按钮 + 贴着按钮弹出的玻璃面板。放得下就往偏好的方向弹，否则反过来；左右超出屏幕就往回挪，始终留 12px 边距。
// 面板挂在 body 上、用 fixed 定位：手机上的设置卡片是 overflow: hidden，放在卡片里会被裁掉。
// 页面滚动、窗口变大小时跟着按钮走（对话里新输出会自动滚动，不能一滚就关）；点外面或按 Esc 关掉。
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { Icon, type IconName } from './bits';

type Place = { down: boolean; top: number; left: number; desk: boolean } | null;
const GAP = 8, EDGE = 12;

/** 弹出面板的开关和位置。end = 面板右边对齐按钮右边（按钮在一行最右边时用） */
function usePopover(end: boolean, prefer: 'up' | 'down') {
  const [open, setOpen] = useState(false);
  const [place, setPlace] = useState<Place>(null);
  const [moved, setMoved] = useState(0);
  const wrap = useRef<HTMLSpanElement>(null);
  const list = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!open) { setPlace(null); return; }
    if (!wrap.current || !list.current) return;
    const r = wrap.current.getBoundingClientRect();
    const h = list.current.offsetHeight, w = list.current.offsetWidth, W = window.innerWidth, Hh = window.innerHeight;
    const roomBelow = Hh - r.bottom - GAP - EDGE, roomAbove = r.top - GAP - EDGE;
    const down = prefer === 'down' ? roomBelow >= h || roomBelow >= roomAbove : !(roomAbove >= h || roomAbove >= roomBelow);
    const top = down ? Math.min(r.bottom + GAP, Hh - EDGE - h) : Math.max(r.top - GAP - h, EDGE);
    const left = Math.max(EDGE, Math.min(end ? r.right - w : r.left, W - EDGE - w));
    const first = !place;
    setPlace({ down, top: Math.max(EDGE, top), left, desk: !!wrap.current.closest('.desk') });
    if (first) list.current.querySelector<HTMLButtonElement>('.on')?.focus({ preventScroll: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, end, prefer, moved]);
  useEffect(() => {
    if (!open) return;
    const inside = (t: EventTarget | null) => !!t && (wrap.current?.contains(t as Node) || list.current?.contains(t as Node));
    const away = (e: PointerEvent) => { if (!inside(e.target)) setOpen(false); };
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape') { e.stopPropagation(); setOpen(false); } };
    const follow = (e: Event) => { if (!inside(e.target)) setMoved(n => n + 1); };
    const resize = () => setMoved(n => n + 1);
    document.addEventListener('pointerdown', away);
    document.addEventListener('keydown', key, true);
    document.addEventListener('scroll', follow, true);
    window.addEventListener('resize', resize);
    return () => {
      document.removeEventListener('pointerdown', away); document.removeEventListener('keydown', key, true);
      document.removeEventListener('scroll', follow, true); window.removeEventListener('resize', resize);
    };
  }, [open]);
  return { open, setOpen, place, wrap, list };
}

function Panel({ place, end, list, label, className = '', children }: {
  place: Place; end: boolean; list: RefObject<HTMLDivElement | null>; label: string; className?: string; children: ReactNode;
}) {
  // 第一次先不显示、量好大小再摆到位置上
  const style: CSSProperties = place ? { top: place.top, left: place.left } : { top: 0, left: 0, visibility: 'hidden' };
  const cls = ['pick-menu', 'floating', place?.down ? 'down' : '', end ? 'end' : '', place?.desk ? 'dk' : '', className].filter(Boolean).join(' ');
  return createPortal(<div className={cls} role="dialog" aria-label={label} ref={list} style={style}>{children}</div>, document.body);
}

export type Opt<T> = { value: T; name: string; description?: string; danger?: boolean };

/** 选一项的列表：每项有名字、说明，选中的打勾 */
export function Menu<T extends string>({ label, title, className, options, value, onPick, shrink, caret = 'down', end = false, prefer = 'up' }: {
  label: ReactNode; title: string; className: string; options: Opt<T>[]; value: T; onPick: (v: T) => void;
  /** 一行放不下时可以被压窄，文字用省略号 */ shrink?: boolean;
  caret?: IconName; end?: boolean; prefer?: 'up' | 'down';
}) {
  const { open, setOpen, place, wrap, list } = usePopover(end, prefer);
  return (
    <span className={`pick ${shrink ? 'shrink' : ''}`} ref={wrap}>
      <button className={className} onClick={() => setOpen(o => !o)} aria-haspopup="listbox" aria-expanded={open} title={title}><span className="lbl">{label}</span><Icon n={caret} /></button>
      {open && (
        <Panel place={place} end={end} list={list} label={title}>
          <div className="pick-h">{title}</div>
          <div role="listbox" aria-label={title}>
            {options.map(o => (
              <button key={o.value} role="option" aria-selected={o.value === value} className={`${o.value === value ? 'on' : ''} ${o.danger ? 'danger' : ''}`}
                onClick={() => { onPick(o.value); setOpen(false); }}>
                <span className="pick-t"><b>{o.name}</b>{o.description && <small>{o.description}</small>}</span>
                {o.value === value && <Icon n="check" />}
              </button>
            ))}
          </div>
        </Panel>
      )}
    </span>
  );
}

const pad = (n: number) => String(n).padStart(2, '0');
const HOURS = Array.from({ length: 24 }, (_, i) => i);
const MINUTES = Array.from({ length: 12 }, (_, i) => i * 5);
/** 滚轮每一行的高度，和 CSS 的 .wheel 对应；一次看得到 5 行，中间那行是选中的 */
const ROW = 36;

/** 一栏上下滚动的滚轮：滚动停在哪一行就选哪一行（scroll-snap 吸附到中间），点某一行就滚过去，也能用方向键 */
function Wheel({ values, value, onChange, label }: { values: number[]; value: number; onChange: (v: number) => void; label: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const idx = Math.max(0, values.indexOf(value));
  useLayoutEffect(() => {
    if (ref.current) ref.current.scrollTop = idx * ROW;
    // 只在打开时摆到初始位置，之后由滚动决定
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const go = (i: number) => ref.current?.scrollTo({ top: Math.max(0, Math.min(values.length - 1, i)) * ROW, behavior: 'smooth' });
  const onScroll = () => {
    const el = ref.current;
    if (!el) return;
    const i = Math.max(0, Math.min(values.length - 1, Math.round(el.scrollTop / ROW)));
    if (values[i] !== value) onChange(values[i]);
  };
  const key = (e: React.KeyboardEvent) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); go(idx + (e.key === 'ArrowDown' ? 1 : -1)); }
  };
  return (
    <div className="wheel" ref={ref} onScroll={onScroll} onKeyDown={key} tabIndex={0}
      role="spinbutton" aria-label={label} aria-valuenow={value} aria-valuetext={pad(value)}>
      {values.map((v, i) => {
        const d = Math.abs(i - idx);
        return <div key={v} className={`wheel-i d${Math.min(d, 3)}`} onClick={() => go(i)}>{pad(v)}</div>;
      })}
    </div>
  );
}

/** 选一个时间点（HH:MM）：左边小时、右边分钟，两栏上下滚动，中间那一行就是选中的。taken 里已有的时间不能再加 */
export function TimePick({ taken, onPick }: { taken: string[]; onPick: (t: string) => void }) {
  const { open, setOpen, place, wrap, list } = usePopover(false, 'down');
  const [h, setH] = useState(9);
  const [m, setM] = useState(0);
  useEffect(() => { if (open) { setH(new Date().getHours()); setM(0); } }, [open]);
  const t = `${pad(h)}:${pad(m)}`;
  const dup = taken.includes(t);
  return (
    <span className="pick" ref={wrap}>
      <button className="wbtn" onClick={() => setOpen(o => !o)} aria-haspopup="dialog" aria-expanded={open}><Icon n="plus" />添加时间</button>
      {open && (
        <Panel place={place} end={false} list={list} label="添加时间点" className="tpick">
          <div className="pick-h">添加时间点</div>
          <div className="wheels">
            <div className="wheel-band" aria-hidden="true" />
            <Wheel values={HOURS} value={h} onChange={setH} label="时" />
            <span className="wheel-sep" aria-hidden="true">:</span>
            <Wheel values={MINUTES} value={m} onChange={setM} label="分" />
          </div>
          <button className="tok" disabled={dup} onClick={() => { onPick(t); setOpen(false); }}>{dup ? `${t} 已经有了` : `添加 ${t}`}</button>
        </Panel>
      )}
    </span>
  );
}
