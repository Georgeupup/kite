// 和 kitecode 的连接，以及界面要用的全部状态。
// 一条 WebSocket：agent 广播的变化直接改状态；发出的指令带 nonce，等回执。
// iPhone 切到后台会断线，回到前台（visibilitychange）立刻重连，重新拿快照、重新打开当前会话。
import { useSyncExternalStore } from 'react';
import type { Raw } from './transcript';
import { checkLogin, loadMe } from './relay';

export type Pending = { request_id: string; tool: string; input: any; title?: string; description?: string; at?: number };
export type Summary = {
  id: string; cwd: string; title: string; preview: string; updated: number;
  state: 'waiting' | 'running' | 'idle'; live: boolean; model?: string | null;
  /** 这一轮从什么时候开始干活（毫秒）；空闲时没有 */
  turn_at?: number | null;
  ctx: { used?: number | null; window?: number | null }; error?: string | null; pending?: Pending[];
  model_choice?: string | null; mode?: Mode; effort?: Effort | null;
  /** 额度用完了：resets_at 是 Unix 秒；auto = 恢复后自动继续 */
  limit?: { resets_at: number; kind: string; auto: boolean } | null;
  /** 用哪个 Claude 账号（'default' = 本机账号） */
  account?: string;
  /** 预测的下一句（设置里开了预测回复才有） */
  suggestion?: string | null;
};
/** 设置页的选项（agent 的 settings.rs） */
export type KiteSettings = { prompt_suggestions: boolean; compact_window: number | null; auto_compact: boolean; warmup: Warmup };
/** 定时触发对话：每天这些时间点（tz_offset 时区的 HH:MM）给每个登录的账号发一句，提前开始 5 小时额度窗口 */
export type Warmup = { enabled: boolean; times: string[]; tz_offset: number };
/** 某个账号最近一次定时触发的结果；at 毫秒，resets_at 秒 */
export type WarmupLast = { at: number; result: 'skipped' | 'waiting' | 'sending' | 'sent' | 'failed'; resets_at?: number | null; error?: string | null };
export const WARMUP_DEFAULT = ['07:00', '12:00', '17:00', '22:00'];
export type Account = {
  id: string; name: string; logging_in?: boolean;
  /** logged_in 为 null：没读出来 */
  status?: { logged_in: boolean | null; email?: string | null; plan?: string | null; error?: string } | null;
};
export type Mode = 'manual' | 'acceptEdits' | 'plan' | 'auto' | 'bypassPermissions';
export type Model = { value: string; name: string; description?: string; efforts?: Effort[] };
export type Effort = 'low' | 'medium' | 'high' | 'xhigh' | 'max';
/** 新会话或运行中切换的设置；effort 用 'default' 表示恢复模型默认 */
export type Prefs = { model?: string; mode?: Mode; effort?: Effort | 'default'; account?: string };
export type Limit = { kind: string; group: string; percent: number; resets_at: string; scope: any; severity: string; is_active: boolean };

type State = {
  conn: 'connecting' | 'open' | 'closed';
  /** 主人，还是主人共享给的成员（成员只看得到自己的会话，设置大多不能改） */
  role: 'owner' | 'member';
  /** 共享给朋友：成员的家目录放在哪、主人有没有填成员用的 Claude 令牌（只有主人有） */
  friends: { dir: string; token: boolean } | null;
  sessions: Record<string, Summary>;
  root: string;
  /** 打开的会话。`start`：前面还有几条没拿（往上翻时再取）；`older`：正在取更早的 */
  open: { sid: string; msgs: Raw[]; loading: boolean; start: number; older?: boolean } | null;
  /** 各账号的订阅额度（账号 ID → 额度） */
  usage: Record<string, { limits: Limit[]; at: number }>;
  usageErr: Record<string, string>;
  accounts: Account[];
  settings: KiteSettings;
  /** 账号 ID → 最近一次定时触发的结果 */
  warmup: Record<string, WarmupLast>;
  context: Record<string, any>;
  dirs: { name: string; path: string }[];
  /** 最近一次选的模型、权限模式、强度：新会话默认用它 */
  defaults: Prefs;
  /** 正在全屏预览的图片 */
  preview: { imgs: string[]; i: number } | null;
  models: Model[];
  toast: { text: string; at: number } | null;
};

let state: State = { conn: 'connecting', role: 'owner', friends: null, sessions: {}, root: '', open: null, usage: {}, usageErr: {}, accounts: [], settings: { prompt_suggestions: false, compact_window: null, auto_compact: true, warmup: { enabled: false, times: WARMUP_DEFAULT, tz_offset: 0 } }, warmup: {}, context: {}, dirs: [], models: [], toast: null, defaults: {}, preview: null };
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

/** 握手多久没成就放弃重来（中美线路丢包时，握手可能卡几十秒） */
const CONNECT_TIMEOUT = 8000;
/** 心跳：多久没收到任何东西才去试探；试探后多久还是什么都没收到才算断了。
 *  中美线路丢包时，一条大消息（打开长对话）可能要传好几秒，回执排在它后面：等得太短会把慢但活着的连接误杀，
 *  重连后又从头传，永远传不完 */
