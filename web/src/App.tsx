import { useEffect, useState } from 'react';
import { UploadTray } from './ui/Uploads';
import { closeSession, connect, currentAccount, getState, openSession, refreshUsage, useStore } from './lib/store';
import { Chat } from './ui/Chat';
import { Desktop } from './ui/Desktop';
import { Preview } from './ui/Preview';
import { Home, type Tab } from './ui/Home';
import { ContextSheet, DeleteSheet, NewSheet, QuotaSheet, type DelTarget } from './ui/Sheets';

type SheetState = { kind: 'quota' } | { kind: 'ctx'; sid: string } | { kind: 'new'; cwd?: string } | { kind: 'del'; target: DelTarget } | null;

/** iPhone 弹出键盘时不会缩小页面，用 visualViewport 算出键盘高度，让底部的输入栏跟着抬起来 */
function useKeyboardInset() {
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const f = () => {
      const kb = Math.max(0, window.innerHeight - vv.height - vv.offsetTop);
      document.documentElement.style.setProperty('--kb', `${kb}px`);
    };
    vv.addEventListener('resize', f);
    vv.addEventListener('scroll', f);
    return () => { vv.removeEventListener('resize', f); vv.removeEventListener('scroll', f); };
  }, []);
}

function Toast() {
  const t = useStore(s => s.toast);
  const [shown, setShown] = useState(t);
  useEffect(() => {
    setShown(t);
    if (!t) return;
    const h = setTimeout(() => setShown(null), 3000);
    return () => clearTimeout(h);
  }, [t]);
  return shown ? <div className="toast glass thick" key={shown.at} role="status">{shown.text}</div> : null;
}

/** 窗口够宽（电脑浏览器、iPad 横屏）就分栏：左边列表，右边对话 */
function useWide() {
  const q = '(min-width: 980px)';
  const [wide, setWide] = useState(() => matchMedia(q).matches);
  useEffect(() => {
    const m = matchMedia(q);
    const f = () => setWide(m.matches);
    m.addEventListener('change', f);
    return () => m.removeEventListener('change', f);
  }, []);
  return wide;
}

export default function App() {
  const [tab, setTab] = useState<Tab>('inbox');
  const [sheet, setSheet] = useState<SheetState>(null);
  const open = useStore(s => s.open);
  const conn = useStore(s => s.conn);
  const wide = useWide();
  useKeyboardInset();
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.isComposing) return;
      if (document.querySelector('.sheet')) setSheet(null);
      else if (!wide && getState().open) closeSession();
    };
    window.addEventListener('keydown', f);
    return () => window.removeEventListener('keydown', f);
  }, [wide]);
  useEffect(() => { connect(); }, []);
  // 首页的额度圆环看的是当前账号（新会话默认用的那个）
  const acct = useStore(currentAccount);
  useEffect(() => { if (conn === 'open') refreshUsage(false, acct); }, [conn, acct]);

  const go = {
    open: (sid: string) => openSession(sid),
    quota: () => setSheet({ kind: 'quota' }),
    context: (sid: string) => setSheet({ kind: 'ctx', sid }),
    create: (cwd?: string) => setSheet({ kind: 'new', cwd }),
    remove: (target: DelTarget) => setSheet({ kind: 'del', target }),
  };
  const close = () => setSheet(null);
  const chat = open && <Chat key={open.sid} sid={open.sid} onContext={() => go.context(open.sid)} />;
  const newFrom = (cwd: string) => {
    if (wide) { setSheet(null); window.dispatchEvent(new CustomEvent('kite:new', { detail: cwd })); }
    else setSheet({ kind: 'new', cwd });
  };
  return (
    <div className={`app ${wide ? 'desk' : ''}`}>
      {wide ? <Desktop onContext={go.context} onRemove={go.remove} /> : (
        <>
          {/* 对话页盖住首页时，首页不可聚焦、读屏也跳过 */}
          <div inert={!!open || undefined} style={{ display: 'contents' }}><Home tab={tab} setTab={setTab} go={go} /></div>
          {chat}
        </>
      )}
      {sheet?.kind === 'quota' && <QuotaSheet onClose={close} />}
      {sheet?.kind === 'ctx' && <ContextSheet sid={sheet.sid} onClose={close} onNew={newFrom} />}
      {sheet?.kind === 'new' && <NewSheet cwd={sheet.cwd} onClose={close} onCreated={sid => { closeSession(); openSession(sid); }} />}
      {sheet?.kind === 'del' && <DeleteSheet target={sheet.target} onClose={close} />}
      <Preview />
      <Toast />
      <UploadTray />
    </div>
  );
}
