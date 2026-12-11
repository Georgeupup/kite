// 电脑浏览器的界面：布局学 Claude 网页版（左侧栏 + 居中的对话列），质感用苹果的（侧栏材质、系统色、克制的玻璃）
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { fetchDirs, openSession, closeSession, useStore, type Prefs, type Summary } from '../lib/store';
import { ago, kTok, level, pct, project, until } from '../lib/format';
import { toItems } from '../lib/transcript';
import { AskBody } from './Ask';
import { Composer, Transcript } from './Chat';
import { QuotaMeters } from './Home';
import { SettingsChips } from './Settings';
import { NewFolder } from './NewFolder';
import { LimitBanner } from './Limit';
import { InlineTitle } from './Rename';
import { Toc } from './Toc';
import { Icon, Mono, Ring } from './bits';

export type DView = { kind: 'inbox' } | { kind: 'use' } | { kind: 'new'; cwd?: string } | { kind: 'chat' };
const STATE = { waiting: '等你处理', running: '正在干活', idle: '空闲' } as const;

const OPEN_KEY = 'kite.projects.open';
function loadOpen(): Record<string, boolean> {
  try { return JSON.parse(localStorage.getItem(OPEN_KEY) ?? '{}'); } catch { return {}; }
}

// ---------------- 侧栏 ----------------
function Side({ view, setView, onContext }: { view: DView; setView: (v: DView) => void; onContext: (sid: string) => void }) {
  const sessions = useStore(s => s.sessions);
  const openSid = useStore(s => s.open?.sid);
  const conn = useStore(s => s.conn);
  const usage = useStore(s => s.usage);
  const [q, setQ] = useState('');
  const [open, setOpen] = useState(loadOpen);
  const list = useMemo(() => Object.values(sessions).sort((a, b) => b.updated - a.updated), [sessions]);
  const waiting = list.filter(s => s.state === 'waiting').length;
  const shown = list.filter(s => !q || (s.title + s.cwd + s.preview).toLowerCase().includes(q.toLowerCase()));
  const groups = useMemo(() => {
    const m = new Map<string, Summary[]>();
    for (const s of shown) m.set(s.cwd, [...(m.get(s.cwd) ?? []), s]);
    return [...m.entries()];
  }, [shown]);
  const isOpen = (cwd: string, i: number, items: Summary[]) => !!q || (open[cwd] ?? (i < 2 || items.some(s => s.state !== 'idle' || s.id === openSid)));
  const toggle = (cwd: string, cur: boolean) => setOpen(o => {
    const n = { ...o, [cwd]: !cur };
    try { localStorage.setItem(OPEN_KEY, JSON.stringify(n)); } catch { /* 无痕模式 */ }
    return n;
  });
  const go = (sid: string) => { openSession(sid); setView({ kind: 'chat' }); };
  const session = usage?.limits.find(l => l.kind === 'session');
  const weekly = usage?.limits.find(l => l.kind === 'weekly_all');
  void onContext;
  return (
    <aside className="dside">
      <div className="dbrand">
        <img src="/icon.svg" alt="" /><b>Kite</b>
        <span className={`dot ${conn === 'open' ? 'online' : 'offline'}`} title={conn === 'open' ? '电脑在线' : '连不上电脑'} />
      </div>
      <button className="dnew" onClick={() => { closeSession(); setView({ kind: 'new' }); }}><Icon n="compose" />新会话</button>
      <nav className="dnav">
        <button className={view.kind === 'inbox' ? 'on' : ''} onClick={() => { closeSession(); setView({ kind: 'inbox' }); }}>
          <Icon n="tray" />待处理{waiting > 0 && <span className="dbadge">{waiting}</span>}
        </button>
        <button className={view.kind === 'use' ? 'on' : ''} onClick={() => { closeSession(); setView({ kind: 'use' }); }}><Icon n="gauge" />用量</button>
      </nav>
      <label className="dsearch"><Icon n="search" /><input value={q} onChange={e => setQ(e.target.value)} placeholder="搜索会话" /></label>
      <div className="dlist">
        {groups.map(([cwd, items], i) => {
          const o = isOpen(cwd, i, items);
          const busy = items.some(s => s.state === 'waiting') ? 'waiting' : items.some(s => s.state === 'running') ? 'running' : '';
          return (
            <div key={cwd} className="dproj">
              <div className="dproj-h">
                <button className="dproj-btn" onClick={() => toggle(cwd, o)} aria-expanded={o} title={cwd}>
                  <span className={`chev ${o ? 'open' : ''}`}><Icon n="chev" /></span><Icon n="folder" /><b>{project(cwd)}</b>
                </button>
                {busy && <span className={`dot ${busy}`} />}
                <span className="dcount num">{items.length}</span>
                <button className="dadd" onClick={() => { closeSession(); setView({ kind: 'new', cwd }); }} title={`在 ${project(cwd)} 新开会话`} aria-label={`在 ${project(cwd)} 新开会话`}><Icon n="plus" /></button>
              </div>
              {o && items.map(s => (
                <button key={s.id} className={`dsess ${s.id === openSid && view.kind === 'chat' ? 'sel' : ''}`} onClick={() => go(s.id)} title={s.preview}>
                  {s.state === 'running' ? <span className="spin" /> : s.state === 'waiting' ? <span className="dot waiting" /> : <span className="dot-gap" />}
                  <span className="t">{s.title || '未命名会话'}</span>
                  <span className="d">{ago(s.updated)}</span>
                </button>
              ))}
            </div>
          );
        })}
        {groups.length === 0 && <div className="dempty-s">{q ? '没有找到' : '还没有会话'}</div>}
      </div>
      {session && (
        <button className="dquota" onClick={() => { closeSession(); setView({ kind: 'use' }); }} title="查看额度">
          <div className="dq-l"><span>5 小时额度</span><b className="num" style={{ color: level(session.percent) }}>{session.percent}%</b></div>
          <div className="bar"><i style={{ width: `${session.percent}%`, background: level(session.percent) === 'var(--label)' ? 'var(--accent)' : level(session.percent) }} /></div>
          <small>{until(session.resets_at)}{weekly ? ` · 本周 ${weekly.percent}%` : ''}</small>
        </button>
      )}
    </aside>
  );
}