const QUIET = 20000;
const PING_TIMEOUT = 10000;
/** 在后台待了这么久再回来，连接多半已经被系统掐掉了：不试探，直接重连 */
const STALE_AFTER = 30000;

export function connect() {
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return;
  clearTimeout(timer);
  set({ conn: 'connecting' });
  const sock = new WebSocket(url());
  ws = sock;
  const guard = window.setTimeout(() => { if (sock.readyState === WebSocket.CONNECTING) lost(sock, true); }, CONNECT_TIMEOUT);
  sock.onopen = () => {
    clearTimeout(guard);
    retry = 0;
    lastRecv = Date.now();
    set({ conn: 'open' });
    const o = state.open;
    if (o) requestOpen(o.sid);
    send({ op: 'accounts' });
    void loadMe();
  };
  sock.onmessage = e => { lastRecv = Date.now(); try { onEvent(JSON.parse(e.data)); } catch { /* 忽略坏消息 */ } };
  sock.onclose = () => { clearTimeout(guard); lost(sock, false); };
}

/** 这条连接没了（或者认定它已经死了）：丢掉它，重连。`now`：马上重连，不退避 */
function lost(sock: WebSocket, now: boolean) {
  if (ws !== sock) return;
  ws = null;
  sock.onopen = sock.onmessage = sock.onclose = null;
  try { sock.close(); } catch { /* 已经关了 */ }
  set({ conn: now ? 'connecting' : 'closed' });
  checkLogin();
  for (const w of waiters.values()) w.err(new Error('连接断开了'));
  waiters.clear();
  clearTimeout(timer);
  if (now) { retry = 0; connect(); }
  else timer = window.setTimeout(connect, Math.min(1000 * 2 ** retry++, 5000));
}

/** 最近一次收到消息的时间 */
let lastRecv = 0;
let probing = false;

/** 试探连接还活着没有：iPhone 从后台回来时，连接常常显示“已连接”其实早断了，不试探要等很久才发现。
 *  发一个 ping，之后这段时间里收到任何消息（不只是回执）都算活着 */
function probe() {
  const sock = ws;
  if (!sock || sock.readyState !== WebSocket.OPEN || probing) return;
  probing = true;
  const sent = Date.now();
  call({ op: 'ping' }).catch(() => { /* 旧版 agent 回“不认识的指令”也算回应 */ });
  window.setTimeout(() => {
    probing = false;
    if (ws === sock && lastRecv < sent) lost(sock, true);
  }, PING_TIMEOUT);
}

let hiddenAt = 0;
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'hidden') { hiddenAt = Date.now(); return; }
  if (!ws || ws.readyState === WebSocket.CLOSED || ws.readyState === WebSocket.CLOSING) { retry = 0; connect(); return; }
  if (ws.readyState === WebSocket.CONNECTING) return; // 握手超时会接手
  if (hiddenAt && Date.now() - hiddenAt > STALE_AFTER) lost(ws, true);
  else probe();
});
window.addEventListener('online', () => { if (ws?.readyState === WebSocket.OPEN) probe(); else { retry = 0; connect(); } });
window.setInterval(() => { if (document.visibilityState === 'visible' && Date.now() - lastRecv > QUIET) probe(); }, 5000);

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
      set(s => ({ sessions, root: ev.root, models: ev.models?.length ? ev.models : s.models, defaults: toPrefs(ev.defaults), settings: ev.settings ?? s.settings, warmup: ev.warmup ?? s.warmup,
        role: ev.role === 'member' ? 'member' : 'owner', friends: ev.friends ?? null }));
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
    case 'removed': {
      const gone = new Set<string>(ev.sids ?? []);
      for (const id of gone) cache.delete(id);
      set(s => ({
        sessions: Object.fromEntries(Object.entries(s.sessions).filter(([id]) => !gone.has(id))),
        open: s.open && gone.has(s.open.sid) ? null : s.open,
      }));
      break;
    }
    case 'resync':
      send({ op: 'snapshot' });
      if (state.open) requestOpen(state.open.sid);
      break;
    case 'rate':
      // 额度状态变了：顺手刷新一次
      refreshUsage(true, ev.account);
      break;
    case 'accounts':
      set({ accounts: ev.accounts ?? [] });
      break;
    case 'settings':
      if (ev.settings) set({ settings: ev.settings });
      break;
    case 'warmup':
      set({ warmup: ev.warmup ?? {} });
      break;
    case 'friend_token':
      set(s => ({ friends: s.friends ? { ...s.friends, token: !!ev.set } : s.friends }));
      break;
    case 'models':
      set({ models: ev.models });
      break;
    case 'context':
      set(s => ({ context: { ...s.context, [ev.sid]: ev.data } }));
      break;
    case 'usage': {
      const id = ev.account ?? 'default';
      set(s => ({ usage: { ...s.usage, [id]: { limits: ev.data?.limits ?? [], at: Date.now() } }, usageErr: { ...s.usageErr, [id]: '' } }));
      break;
    }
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
  return { model: d.model ?? undefined, mode: d.mode ?? undefined, effort: d.effort ?? undefined, account: d.account ?? undefined };
}
export function showImages(imgs: string[], i = 0) { set({ preview: { imgs, i } }); }
export function closePreview() { set({ preview: null }); }
export function stepPreview(d: number) {
  set(s => s.preview ? { preview: { ...s.preview, i: (s.preview.i + d + s.preview.imgs.length) % s.preview.imgs.length } } : {});
}
export function setLimitAuto(sid: string, auto: boolean, dismiss = false) {
  send({ op: 'limit', sid, auto, dismiss });
}
/** 删掉会话（电脑上的对话记录也删掉，不能恢复）。正在用的会话电脑会拒绝 */
export async function deleteSession(sid: string): Promise<number> {
  return (await call<{ count: number }>({ op: 'delete', sid })).count;
}
/** 删掉一个项目（工作目录）下的全部会话，返回删了几个；项目文件夹本身不动 */
export async function deleteProject(cwd: string): Promise<number> {
  return (await call<{ count: number }>({ op: 'delete_project', cwd })).count;
}
export function renameSession(sid: string, title: string) { send({ op: 'rename', sid, title }); }
export function interrupt(sid: string) { send({ op: 'interrupt', sid }); }
export function fetchContext(sid: string) { send({ op: 'context', sid }); }
export function fetchDirs() { send({ op: 'dirs' }); }
/** 会话目录里论文自定义的 LaTeX 宏（名字 → 展开），渲染公式用 */
export async function texMacros(cwd: string): Promise<Record<string, string>> {
  return (await call<{ macros?: Record<string, string> }>({ op: 'tex_macros', cwd })).macros ?? {};
}
/** 在根目录下新建文件夹，返回它的完整路径 */
export async function createDir(name: string): Promise<string> {
  const r = await call<{ created: string }>({ op: 'mkdir', name });
  return r.created;
}

