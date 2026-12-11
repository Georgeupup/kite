// 对话右边的目录：你发过的每一条消息，点一下跳过去，当前读到的那条高亮
import { useEffect, useState, type RefObject } from 'react';
import type { Item } from '../lib/transcript';

export function Toc({ items, scroller }: { items: Item[]; scroller: RefObject<HTMLDivElement | null> }) {
  const users = items.filter((i): i is Extract<Item, { k: 'user' }> => i.k === 'user');
  const [active, setActive] = useState<string | null>(null);
  useEffect(() => {
    const root = scroller.current;
    if (!root || !users.length) return;
    // 视口上半部分里最靠上的那条算“当前”
    const seen = new Map<string, boolean>();
    const io = new IntersectionObserver(es => {
      for (const e of es) seen.set(e.target.id.slice(2), e.isIntersecting);
      const first = users.find(u => seen.get(u.id));
      if (first) setActive(first.id);
    }, { root, rootMargin: '0px 0px -45% 0px' });
    users.forEach(u => { const el = document.getElementById(`u-${u.id}`); if (el) io.observe(el); });
    return () => io.disconnect();
  }, [items, scroller]); // eslint-disable-line react-hooks/exhaustive-deps
  if (users.length < 2) return null;
  const go = (id: string) => document.getElementById(`u-${id}`)?.scrollIntoView({ block: 'start', behavior: 'smooth' });
  return (
    <nav className="toc" aria-label="你发过的消息">
      <div className="toc-h">你说过的 · {users.length}</div>
      {users.map((u, i) => (
        <button key={u.id} className={u.id === active ? 'on' : ''} onClick={() => go(u.id)} title={u.text}>
          <i /><span>{u.text.trim().split('\n')[0] || (u.images ? `[${u.images} 张图片]` : `第 ${i + 1} 条`)}</span>
        </button>
      ))}
    </nav>
  );
}