// ---------------- 对话 ----------------
function DChat({ sid, onContext }: { sid: string; onContext: () => void }) {
  const s = useStore(st => st.sessions[sid]);
  const open = useStore(st => st.open);
  const items = useMemo(() => toItems(open?.sid === sid ? open.msgs : []), [open, sid]);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [items, s?.pending?.length]);
  if (!s) return null;
  const pending = s.pending?.[0];
  const p = pct(s.ctx?.used, s.ctx?.window);
  return (
    <div className="dmain">
      <header className="dbar">
        <div className="dbar-t"><InlineTitle key={sid} sid={sid} title={s.title || project(s.cwd)} /><span><span className={`dot ${s.state}`} />{s.cwd} · {STATE[s.state]}</span></div>
        <div className="dbar-r">
        <button className="dctx" onClick={onContext} title="上下文用量">
          {s.ctx?.window ? <><Ring p={p} size={18} stroke={2.5} /><span className="num">{p}% · {kTok(s.ctx.used)}</span></> : <><Icon n="gauge" /><span>上下文</span></>}
        </button>
        </div>
      </header>
      <div className="dscroll" ref={scroller} onScroll={e => { const el = e.currentTarget; stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80; }}>
        <div className="dcol msgs">
          {open?.loading && items.length === 0 && <div className="m-now"><div className="spin" />正在读取对话…</div>}
          <Transcript items={items} running={s.state === 'running'} />
          {s.state === 'running' && <div className="m-now"><div className="spin" />Claude 正在干活…</div>}
          {s.error && <div className="m-err">{s.error}</div>}
        </div>
      </div>
      <Toc items={items} scroller={scroller} />
      <div className="dfoot dcol">
        {pending && <div className="dask ask" key={pending.request_id}><AskBody sid={sid} p={pending} /></div>}
        <LimitBanner s={s} className="dcard" />
        <Composer sid={sid} desk running={s.state === 'running'} autoFocus
          chips={<SettingsChips plain sid={sid} model={s.model_choice} mode={s.mode} effort={s.effort} actual={s.model} />} />
      </div>
    </div>
  );
}

