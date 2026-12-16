// 首页三页：待处理（直接批准、回答）/ 会话 / 用量，底部是悬浮的玻璃胶囊标签栏
import { useMemo, useState } from 'react';
import { pickAndUpload } from '../lib/projectUploads';
import { currentAccount, useStore, type Limit, type Summary } from '../lib/store';
import { ago, kTok, level, levelText, pct, project, until } from '../lib/format';
import { AskBody } from './Ask';
import { LimitBanner } from './Limit';
import { AccountsUsage } from './Accounts';
import { SettingsPage } from './Prefs';
import { Edges, Elapsed, Icon, Mono, Ring } from './bits';
import { Swipe } from './Swipe';
import type { DelTarget } from './Sheets';

export type Tab = 'inbox' | 'all' | 'use' | 'set';
type Go = { open: (sid: string) => void; quota: () => void; context: (sid: string) => void; create: (cwd?: string) => void; remove: (t: DelTarget) => void };

export function limitLabel(l: Limit): string {
  if (l.kind === 'session') return '当前 5 小时';
  if (l.kind === 'weekly_all') return '本周 · 所有模型';
  const m = l.scope?.model?.display_name;
  if (m) return `本周 · ${m}`;
  return l.kind;
}

export function QuotaMeters({ limits }: { limits: Limit[] }) {
  return <>{limits.map(l => (
    <div className="meter" key={l.kind + (l.scope?.model?.display_name ?? '')}>
      <div className="meter-l1"><b>{limitLabel(l)}</b><span className="num" style={{ color: levelText(l.percent) }}>{l.percent}%</span></div>
      <div className="bar"><i style={{ width: `${l.percent}%`, background: l.percent >= 75 ? level(l.percent) : 'var(--accent)' }} /></div>
      <small>{until(l.resets_at)}</small>
    </div>
  ))}</>;
}

function Status() {
  const conn = useStore(s => s.conn);
  return <div className="h-sub"><span className={`dot ${conn === 'open' ? 'online' : 'offline'}`} />{conn === 'open' ? '电脑在线' : conn === 'connecting' ? '正在连接电脑…' : '连不上电脑，正在重试'}</div>;
}

const useSel = (sid: string) => useStore(st => st.open?.sid === sid);

function Row({ s, go, showDir }: { s: Summary; go: Go; showDir?: boolean }) {
  const sel = useSel(s.id);
  return (
    <button className={`row ${sel ? 'sel' : ''}`} onClick={() => go.open(s.id)}>
      <Mono cwd={s.cwd} />
      <div className="row-main">
        <div className="row-l1"><b>{s.title || project(s.cwd)}</b><span className="row-time">{ago(s.updated)}</span></div>
        <div className={`row-l2 ${s.state === 'waiting' ? 'waiting' : ''}`}>
          {s.state === 'running' ? <span className="spin" /> : s.state === 'waiting' ? <span className="dot waiting" /> : null}
          <span>{showDir ? s.cwd : `${project(s.cwd)} · ${s.preview || '—'}`}</span>
        </div>
      </div>
    </button>
  );
}

