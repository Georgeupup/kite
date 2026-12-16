// 电脑浏览器的界面：布局学 Claude 网页版（左侧栏 + 居中的对话列），质感用苹果的（侧栏材质、系统色、克制的玻璃）
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { pickAndUpload } from '../lib/projectUploads';
import { currentAccount, fetchDirs, openSession, closeSession, useStore, type Prefs, type Summary } from '../lib/store';
import { ago, kTok, pct, project, short, stamp, until } from '../lib/format';
import { toItems } from '../lib/transcript';
import { AskBody } from './Ask';
import { Composer, Transcript, useOlder } from './Chat';
import { SettingsChips } from './Settings';
import { NewFolder } from './NewFolder';
import { LimitBanner } from './Limit';
import { AccountsUsage } from './Accounts';
import { SettingsPage } from './Prefs';
import { InlineTitle } from './Rename';
import { Toc } from './Toc';
import { Elapsed, Icon, Mono, Ring, Working } from './bits';
import type { DelTarget } from './Sheets';

export type DView = { kind: 'inbox' } | { kind: 'use' } | { kind: 'settings' } | { kind: 'new'; cwd?: string } | { kind: 'chat' };
const STATE = { waiting: '等你处理', running: '正在干活', idle: '空闲' } as const;

const OPEN_KEY = 'kite.projects.open';
function loadOpen(): Record<string, boolean> {
  try { return JSON.parse(localStorage.getItem(OPEN_KEY) ?? '{}'); } catch { return {}; }
}

// ---------------- 侧栏：浮在淡彩底色上的圆角玻璃面板（iPadOS 风格） ----------------
// 项目用彩色头像，会话挂在一条细线下，选中项是抬起来的胶囊；底部两个额度圆环
function Side({ view, setView, onRemove }: { view: DView; setView: (v: DView) => void; onRemove: (t: DelTarget) => void }) {
  const sessions = useStore(s => s.sessions);
  const openSid = useStore(s => s.open?.sid);
  const conn = useStore(s => s.conn);
  const usage = useStore(s => s.usage[currentAccount(s)]);
  const [q, setQ] = useState('');
  const [searching, setSearching] = useState(false);
  const [open, setOpen] = useState(loadOpen);
  // 每分钟重画一次，让“5 分钟”这类时间跟着走
  const [, setTick] = useState(0);
  useEffect(() => { const h = setInterval(() => setTick(t => t + 1), 60_000); return () => clearInterval(h); }, []);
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
  const to = (kind: 'inbox' | 'use' | 'settings') => { closeSession(); setView({ kind }); };
  const stopSearch = () => { setQ(''); setSearching(false); };
  const five = usage?.limits.find(l => l.kind === 'session');
  const week = usage?.limits.find(l => l.kind === 'weekly_all');
  const online = conn === 'open';
  return (
    <div className="dside-wrap">
      <aside className="dside">
        <div className="dtop">
          <img src="/icon.svg" alt="" /><b>Kite</b>
          <span className={`dot ${online ? 'online' : 'offline'}`} title={online ? '电脑在线' : '连不上电脑'} role="img" aria-label={online ? '电脑在线' : '连不上电脑'} />
          <button className="dround" onClick={() => (searching ? stopSearch() : setSearching(true))} title="搜索会话" aria-label="搜索会话" aria-pressed={searching}><Icon n="search" /></button>
          <button className="dround" onClick={() => to('settings')} title="设置" aria-label="设置" aria-pressed={view.kind === 'settings'}><Icon n="gear" /></button>
          <button className="dround" onClick={() => { closeSession(); setView({ kind: 'new' }); }} title="新会话" aria-label="新会话"><Icon n="compose" /></button>
        </div>
        {searching && (
          <label className="dsearch"><Icon n="search" />
            <input autoFocus value={q} onChange={e => setQ(e.target.value)} placeholder="搜索会话"
              onKeyDown={e => { if (e.key === 'Escape') { e.stopPropagation(); stopSearch(); } }} />
            {q && <button onClick={() => setQ('')} aria-label="清空"><Icon n="x" /></button>}
          </label>
        )}
        <div className="dtiles">
          <button className={view.kind === 'inbox' ? 'on' : ''} onClick={() => to('inbox')}>
            <Icon n="tray" /><span>待处理</span>{waiting > 0 && <em className="num">{waiting}</em>}
          </button>
          <button className={view.kind === 'use' ? 'on' : ''} onClick={() => to('use')}><Icon n="gauge" /><span>用量</span></button>
        </div>
        <h3 className="dsec">项目</h3>
        <div className="dlist">
          {groups.map(([cwd, items], i) => {
            const o = isOpen(cwd, i, items);
            const busy = items.some(s => s.state === 'waiting') ? 'waiting' : items.some(s => s.state === 'running') ? 'running' : '';
            return (
              <div key={cwd} className="dproj">
                <div className="dproj-h">
                  <button className="dproj-btn" onClick={() => toggle(cwd, o)} aria-expanded={o} title={cwd}>
                    <Mono cwd={cwd} size={22} /><b>{project(cwd)}</b>
                    <span className={`chev ${o ? 'open' : ''}`}><Icon n="chev" /></span>
                  </button>
                  {busy && !o && <span className={`dot ${busy}`} />}
                  <button className="ddel" onClick={() => onRemove({ kind: 'project', cwd })} title={`删除 ${project(cwd)} 的全部会话`} aria-label={`删除 ${project(cwd)} 的全部会话`}><Icon n="trash" /></button>
                  <button className="dup" onClick={() => pickAndUpload(cwd)} title={`上传文件到 ${project(cwd)}（zip 自动解压，单个最多 1GB）`} aria-label={`上传文件到 ${project(cwd)}`}><Icon n="upload" /></button>
                  <button className="dadd" onClick={() => { closeSession(); setView({ kind: 'new', cwd }); }} title={`在 ${project(cwd)} 新开会话`} aria-label={`在 ${project(cwd)} 新开会话`}><Icon n="plus" /></button>
                </div>
                {o && <div className="dthread">
                  {items.map(s => (
                    <div key={s.id} className="dsess-w">
                      <button className={`dsess ${s.id === openSid && view.kind === 'chat' ? 'sel' : ''} ${s.state !== 'idle' ? 'busy' : ''}`} onClick={() => go(s.id)} title={`${s.preview}\n最后聊天：${stamp(s.updated)}`}>
                        <span className="t">{s.title || '未命名会话'}</span>
                        {s.state === 'running' ? <span className="spin" /> : s.state === 'waiting' ? <span className="dot waiting" /> : <time className="tm" dateTime={new Date(s.updated).toISOString()}>{short(s.updated)}</time>}
                      </button>
                      {s.state === 'idle' && <button className="ddel" onClick={() => onRemove({ kind: 'session', sid: s.id })} title="删除会话" aria-label={`删除会话 ${s.title || '未命名会话'}`}><Icon n="trash" /></button>}
                    </div>
                  ))}
                </div>}
              </div>
            );
          })}
          {groups.length === 0 && <div className="dempty-s">{q ? '没有找到' : '还没有会话'}</div>}
        </div>
        {five && (
          <button className="dquota" onClick={() => to('use')} title={`5 小时额度 ${five.percent}%${until(five.resets_at) ? `，${until(five.resets_at)}` : ''}${week ? `；本周 ${week.percent}%` : ''}`}>
            <span className="m"><Ring p={five.percent} size={30} stroke={3} label /><span>5 小时</span></span>
            {week && <span className="m"><Ring p={week.percent} size={30} stroke={3} label /><span>本周</span></span>}
          </button>
        )}
      </aside>
    </div>
  );
}