const usageBusy = new Set<string>();
export async function refreshUsage(force = false, account = 'default') {
  if (usageBusy.has(account)) return;
  usageBusy.add(account);
  try { await call({ op: 'usage', force, account }); }
  catch (e) { set(s => ({ usageErr: { ...s.usageErr, [account]: (e as Error).message } })); }
  finally { usageBusy.delete(account); }
}

/** 改设置（只传要改的项）；compact_window 传 null 恢复默认 */
export async function saveSettings(patch: Partial<Omit<KiteSettings, 'warmup'>> & { warmup?: Partial<Warmup> }) {
  const r = await call<{ settings: KiteSettings }>({ op: 'settings', settings: patch });
  set({ settings: r.settings });
}

/** 改定时触发对话。每次都带上这台设备的时区：时间点按你这边的钟算，不按电脑的 */
export function saveWarmup(patch: Partial<Warmup>) {
  return saveSettings({ warmup: { ...patch, tz_offset: -new Date().getTimezoneOffset() } });
}

/** 马上给每个登录的账号触发一次（窗口还开着的会跳过） */
export function warmupNow() {
  return call({ op: 'warmup_now' });
}

// ---------- Claude 账号 ----------
/** 新会话默认用的账号：最近一次选的，删掉了就回到本机账号 */
export function currentAccount(s: State): string {
  const a = s.defaults.account;
  return a && s.accounts.some(x => x.id === a) ? a : 'default';
}
export function fetchAccounts(force = false) { send({ op: 'accounts', force }); }
export async function addAccount(name: string): Promise<string> {
  return (await call<{ id: string }>({ op: 'account_add', name })).id;
}
export async function removeAccount(id: string) { await call({ op: 'account_remove', id }); }
/** 开始登录，返回要在浏览器里打开的登录页 */
export async function loginStart(id: string): Promise<string> {
  return (await call<{ url: string }>({ op: 'login_start', id })).url;
}
/** 交上授权码，返回登录后的状态 */
export async function loginCode(id: string, code: string): Promise<NonNullable<Account['status']>> {
  return (await call<{ status: NonNullable<Account['status']> }>({ op: 'login_code', id, code })).status;
}
export function loginCancel(id: string) { send({ op: 'login_cancel', id }); }
/** 让会话换一个账号接着聊；卡在额度用完上时，换完会自动继续 */
export async function switchAccount(sid: string, account: string) { await call({ op: 'switch_account', sid, account }); }
/** 成员用的 Claude 令牌（claude setup-token 生成的）；null = 删掉 */
export async function setFriendToken(token: string | null) { await call({ op: 'friend_token', token }); }
/** 在手机上生成共享用的令牌：开始 → 授权链接；贴授权码 → 令牌直接存在电脑上（不经过网页） */
export async function tokenStart(): Promise<string> { return (await call<{ url: string }>({ op: 'token_start' })).url; }
export async function tokenCode(code: string) { await call({ op: 'token_code', code }); }
export function tokenCancel() { send({ op: 'token_cancel' }); }
