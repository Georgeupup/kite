// 和 kite-agent 的连接，以及界面要用的全部状态。
// 一条 WebSocket：agent 广播的变化直接改状态；发出的指令带 nonce，等回执。
// iPhone 切到后台会断线，回到前台（visibilitychange）立刻重连，重新拿快照、重新打开当前会话。
import { useSyncExternalStore } from 'react';
import type { Raw } from './transcript';

export type Pending = { request_id: string; tool: string; input: any; title?: string; description?: string; at?: number };
export type Summary = {
  id: string; cwd: string; title: string; preview: string; updated: number;
  state: 'waiting' | 'running' | 'idle'; live: boolean; model?: string | null;
  ctx: { used?: number | null; window?: number | null }; error?: string | null; pending?: Pending[];
  model_choice?: string | null; mode?: Mode; effort?: Effort | null;
  /** 额度用完了：resets_at 是 Unix 秒；auto = 恢复后自动继续 */
  limit?: { resets_at: number; kind: string; auto: boolean } | null;
};
export type Mode = 'manual' | 'acceptEdits' | 'plan' | 'auto' | 'bypassPermissions';
export type Model = { value: string; name: string; description?: string; efforts?: Effort[] };
export type Effort = 'low' | 'medium' | 'high' | 'xhigh' | 'max';
/** 新会话或运行中切换的设置；effort 用 'default' 表示恢复模型默认 */
export type Prefs = { model?: string; mode?: Mode; effort?: Effort | 'default' };
export type Limit = { kind: string; group: string; percent: number; resets_at: string; scope: any; severity: string; is_active: boolean };

type State = {
  conn: 'connecting' | 'open' | 'closed';
  sessions: Record<string, Summary>;
  root: string;
  /** 打开的会话。`start`：前面还有几条没拿（往上翻时再取）；`older`：正在取更早的 */
  open: { sid: string; msgs: Raw[]; loading: boolean; start: number; older?: boolean } | null;
  usage: { limits: Limit[]; at: number } | null;
  usageErr: string | null;
  context: Record<string, any>;
  dirs: { name: string; path: string }[];
  /** 最近一次选的模型、权限模式、强度：新会话默认用它 */
  defaults: Prefs;
  /** 正在全屏预览的图片 */
  preview: { imgs: string[]; i: number } | null;
  models: Model[];
  toast: { text: string; at: number } | null;
};

let state: State = { conn: 'connecting', sessions: {}, root: '', open: null, usage: null, usageErr: null, context: {}, dirs: [], models: [], toast: null, defaults: {}, preview: null };
const subs = new Set<() => void>();
function set(patch: Partial<State> | ((s: State) => Partial<State>)) {
  state = { ...state, ...(typeof patch === 'function' ? patch(state) : patch) };
  subs.forEach(f => f());
}
export function useStore<T>(pick: (s: State) => T): T {
  return useSyncExternalStore(cb => { subs.add(cb); return () => subs.delete(cb); }, () => pick(state));
}
export const getState = () => state;

export function toast(text: string) {
  set({ toast: { text, at: Date.now() } });
}

// ---------- 连接 ----------
let ws: WebSocket | null = null;
let retry = 0;
let timer: number | undefined;
let nonce = 0;
const waiters = new Map<number, { ok: (v: any) => void; err: (e: Error) => void }>();

function url() {
  return `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`;
}

export function connect() {
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return;
  clearTimeout(timer);
  set({ conn: 'connecting' });
  const sock = new WebSocket(url());
  ws = sock;
  sock.onopen = () => {
    retry = 0;
    set({ conn: 'open' });
    const o = state.open;
    if (o) requestOpen(o.sid);
  };
  sock.onmessage = e => { try { onEvent(JSON.parse(e.data)); } catch { /* 忽略坏消息 */ } };
  sock.onclose = () => {
    if (ws !== sock) return;
    ws = null;
    set({ conn: 'closed' });
    for (const w of waiters.values()) w.err(new Error('连接断开了'));
    waiters.clear();
    timer = window.setTimeout(connect, Math.min(1000 * 2 ** retry++, 15000));
  };
}

