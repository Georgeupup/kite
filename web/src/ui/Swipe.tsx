// 列表行左滑露出删除按钮（像 iOS 的邮件、备忘录）。
// 横着拖才接手（touch-action: pan-y，竖着滑照常滚动）；松手过了一半就停在打开的位置。
// 打开时点这一行、点别处都会收回去，所以同一时间只开着一行。
// 用键盘 Tab 到按钮上也会自动滑开，读屏直接能找到这个按钮。
import { useEffect, useRef, useState, type ReactNode } from 'react';

const W = 84;

export function Swipe({ children, label, onAction, disabled }: {
  children: ReactNode;
  /** 按钮的读屏名字，比如“删除会话 xxx” */
  label: string;
  onAction: () => void;
  /** 不能删的时候（正在干活）：不响应左滑 */
  disabled?: boolean;
}) {
  const [x, setX] = useState(0);
  const [drag, setDrag] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const g = useRef<{ x0: number; y0: number; base: number; id: number; axis?: 'h' | 'v' } | null>(null);
  /** 这一下是横着拖（松手后的 click 不算点开）／是在打开状态下点的（只收回） */
  const dragged = useRef(false);
  const tapToClose = useRef(false);
  const shown = x !== 0;

  useEffect(() => {
    if (!shown) return;
    const f = (e: PointerEvent) => { if (!ref.current?.contains(e.target as Node)) setX(0); };
    document.addEventListener('pointerdown', f, true);
    return () => document.removeEventListener('pointerdown', f, true);
  }, [shown]);
  useEffect(() => { if (disabled) setX(0); }, [disabled]);

  const end = (e: React.PointerEvent) => {
    const s = g.current;
    if (!s || s.id !== e.pointerId) return;
    g.current = null;
    if (s.axis !== 'h') return;
    setDrag(false);
    setX(v => (v < (s.base === 0 ? -W * 0.35 : -W * 0.65) ? -W : 0));
  };

  return (
    <div className={`swipe ${shown ? '' : 'closed'}`} ref={ref}>
      <button className="swipe-act" style={{ width: Math.max(W, -x) }} aria-label={label} tabIndex={disabled ? -1 : 0}
        onFocus={() => { if (!disabled) setX(-W); }}
        onClick={() => { setX(0); onAction(); }}>删除</button>
      <div className={`swipe-fg ${drag ? 'drag' : ''}`} style={{ transform: x ? `translateX(${x}px)` : undefined }}
        onPointerDown={e => {
          if (disabled || e.button !== 0) return;
          g.current = { x0: e.clientX, y0: e.clientY, base: x, id: e.pointerId };
          dragged.current = false;
          tapToClose.current = shown;
        }}
        onPointerMove={e => {
          const s = g.current;
          if (!s || s.id !== e.pointerId) return;
          const dx = e.clientX - s.x0, dy = e.clientY - s.y0;
          if (!s.axis) {
            if (Math.abs(dx) < 8 && Math.abs(dy) < 8) return;
            s.axis = Math.abs(dx) > Math.abs(dy) ? 'h' : 'v';
            if (s.axis === 'v') return;
            e.currentTarget.setPointerCapture(e.pointerId);
            setDrag(true);
            dragged.current = true;
          }
          if (s.axis !== 'h') return;
          let nx = Math.min(0, s.base + dx);
          if (nx < -W) nx = -W + (nx + W) / 3; // 拉过头有阻力
          setX(nx);
        }}
        onPointerUp={end}
        onPointerCancel={end}
        onClickCapture={e => {
          // 刚拖过的不算点开这一行；打开状态下的一点只是收回去
          if (!dragged.current && !tapToClose.current) return;
          if (!dragged.current) setX(0);
          dragged.current = tapToClose.current = false;
          e.preventDefault();
          e.stopPropagation();
        }}>
        {children}
      </div>
    </div>
  );
}
