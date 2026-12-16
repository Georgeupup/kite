// Claude 账号：每个账号的额度和登录状态，添加账号、在手机上登录
import { useEffect, useState } from 'react';
import { addAccount, fetchAccounts, getState, loginCancel, loginCode, loginStart, refreshUsage, removeAccount, toast, useStore, type Account } from '../lib/store';
import { ago, hue } from '../lib/format';
import { Icon } from './bits';
import { QuotaMeters } from './Home';

const PLAN: Record<string, string> = { free: 'Free', pro: 'Pro', max: 'Max', max_5x: 'Max 5x', max_20x: 'Max 20x', team: 'Team', enterprise: 'Enterprise' };
const planName = (p?: string | null) => (p ? PLAN[p] ?? p : '');
/** 套餐徽章的颜色：Pro 橙、Max 紫、团队 / 企业蓝，其他灰 */
const planTone = (p: string) => (p === 'pro' ? 'orange' : p.startsWith('max') ? 'purple' : p === 'team' || p === 'enterprise' ? 'blue' : 'gray');

/** 账号的一行说明：邮箱 · 套餐，或者没登录 */
export function accountLine(a: Account): string {
  const st = a.status;
  if (!st) return '正在读取…';
  if (st.logged_in === null) return st.error ?? '读不出登录状态';
  if (!st.logged_in) return '还没登录';
  return [st.email, planName(st.plan)].filter(Boolean).join(' · ') || '已登录';
}

const DEFAULT: Account = { id: 'default', name: '本机账号' };

/** 复制到剪贴板。navigator.clipboard 只在 https / localhost 下有，局域网 http 打开时退回 execCommand */
export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard && window.isSecureContext) { await navigator.clipboard.writeText(text); return true; }
  } catch { /* 退回下面的办法 */ }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.setAttribute('readonly', '');
  ta.style.cssText = 'position:fixed;top:0;left:0;opacity:0';
  document.body.appendChild(ta);
  ta.select();
  ta.setSelectionRange(0, text.length);
  let ok = false;
  try { ok = document.execCommand('copy'); } catch { ok = false; }
  ta.remove();
  return ok;
}

function Login({ a }: { a: Account }) {
  const [url, setUrl] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const start = async () => {
    setBusy(true);
    try { setUrl(await loginStart(a.id)); } catch (e) { toast((e as Error).message); } finally { setBusy(false); }
  };
  const submit = async () => {
    if (!code.trim() || busy) return;
    setBusy(true);
    try {
      const st = await loginCode(a.id, code);
      setUrl(null); setCode('');
      refreshUsage(true, a.id);
      // 浏览器里登着的是别的账号时，授权的也是那个账号：额度不会多出来
      const twin = getState().accounts.find(x => x.id !== a.id && st.email && x.status?.email === st.email);
      toast(twin ? `登录好了，但它和“${twin.name}”是同一个 Claude 账号，额度不会多` : '登录好了');
    } catch (e) { toast((e as Error).message); } finally { setBusy(false); }
  };
  if (!url) return (
    <button className="btn sec" disabled={busy} onClick={start}>{busy ? '正在准备…' : '登录这个账号'}</button>
  );
  return (
    <form className="login" onSubmit={e => { e.preventDefault(); submit(); }}>
      <ol>
        <li>打开 Claude 的登录页，用<b>要加的那个账号</b>登录并授权。浏览器里已经登着别的账号时，先在 claude.ai 退出，或者用无痕标签页打开下面的链接。</li>
        <li>授权后页面上会显示一段授权码，复制下来贴到这里。</li>
      </ol>
      {/* 链接原样显示出来：可以复制到别的浏览器（比如无痕窗口、另一台设备）里打开 */}
      <div className="login-url mono">{url}</div>
      <div className="two">
        <a className="btn sec" href={url} target="_blank" rel="noreferrer">打开登录页</a>
        <button type="button" className="btn sec" onClick={async () => toast(await copyText(url) ? '链接已复制' : '复制不了，长按上面的链接手动复制')}>复制链接</button>
      </div>
      <input className="fb" value={code} onChange={e => setCode(e.target.value)} placeholder="授权码" autoComplete="off" autoCapitalize="off" autoCorrect="off" spellCheck={false} />
      <div className="two">
        <button type="button" className="btn sec" onClick={() => { loginCancel(a.id); setUrl(null); setCode(''); }}>取消</button>
        <button type="submit" className="btn pri" disabled={!code.trim() || busy}>{busy ? '正在登录…' : '完成登录'}</button>
      </div>
    </form>
  );
}