// ---------------- 新会话（像 Claude 首页：一句问候 + 大输入框） ----------------
function DNew({ cwd, onCreated }: { cwd?: string; onCreated: (sid: string) => void }) {
  const dirs = useStore(s => s.dirs);
  const root = useStore(s => s.root);
  const [dir, setDir] = useState(cwd ?? '');
  const [pick, setPick] = useState(false);
  const defaults = useStore(st => st.defaults);
  const [opts, setOpts] = useState<Prefs>(defaults);
  useEffect(() => { setOpts(o => (Object.keys(o).length ? o : defaults)); }, [defaults]);
  useEffect(() => { fetchDirs(); }, []);
  useEffect(() => { if (cwd) setDir(cwd); }, [cwd]);
  useEffect(() => { if (!dir && dirs[0]) setDir(dirs[0].path); }, [dirs, dir]);
  const h = new Date().getHours();
  const hello = h < 6 ? '夜深了' : h < 12 ? '早上好' : h < 18 ? '下午好' : '晚上好';
  return (
    <div className="dmain dnewpage">
      <div className="dcol dhello">
        <img src="/icon.svg" alt="" />
        <h1>{hello}，今天让 <em>Claude</em> 做点什么？</h1>
        <div className="ddir">
          <button className="dchip" onClick={() => setPick(x => !x)} aria-expanded={pick}><Icon n="folder" />{dir ? project(dir) : '选一个目录'}<Icon n="down" /></button>
          {pick && (
            <div className="dmenu" role="listbox">
              {dirs.map(d => (
                <button key={d.path} className={d.path === dir ? 'on' : ''} onClick={() => { setDir(d.path); setPick(false); }}>
                  <Icon n="folder" /><span>{d.name}</span>{d.path === dir && <Icon n="check" />}
                </button>
              ))}
              {dirs.length === 0 && <div className="muted" style={{ padding: 10 }}>{root} 下面还没有文件夹</div>}
              <div className="dmenu-sep" />
              <NewFolder onCreated={p => { setDir(p); setPick(false); }} />
            </div>
          )}
        </div>
        {dir && <Composer key={dir} sid={null} cwd={dir} desk autoFocus opts={opts} placeholder={`在 ${project(dir)} 里让 Claude 做点什么…`}
          onSent={onCreated}
          chips={<SettingsChips plain model={opts.model} mode={opts.mode} effort={opts.effort} onChange={o => setOpts(x => ({ ...x, ...o }))} />} />}
      </div>
    </div>
  );
}