document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible' && (!ws || ws.readyState !== WebSocket.OPEN)) { retry = 0; connect(); }
});
window.addEventListener('online', () => { retry = 0; connect(); });

function send(cmd: Record<string, unknown>) {
  if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(cmd));
}

// ---------- 打开过的会话留在内存里：再进来先显示，再只拿新增的 ----------
// 序号只在 agent 的一次运行里稳定，所以带上 epoch；agent 重启过，电脑会整段重发
const CACHE_MAX = 12;
const cache = new Map<string, { epoch: number; msgs: Raw[]; start: number }>();
function remember(sid: string, epoch: number | undefined, msgs: Raw[], start: number) {
  if (epoch == null) return;
  cache.delete(sid);
  cache.set(sid, { epoch, msgs, start });
  while (cache.size > CACHE_MAX) cache.delete(cache.keys().next().value!);
}
const lastSeq = (msgs: Raw[]): number => (msgs.length ? msgs[msgs.length - 1]._seq ?? 0 : 0);
function requestOpen(sid: string, full = false) {
  const c = full ? undefined : cache.get(sid);
  send(c ? { op: 'open', sid, since: lastSeq(c.msgs), epoch: c.epoch } : { op: 'open', sid });
}

/** 发指令并等回执（`sent`、`context`、`usage`、`dirs`，或 `error`） */
function call<T = any>(cmd: Record<string, unknown>): Promise<T> {
  return new Promise((ok, err) => {
    if (ws?.readyState !== WebSocket.OPEN) return err(new Error('还没连上电脑'));
    const n = ++nonce;
    waiters.set(n, { ok, err });
    ws.send(JSON.stringify({ ...cmd, nonce: n }));
    setTimeout(() => { if (waiters.delete(n)) err(new Error('电脑没有回应')); }, 60000);
  });
}

function settle(ev: any) {
  const w = waiters.get(ev.nonce);
  if (!w) return false;
  waiters.delete(ev.nonce);
  ev.t === 'error' ? w.err(new Error(ev.msg)) : w.ok(ev);
  return true;
}

function onEvent(ev: any) {
  if (ev.nonce != null && settle(ev)) { /* 回执也可能带数据，继续往下处理 */ }
  switch (ev.t) {
    case 'snapshot': {
      const sessions: Record<string, Summary> = {};
      for (const s of ev.sessions) sessions[s.id] = s;
      set(s => ({ sessions, root: ev.root, models: ev.models?.length ? ev.models : s.models, defaults: toPrefs(ev.defaults) }));
      break;
    }
    case 'defaults':
      set({ defaults: toPrefs(ev.defaults) });
      break;
    case 'session':
      set(s => ({ sessions: { ...s.sessions, [ev.session.id]: ev.session } }));
      break;
    case 'history': {
      const c = cache.get(ev.sid);
      let msgs: Raw[] = ev.msgs;
      let start: number = ev.start ?? 0;
      if (ev.since > 0) {
        if (!c || c.epoch !== ev.epoch) { requestOpen(ev.sid, true); break; } // 手里没有前面那段：整段重拿
        msgs = [...c.msgs.filter(m => (m._seq ?? 0) <= ev.since), ...ev.msgs];
        start = c.start;
      }
      remember(ev.sid, ev.epoch, msgs, start);
      set(s => ({
        open: s.open?.sid === ev.sid ? { sid: ev.sid, msgs, loading: false, start } : s.open,
        sessions: { ...s.sessions, [ev.sid]: ev.session },
      }));
      break;
    }
    case 'older': {
      const c = cache.get(ev.sid);
      const o = state.open;
      if (!o || o.sid !== ev.sid) break;
      if (!c || c.epoch !== ev.epoch) { requestOpen(ev.sid, true); break; }
      const first = o.msgs[0]?._seq ?? Infinity;
      const msgs = [...(ev.msgs as Raw[]).filter(m => (m._seq ?? 0) < first), ...o.msgs];
      remember(ev.sid, ev.epoch, msgs, ev.start);
      set({ open: { ...o, msgs, start: ev.start, older: false } });
      break;
    }
    case 'msg':
      set(s => {
        const o = s.open;
        if (!o || o.sid !== ev.sid) return {};
        const last = lastSeq(o.msgs);
        if (ev.m._seq <= last) return {};
        if (ev.m._seq > last + 1) { requestOpen(ev.sid); return {}; } // 漏了消息：把缺的补上
        const msgs = [...o.msgs, ev.m];
        remember(ev.sid, cache.get(ev.sid)?.epoch, msgs, o.start);
        return { open: { ...o, msgs } };
      });
      break;
    case 'resync':
      send({ op: 'snapshot' });
      if (state.open) requestOpen(state.open.sid);
      break;
    case 'rate':
      // 额度状态变了：顺手刷新一次
      refreshUsage(true);
      break;
    case 'models':
      set({ models: ev.models });
      break;
    case 'context':
      set(s => ({ context: { ...s.context, [ev.sid]: ev.data } }));
      break;
    case 'usage':
      set({ usage: { limits: ev.data?.limits ?? [], at: Date.now() }, usageErr: null });
      break;
    case 'dirs':
      set({ dirs: ev.dirs, root: ev.root });
      break;
    case 'error':
      if (ev.op === 'older' && state.open?.older) set({ open: { ...state.open, older: false } });
      if (ev.nonce == null) toast(ev.msg);
      break;
  }
}