/** 一个账号的额度（用量页） */
function QuotaBlock({ a, multi }: { a: Account; multi: boolean }) {
  const usage = useStore(s => s.usage[a.id]);
  const err = useStore(s => s.usageErr[a.id]);
  const logged = a.status?.logged_in;
  useEffect(() => { if (logged) refreshUsage(false, a.id); }, [logged, a.id]);
  return (
    <div className="acct">
      {multi && <div className="acct-h"><b>{a.name}</b><span>{accountLine(a)}</span></div>}
      {logged === false ? <div className="muted">到“设置”里登录后显示额度</div>
        : usage ? <><QuotaMeters limits={usage.limits} /><small className="note">更新于 {ago(usage.at)}</small></>
        : <div className="muted">{err || '正在读取…'}</div>}
    </div>
  );
}

/** 一个账号的管理（设置页）：登录状态、登录、删除 */
function ManageBlock({ a }: { a: Account }) {
  const remove = async () => {
    if (!confirm(`删除账号“${a.name}”？会先在这台电脑上退出它的登录。对话记录不受影响。`)) return;
    try { await removeAccount(a.id); toast('删掉了'); } catch (e) { toast((e as Error).message); }
  };
  const st = a.status;
  const off = st?.logged_in === false || st?.logged_in === null;
  // 头像底色按名字取；本机账号固定用 Claude 的陶土色
  const av = a.id === 'default' ? '#D97757' : hue(a.name);
  return (
    <div className="acct">
      <div className="acct-id">
        <span className="avatar" style={{ '--av': av } as React.CSSProperties}>{[...a.name][0]?.toUpperCase()}</span>
        <div className="srow-t">
          <b>{a.name}{st?.logged_in && st.plan && <em className={`plan ${planTone(st.plan)}`}>{planName(st.plan)}</em>}</b>
          <small className={off ? 'warn' : ''}>{st?.logged_in ? st.email || '已登录' : accountLine(a)}</small>
        </div>
      </div>
      {a.status?.logged_in === false && <Login a={a} />}
      {a.id !== 'default' && <div className="acts"><button className="act danger" onClick={remove}>删除这个账号</button></div>}
    </div>
  );
}

function AddAccount() {
  const [name, setName] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  if (name === null) return (
    <button className="add-row" onClick={() => setName('')}><span className="tile" style={{ backgroundColor: 'var(--accent-bg)' }}><Icon n="plus" /></span>添加 Claude 账号</button>
  );
  const submit = async () => {
    if (!name.trim() || busy) return;
    setBusy(true);
    try { await addAccount(name); setName(null); } catch (e) { toast((e as Error).message); } finally { setBusy(false); }
  };
  return (
    <form className="ask" onSubmit={e => { e.preventDefault(); submit(); }}>
      <input className="fb" autoFocus value={name} maxLength={30} onChange={e => setName(e.target.value)} placeholder="给账号起个名字，比如“备用号”"
        onKeyDown={e => { if (e.key === 'Escape') { e.stopPropagation(); setName(null); } }} />
      <div className="two">
        <button type="button" className="btn sec" onClick={() => setName(null)}>取消</button>
        <button type="submit" className="btn pri" disabled={!name.trim() || busy}>添加</button>
      </div>
    </form>
  );
}

export type Wrap = 'group' | 'dcard' | 'none';
/** 卡片外壳：手机页面用 group，电脑用 dcard，弹出面板里不包 */
export function Box({ wrap, children }: { wrap: Wrap; children: React.ReactNode }) {
  return wrap === 'group' ? <div className="group"><div className="inset">{children}</div></div>
    : wrap === 'dcard' ? <div className="dcard dbox">{children}</div>
    : <div className="acct-box">{children}</div>;
}

function useAccounts() {
  const accounts = useStore(s => s.accounts);
  useEffect(() => { fetchAccounts(true); }, []);
  return accounts.length ? accounts : [DEFAULT];
}

/** 各账号的订阅额度（用量页、额度面板） */
export function AccountsUsage({ wrap }: { wrap: Wrap }) {
  const list = useAccounts();
  const multi = list.length > 1;
  return (
    <div className={`accts w-${wrap}`}>
      {list.map(a => <Box key={a.id} wrap={wrap}><QuotaBlock a={a} multi={multi} /></Box>)}
    </div>
  );
}

/** 账号管理（设置页） */
export function AccountsManage({ wrap }: { wrap: Wrap }) {
  const list = useAccounts();
  return (
    <div className={`accts w-${wrap}`}>
      {list.map(a => <Box key={a.id} wrap={wrap}><ManageBlock a={a} /></Box>)}
      <Box wrap={wrap}><div className="acct"><AddAccount /></div></Box>
    </div>
  );
}