function Inbox({ list, go }: { list: Summary[]; go: Go }) {
  const usage = useStore(s => s.usage[currentAccount(s)]);
  const acct = useStore(s => (s.accounts.length > 1 ? s.accounts.find(a => a.id === currentAccount(s))?.name : undefined));
  const waiting = list.filter(s => s.state === 'waiting');
  const running = list.filter(s => s.state === 'running');
  const recent = list.filter(s => s.state === 'idle' && Date.now() - s.updated < 2 * 86400e3).slice(0, 8);
  const session = usage?.limits.find(l => l.kind === 'session');
  const weekly = usage?.limits.find(l => l.kind === 'weekly_all');
  return (
    <div className="home"><div className="aura" />
      <div className="h-title">{waiting.length ? `${waiting.length} 件事等你` : '待处理'}</div>
      <Status />
      {session && (
        <button className="quota-row" onClick={go.quota}>
          <Ring p={session.percent} size={34} stroke={4} label />
          <div><b>{acct ? `${acct} · ` : ''}5 小时额度已用 {session.percent}%</b><span>{until(session.resets_at)}{weekly ? ` · 本周 ${weekly.percent}%` : ''}</span></div>
          <Icon n="chev" />
        </button>
      )}
      {waiting.length > 0 ? (
        <div className="cards">{waiting.map(s => (
          <div className="card ask" key={s.id}>
            <div className="card-h"><Mono cwd={s.cwd} size={30} /><b>{s.title || project(s.cwd)}</b><span>{ago(s.pending?.[0]?.at ?? s.updated)}</span></div>
            {s.pending?.[0] && <AskBody sid={s.id} p={s.pending[0]} />}
            <button className="card-open" onClick={() => go.open(s.id)}>查看完整对话 <Icon n="chev" /></button>
          </div>
        ))}</div>
      ) : (
        <div className="empty"><Icon n="check" /><b>都处理完了</b>Claude 需要你的时候会出现在这里</div>
      )}
      {list.some(s => s.limit) && <>
        <div className="sec-h"><span>等额度恢复</span></div>
        <div className="cards">{list.filter(s => s.limit).map(s => (
          <div className="card" key={s.id}>
            <div className="card-h"><Mono cwd={s.cwd} size={30} /><b>{s.title || project(s.cwd)}</b></div>
            <LimitBanner s={s} className="flat" />
            <button className="card-open" onClick={() => go.open(s.id)}>查看完整对话 <Icon n="chev" /></button>
          </div>
        ))}</div>
      </>}
      {running.length > 0 && <>
        <div className="sec-h"><span>正在干活</span><span className="num">{running.length}</span></div>
        <div className="group">{running.map(s => (
          <button className="row run-row" key={s.id} onClick={() => go.open(s.id)}>
            <div className="run-l1"><Mono cwd={s.cwd} size={26} /><b>{s.title || project(s.cwd)}</b><span>{s.turn_at ? <Elapsed from={s.turn_at} /> : ago(s.updated)}</span></div>
            <div className="run-now"><span className="spin" /><span>{s.preview || '正在干活…'}</span></div>
          </button>
        ))}</div>
      </>}
      {recent.length > 0 && <>
        <div className="sec-h"><span>最近</span><span className="num">{recent.length}</span></div>
        <div className="group">{recent.map(s => <Row key={s.id} s={s} go={go} />)}</div>
      </>}
    </div>
  );
}

const OPEN_KEY = 'kite.projects.open';
function loadOpen(): Record<string, boolean> {
  try { return JSON.parse(localStorage.getItem(OPEN_KEY) ?? '{}'); } catch { return {}; }
}

/** 一个项目里最需要注意的状态：等你处理 > 正在干活 > 进程在线 */
function groupState(items: Summary[]): string {
  if (items.some(s => s.state === 'waiting')) return 'waiting';
  if (items.some(s => s.state === 'running')) return 'running';
  if (items.some(s => s.live)) return 'online';
  return '';
}

function All({ list, go }: { list: Summary[]; go: Go }) {
  const [q, setQ] = useState('');
  const [open, setOpen] = useState(loadOpen);
  const shown = list.filter(s => !q || (s.title + s.cwd + s.preview).toLowerCase().includes(q.toLowerCase()));
  const groups = useMemo(() => {
    const m = new Map<string, Summary[]>();
    for (const s of shown) m.set(s.cwd, [...(m.get(s.cwd) ?? []), s]);
    return [...m.entries()].map(([cwd, items]) => ({ cwd, items })); // list 已按时间排好，组的顺序就是最近活动的顺序
  }, [shown]);
  const isOpen = (cwd: string, i: number, items: Summary[]) => !!q || (open[cwd] ?? (i === 0 || items.some(s => s.state !== 'idle')));
  const toggle = (cwd: string, cur: boolean) => setOpen(o => {
    const n = { ...o, [cwd]: !cur };
    try { localStorage.setItem(OPEN_KEY, JSON.stringify(n)); } catch { /* 无痕模式 */ }
    return n;
  });
  return (
    <div className="home"><div className="aura" />
      <div className="h-title">会话</div>
      <div className="h-sub">最近 7 天 · {groups.length} 个项目 · {list.length} 个会话</div>
      <label className="search"><Icon n="search" /><input value={q} onChange={e => setQ(e.target.value)} placeholder="搜索会话" /></label>
      <div className="sec-h" />
      {groups.length ? <div className="group">{groups.map(({ cwd, items }, i) => {
        const o = isOpen(cwd, i, items);
        const st = groupState(items);
        return (
          <div key={cwd}>
            <Swipe label={`删除 ${project(cwd)} 的全部会话`} onAction={() => go.remove({ kind: 'project', cwd })}>
              <div className="proj">
                <button className="proj-btn" onClick={() => toggle(cwd, o)} aria-expanded={o} title={cwd}>
                  <span className={`chev ${o ? 'open' : ''}`}><Icon n="chev" /></span>
                  <span className="folder"><Icon n="folder" /></span>
                  <b>{project(cwd)}</b>
                </button>
                <span className="proj-meta">{st && <span className={`dot ${st}`} />}<span className="num">{items.length}</span></span>
                <button className="proj-up" onClick={() => pickAndUpload(cwd)} aria-label={`上传文件到 ${project(cwd)}`}><Icon n="upload" /></button>
                <button className="proj-add" onClick={() => go.create(cwd)} aria-label={`在 ${project(cwd)} 新开会话`}><Icon n="plus" /></button>
              </div>
            </Swipe>
            {o && items.map(s => (
              <SessRow key={s.id} s={s} go={go} />
            ))}
          </div>
        );
      })}</div> : <div className="empty"><b>没有找到</b></div>}
    </div>
  );
}