// ---------- 指令 ----------
export function openSession(sid: string) {
  const c = cache.get(sid);
  const keep = state.open?.sid === sid ? state.open : null;
  set({ open: { sid, msgs: c?.msgs ?? keep?.msgs ?? [], start: c?.start ?? keep?.start ?? 0, loading: true } });
  requestOpen(sid);
}
/** 往上翻到顶：取更早的一页 */
export function loadOlder(sid: string) {
  const o = state.open;
  const c = cache.get(sid);
  if (!o || o.sid !== sid || o.older || o.start <= 0 || !c || !o.msgs.length) return;
  set({ open: { ...o, older: true } });
  send({ op: 'older', sid, before: o.msgs[0]._seq, epoch: c.epoch });
}
export function closeSession() {
  set({ open: null });
}
export async function sendMessage(sid: string | null, text: string, images: { media_type: string; data: string }[] = [], cwd?: string, opts: Prefs = {}): Promise<string> {
  const r = await call<{ sid: string }>({ op: 'send', sid, text, images, cwd, ...opts });
  return r.sid;
}
export function answer(sid: string, request_id: string, allow: boolean, opts: { always?: boolean; updatedInput?: any; message?: string } = {}) {
  send({ op: 'answer', sid, request_id, allow, ...opts });
}
export function configure(sid: string, opts: Prefs) {
  send({ op: 'configure', sid, ...opts });
}
/** 额度用完后：恢复时自动继续（auto），或者不继续并收起提示（dismiss） */
function toPrefs(d: any): Prefs {
  if (!d) return {};
  return { model: d.model ?? undefined, mode: d.mode ?? undefined, effort: d.effort ?? undefined };
}
export function showImages(imgs: string[], i = 0) { set({ preview: { imgs, i } }); }
export function closePreview() { set({ preview: null }); }
export function stepPreview(d: number) {
  set(s => s.preview ? { preview: { ...s.preview, i: (s.preview.i + d + s.preview.imgs.length) % s.preview.imgs.length } } : {});
}
export function setLimitAuto(sid: string, auto: boolean, dismiss = false) {
  send({ op: 'limit', sid, auto, dismiss });
}
export function renameSession(sid: string, title: string) { send({ op: 'rename', sid, title }); }
export function interrupt(sid: string) { send({ op: 'interrupt', sid }); }
export function fetchContext(sid: string) { send({ op: 'context', sid }); }
export function fetchDirs() { send({ op: 'dirs' }); }
/** 在根目录下新建文件夹，返回它的完整路径 */
export async function createDir(name: string): Promise<string> {
  const r = await call<{ created: string }>({ op: 'mkdir', name });
  return r.created;
}

let usageBusy = false;
export async function refreshUsage(force = false) {
  if (usageBusy) return;
  usageBusy = true;
  try { await call({ op: 'usage', force }); }
  catch (e) { set({ usageErr: (e as Error).message }); }
  finally { usageBusy = false; }
}