// ---------------- 待处理 ----------------
function DInbox({ open }: { open: (sid: string) => void }) {
  const sessions = useStore(s => s.sessions);
  const list = Object.values(sessions).sort((a, b) => b.updated - a.updated);
  const waiting = list.filter(s => s.state === 'waiting');
  const running = list.filter(s => s.state === 'running');
  return (
    <div className="dmain">
      <div className="dscroll"><div className="dcol dpage">
        <h1>{waiting.length ? `${waiting.length} 件事等你` : '待处理'}</h1>
        {waiting.length === 0 && <div className="dcard dempty"><Icon n="check" /><b>都处理完了</b><span>Claude 需要你批准或回答的时候会出现在这里</span></div>}
        {waiting.map(s => (
          <div className="dcard ask" key={s.id}>
            <div className="card-h"><Mono cwd={s.cwd} size={26} /><b>{s.title || project(s.cwd)}</b><span>{project(s.cwd)} · {ago(s.pending?.[0]?.at ?? s.updated)}</span></div>
            {s.pending?.[0] && <AskBody sid={s.id} p={s.pending[0]} />}
            <button className="card-open" onClick={() => open(s.id)}>打开对话 <Icon n="chev" /></button>
          </div>
        ))}
        {list.some(s => s.limit) && <>
          <h2>等额度恢复</h2>
          {list.filter(s => s.limit).map(s => (
            <div className="dcard" key={s.id}>
              <div className="card-h"><Mono cwd={s.cwd} size={26} /><b>{s.title || project(s.cwd)}</b><span>{project(s.cwd)}</span></div>
              <LimitBanner s={s} className="flat" />
            </div>
          ))}
        </>}
        {running.length > 0 && <>
          <h2>正在干活</h2>
          <div className="dcard dtable">{running.map(s => (
            <button key={s.id} className="drow" onClick={() => open(s.id)}>
              <span className="spin" /><b>{s.title || project(s.cwd)}</b><span className="muted">{s.preview}</span><span className="d">{ago(s.updated)}</span>
            </button>
          ))}</div>
        </>}
      </div></div>
    </div>
  );
}

// ---------------- 用量 ----------------
function DUse({ onContext }: { onContext: (sid: string) => void }) {
  const usage = useStore(s => s.usage);
  const err = useStore(s => s.usageErr);
  const sessions = useStore(s => s.sessions);
  const withCtx = Object.values(sessions).filter(s => s.ctx?.used && s.ctx?.window).sort((a, b) => b.updated - a.updated);
  return (
    <div className="dmain">
      <div className="dscroll"><div className="dcol dpage">
        <h1>用量</h1>
        <h2>订阅额度{usage && <small>更新于 {ago(usage.at)}</small>}</h2>
        <div className="dcard dgrid">
          {usage ? <QuotaMeters limits={usage.limits} /> : <div className="muted">{err ?? '正在读取…'}</div>}
        </div>
        {usage && <div className="note">数据来自 Claude Code 的 /usage，按你登录 Claude Code 的账号计算，所有会话共用。</div>}
        <h2>各会话上下文</h2>
        {withCtx.length ? <div className="dcard dtable">{withCtx.map(s => {
          const p = pct(s.ctx.used, s.ctx.window);
          return (
            <button key={s.id} className="drow" onClick={() => onContext(s.id)}>
              <Ring p={p} size={18} stroke={2.5} /><b>{s.title || project(s.cwd)}</b><span className="muted">{project(s.cwd)}</span>
              <span className="d num">{kTok(s.ctx.used)} / {kTok(s.ctx.window)}</span>
            </button>
          );
        })}</div> : <div className="dcard dempty"><b>还没有数据</b><span>在 Kite 里聊过的会话会显示上下文用量</span></div>}
      </div></div>
    </div>
  );
}

export function Desktop({ onContext }: { onContext: (sid: string) => void }) {
  const open = useStore(s => s.open);
  const [view, setView] = useState<DView>({ kind: 'inbox' });
  const showChat = open && view.kind === 'chat';
  // 别处（比如上下文面板的“新开对话”）打开了会话时切到对话
  useEffect(() => { if (open) setView(v => (v.kind === 'chat' ? v : { kind: 'chat' })); }, [open?.sid]);
  useEffect(() => {
    const f = (e: Event) => { closeSession(); setView({ kind: 'new', cwd: (e as CustomEvent).detail }); };
    window.addEventListener('kite:new', f);
    return () => window.removeEventListener('kite:new', f);
  }, []);
  const openChat = (sid: string) => { openSession(sid); setView({ kind: 'chat' }); };
  return (
    <>
      <Side view={view} setView={setView} onContext={onContext} />
      {showChat ? <DChat key={open.sid} sid={open.sid} onContext={() => onContext(open.sid)} />
        : view.kind === 'new' ? <DNew cwd={view.cwd} onCreated={openChat} />
        : view.kind === 'use' ? <DUse onContext={onContext} />
        : <DInbox open={openChat} />}
    </>
  );
}