// ---------------- 对话 ----------------
function DChat({ sid, onContext }: { sid: string; onContext: () => void }) {
  const s = useStore(st => st.sessions[sid]);
  const open = useStore(st => st.open);
  const items = useMemo(() => toItems(open?.sid === sid ? open.msgs : []), [open, sid]);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const older = useOlder(scroller, sid);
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
      <div className="dscroll" ref={scroller} onScroll={e => { const el = e.currentTarget; stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80; older.onScroll(el); }}>
        <div className="dcol msgs">
          {older.top}
          {open?.loading && items.length === 0 && <div className="m-now"><div className="spin" />正在读取对话…</div>}
          <Transcript items={items} running={s.state === 'running'} />
          {s.state === 'running' && <Working from={s.turn_at} />}
          {s.error && <div className="m-err">{s.error}</div>}
        </div>
      </div>
      <Toc items={items} scroller={scroller} />
      <div className="dfoot dcol">
        {pending && <div className="dask ask" key={pending.request_id}><AskBody sid={sid} p={pending} /></div>}
        <LimitBanner s={s} className="dcard" />
        <Composer sid={sid} desk running={s.state === 'running'} autoFocus suggestion={s.state === 'idle' ? s.suggestion : null}
          chips={<SettingsChips plain sid={sid} model={s.model_choice} mode={s.mode} effort={s.effort} account={s.account} actual={s.model} />} />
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
          chips={<SettingsChips plain model={opts.model} mode={opts.mode} effort={opts.effort} account={opts.account} onChange={o => setOpts(x => ({ ...x, ...o }))} />} />}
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
              <button className="card-open" onClick={() => open(s.id)}>打开对话 <Icon n="chev" /></button>
            </div>
          ))}
        </>}
        {running.length > 0 && <>
          <h2>正在干活</h2>
          <div className="dcard dtable">{running.map(s => (
            <button key={s.id} className="drow" onClick={() => open(s.id)}>
              <span className="spin" /><b>{s.title || project(s.cwd)}</b><span className="muted">{s.preview}</span><span className="d">{s.turn_at ? <Elapsed from={s.turn_at} /> : ago(s.updated)}</span>
            </button>
          ))}</div>
        </>}
      </div></div>
    </div>
  );
}

// ---------------- 用量 ----------------
function DUse({ onContext }: { onContext: (sid: string) => void }) {
  const sessions = useStore(s => s.sessions);
  const withCtx = Object.values(sessions).filter(s => s.ctx?.used && s.ctx?.window).sort((a, b) => b.updated - a.updated);
  return (
    <div className="dmain">
      <div className="dscroll"><div className="dcol dpage">
        <h1>用量</h1>
        <h2>订阅额度</h2>
        <AccountsUsage wrap="dcard" />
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

export function Desktop({ onContext, onRemove }: { onContext: (sid: string) => void; onRemove: (t: DelTarget) => void }) {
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
      <Side view={view} setView={setView} onRemove={onRemove} />
      {showChat ? <DChat key={open.sid} sid={open.sid} onContext={() => onContext(open.sid)} />
        : view.kind === 'new' ? <DNew cwd={view.cwd} onCreated={openChat} />
        : view.kind === 'use' ? <DUse onContext={onContext} />
        : view.kind === 'settings' ? <SettingsPage desktop />
        : <DInbox open={openChat} />}
    </>
  );
}