function SessRow({ s, go }: { s: Summary; go: Go }) {
  const sel = useSel(s.id);
  // 正在干活、等你处理的会话不能删，左滑也不出按钮
  return (
    <Swipe label={`删除会话 ${s.title || '未命名会话'}`} disabled={s.state !== 'idle'} onAction={() => go.remove({ kind: 'session', sid: s.id })}>
      <button className={`sess-row ${sel ? 'sel' : ''}`} onClick={() => go.open(s.id)}>
        <div className="row-l1"><b>{s.title || '未命名会话'}</b><span className="row-time">{ago(s.updated)}</span></div>
        <div className={`row-l2 ${s.state === 'waiting' ? 'waiting' : ''}`}>
          {s.state === 'running' ? <span className="spin" /> : s.state === 'waiting' ? <span className="dot waiting" /> : null}
          <span>{s.preview || '—'}</span>
        </div>
      </button>
    </Swipe>
  );
}

function Use({ list, go }: { list: Summary[]; go: Go }) {
  const withCtx = list.filter(s => s.ctx?.used && s.ctx?.window);
  return (
    <div className="home"><div className="aura" />
      <div className="h-title">用量</div>
      <Status />
      <div className="sec-h"><span>订阅额度</span></div>
      <AccountsUsage wrap="group" />
      <div className="sec-h"><span>各会话上下文</span><span>点开看明细</span></div>
      {withCtx.length ? <div className="group">{withCtx.map(s => {
        const p = pct(s.ctx.used, s.ctx.window);
        return (
          <button className="ctx-row" key={s.id} onClick={() => go.context(s.id)}>
            <div className="meter-l1"><b>{s.title || project(s.cwd)}</b><span className="num">{kTok(s.ctx.used)} / {kTok(s.ctx.window)}</span></div>
            <div className="bar"><i style={{ width: `${p}%`, background: p >= 75 ? level(p) : 'var(--accent)' }} /></div>
          </button>
        );
      })}</div> : <div className="empty"><b>还没有数据</b>在 Kite 里聊过的会话会显示上下文用量</div>}
    </div>
  );
}

export function Home({ tab, setTab, go }: { tab: Tab; setTab: (t: Tab) => void; go: Go }) {
  const sessions = useStore(s => s.sessions);
  const list = useMemo(() => Object.values(sessions).sort((a, b) => b.updated - a.updated), [sessions]);
  const waiting = list.filter(s => s.state === 'waiting').length;
  const T = ({ k, n, label, badge }: { k: Tab; n: 'tray' | 'bubble' | 'gauge' | 'gear'; label: string; badge?: number }) => (
    <button className={`tab ${tab === k ? 'on' : ''}`} onClick={() => setTab(k)} aria-current={tab === k}>
      <Icon n={n} />{label}{badge ? <span className="badge">{badge}</span> : null}
    </button>
  );
  return (
    <div className="screen">
      <div className="scroll">
        {tab === 'inbox' && <Inbox list={list} go={go} />}
        {tab === 'all' && <All list={list} go={go} />}
        {tab === 'use' && <Use list={list} go={go} />}
        {tab === 'set' && <SettingsPage />}
      </div>
      <Edges />
      <div className="float-top"><span />
        <button className="gbtn glass" onClick={() => go.create()} aria-label="新会话"><Icon n="compose" /></button></div>
      <div className="float-bottom">
        <div className="tabbar glass"><T k="inbox" n="tray" label="待处理" badge={waiting} /><T k="all" n="bubble" label="会话" /><T k="use" n="gauge" label="用量" /><T k="set" n="gear" label="设置" /></div>
      </div>
    </div>
  );
}
