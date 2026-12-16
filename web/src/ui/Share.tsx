// 设置页的“共享给朋友”（只有电脑的主人看得到），放在 Kite 账号下面：一个大框，上面是朋友列表和“添加朋友”，
// 下面嵌着共享用的 Claude 令牌（主人自己的账号，所有朋友共用一个）。令牌在这里点“生成”：电脑在后台跑 claude setup-token，
// 你在手机上授权、贴回授权码，令牌直接存在电脑上，不经过网页。
// 朋友各自一个 Linux 用户和文件夹，只看得到自己的会话；主人也看不到朋友的。详见 agent 的 spaces.rs、token_flow.rs
import { useState } from 'react';
import { setFriendToken, toast, tokenCancel, tokenCode, tokenStart, useStore } from '../lib/store';
import { addMember, createInvite, removeMember, useMe } from '../lib/relay';
import { Box, copyText, type Wrap } from './Accounts';
import { Icon, Tile } from './bits';
import type { Head } from './Prefs';

export function ShareSection({ wrap, H }: { wrap: Wrap; H: Head }) {
  const me = useMe();
  const friends = useStore(s => s.friends);
  const pc = me?.computers.find(c => c.id === me.current);
  if (!friends) return null;
  const members = pc?.role === 'owner' ? pc.members ?? [] : [];
  return (
    <>
      <H help={<>
        <p>把这台电脑共享给别的 Kite 账号，朋友就能在自己的手机上用这台电脑上的 Claude。</p>
        <p>每个朋友有一个单独的文件夹（{friends.dir}/用户名），Claude 只能在里面干活，读不到你和其他人的文件。你们互相看不到对方的会话。</p>
        <p>朋友用的是你的 Claude 账号，不用自己登录 Claude，额度大家一起用。下面的令牌生成一次，所有朋友共用。</p>
        <p>步骤：点“邀请朋友”生成注册链接发给他；他建好账号后把用户名发给你；你在“添加朋友”里填上，他刷新一下就能用了。</p>
      </>}>共享给朋友</H>
      <Box wrap={wrap}>
        {/* 自己管行距：手机和电脑一样 */}
        <div className="share">
          {me && pc?.role === 'owner'
            ? <>
              {members.map(m => <Member key={m} pc={pc.id} name={m} dir={`${friends.dir}/${m}`} />)}
              <Invite />
              <AddMember pc={pc.id} />
            </>
            : <p className="note">通过 bykite.app 登录后才能添加朋友。</p>}
          <div className="ssub"><Token set={friends.token} /></div>
        </div>
      </Box>
    </>
  );
}

function Member({ pc, name, dir }: { pc: string; name: string; dir: string }) {
  const remove = async () => {
    if (!confirm(`不再共享给 ${name}？他马上会被断开。他文件夹里的文件和对话记录留在电脑上，不会删。`)) return;
    try { await removeMember(pc, name); } catch (e) { toast((e as Error).message); }
  };
  return (
    <div className="srow">
      <Tile n="person" c="var(--teal)" />
      <div className="srow-t"><b>{name}</b><small>{dir}</small></div>
      <button className="wbtn danger" onClick={remove}>移除</button>
    </div>
  );
}

/** 生成注册链接发给朋友。朋友注册好以后会把用户名发回来 */
function Invite() {
  const [inv, setInv] = useState<{ url: string; hours: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const make = async () => {
    setBusy(true);
    try { setInv(await createInvite()); } catch (e) { toast((e as Error).message); } finally { setBusy(false); }
  };
  if (!inv) return (
    <button className="add-row" disabled={busy} onClick={make}>
      <span className="tile" style={{ backgroundColor: 'var(--green)' }}><Icon n="bubble" /></span>{busy ? '正在生成…' : '邀请朋友'}
    </button>
  );
  const text = `我把电脑上的 Claude 共享给你用。打开这个链接建一个 Kite 账号，建好后把用户名发给我：\n${inv.url}`;
  const share = async () => {
    if (navigator.share) {
      try { await navigator.share({ text }); return; } catch { /* 取消了，或者不支持：退回复制 */ }
    }
    toast(await copyText(text) ? '已复制，发给朋友吧' : '复制不了，长按上面的链接手动复制');
  };
  return (
    <div className="login">
      <ol>
        <li>把链接发给朋友，他打开后自己设用户名和密码。</li>
        <li>他建好后会把用户名发给你，填到下面的“添加朋友”里。</li>
      </ol>
      <div className="login-url mono">{inv.url}</div>
      <div className="two">
        <button type="button" className="btn sec" onClick={async () => toast(await copyText(inv.url) ? '链接已复制' : '复制不了，长按上面的链接手动复制')}>复制链接</button>
        <button type="button" className="btn pri" onClick={share}>发给朋友</button>
      </div>
      <p className="note">链接 {inv.hours} 小时内有效，只能用一次。<button className="btn link inline" onClick={() => setInv(null)}>收起</button></p>
    </div>
  );
}

function AddMember({ pc }: { pc: string }) {
  const [name, setName] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  if (name === null) return (
    <button className="add-row" onClick={() => setName('')}><span className="tile" style={{ backgroundColor: 'var(--accent-bg)' }}><Icon n="plus" /></span>添加朋友</button>
  );
  const submit = async () => {
    if (!name.trim() || busy) return;
    setBusy(true);
    try { await addMember(pc, name.trim()); setName(null); toast('已共享。朋友刷新一下页面就能选这台电脑了'); }
    catch (e) { toast((e as Error).message); }
    finally { setBusy(false); }
  };
  return (
    <form className="ask" onSubmit={e => { e.preventDefault(); submit(); }}>
      <input className="fb" autoFocus value={name} maxLength={32} onChange={e => setName(e.target.value)} placeholder="朋友的 Kite 用户名"
        autoComplete="off" autoCapitalize="off" autoCorrect="off" spellCheck={false}
        onKeyDown={e => { if (e.key === 'Escape') { e.stopPropagation(); setName(null); } }} />
      <div className="two">
        <button type="button" className="btn sec" onClick={() => setName(null)}>取消</button>
        <button type="submit" className="btn pri" disabled={!name.trim() || busy}>共享</button>
      </div>
    </form>
  );
}

/** 共享用的 Claude 令牌：点“生成”，在手机上授权、贴回授权码；也可以手动贴一个 claude setup-token 生成好的 */
function Token({ set }: { set: boolean }) {
  // null：平时；'gen'：生成中（有授权链接）；'paste'：手动贴
  const [mode, setMode] = useState<null | 'gen' | 'paste'>(null);
  const [url, setUrl] = useState('');
  const [val, setVal] = useState('');
  const [busy, setBusy] = useState(false);
  const reset = () => { setMode(null); setUrl(''); setVal(''); };
  const start = async () => {
    setBusy(true);
    try { setUrl(await tokenStart()); setVal(''); setMode('gen'); } catch (e) { toast((e as Error).message); } finally { setBusy(false); }
  };
  const finish = async () => {
    if (!val.trim() || busy) return;
    setBusy(true);
    try {
      const v = val.trim();
      if (v.startsWith('http')) throw new Error('这是授权页的链接，不是授权码。打开它授权后，把页面上的授权码（Authentication code）贴过来');
      // sk-ant-oat 开头的是令牌，直接存；别的当授权码，交给电脑上正在等着的“生成”（关掉了那一块也行，15 分钟内有效）
      if (mode === 'paste' && v.startsWith('sk-ant-oat')) await setFriendToken(v); else await tokenCode(v);
      reset();
      toast('令牌已保存。朋友新开或重新接上的会话生效');
    } catch (e) { toast((e as Error).message); } finally { setBusy(false); }
  };
  const remove = async () => {
    if (!confirm('删除令牌？朋友的会话会用不了 Claude。')) return;
    try { await setFriendToken(null); toast('已删除，朋友暂时用不了 Claude'); } catch (e) { toast((e as Error).message); }
  };
  const cancel = () => { if (mode === 'gen') tokenCancel(); reset(); };
  const actions = <>
    <button className="btn sec" disabled={busy} onClick={start}>{busy ? '正在准备…' : set ? '重新生成' : '生成'}</button>
    <button className="btn sec" onClick={() => { setVal(''); setMode('paste'); }}>手动粘贴</button>
  </>;
  return (
    <div className="acct">
      <div className="srow">
        <Tile n="spark" c={set ? 'var(--green)' : 'var(--orange)'} />
        <div className="srow-t"><b>共享用的 Claude 令牌</b><small>{set ? '已生成 · 你的账号，所有朋友共用' : '还没有，朋友暂时用不了 Claude'}</small></div>
        {/* 电脑上按钮放在这一行的右边；手机上放在下面，左右各一半 */}
        {mode === null && <div className="tok-trail">{actions}</div>}
      </div>
      {mode === null && <>
        <div className="two tok-two">{actions}</div>
        <p className="note">“生成”：在授权页用你的 Claude 账号授权，再把授权码贴回来。“手动粘贴”：贴授权码，或者在电脑终端里用 <code>claude setup-token</code> 生成好的令牌。朋友的 Claude 能读到这个令牌，只共享给信得过的人。</p>
        {set && <div className="acts"><button className="act danger" onClick={remove}>删除令牌</button></div>}
      </>}
      {mode === 'gen' && (
        <form className="login" onSubmit={e => { e.preventDefault(); finish(); }}>
          <ol>
            <li>打开授权页，用<b>你自己</b>的 Claude 账号授权。浏览器里已经登录着 claude.ai 的话，直接点授权就行。</li>
            <li>授权后页面上会显示一段授权码，复制下来贴到这里。</li>
          </ol>
          <div className="login-url mono">{url}</div>
          <div className="two">
            <a className="btn sec" href={url} target="_blank" rel="noreferrer">打开授权页</a>
            <button type="button" className="btn sec" onClick={async () => toast(await copyText(url) ? '链接已复制' : '复制不了，长按上面的链接手动复制')}>复制链接</button>
          </div>
          <input className="fb" value={val} onChange={e => setVal(e.target.value)} placeholder="授权码" autoComplete="off" autoCapitalize="off" autoCorrect="off" spellCheck={false} />
          <div className="two">
            <button type="button" className="btn sec" onClick={cancel}>取消</button>
            <button type="submit" className="btn pri" disabled={!val.trim() || busy}>{busy ? '正在生成…' : '完成'}</button>
          </div>
        </form>
      )}
      {mode === 'paste' && (
        <form className="ask" onSubmit={e => { e.preventDefault(); finish(); }}>
          <p className="note">贴授权页上的授权码（Authentication code，要先点过“生成”，15 分钟内有效），或者在电脑终端里用 <code>claude setup-token</code> 生成好的令牌（sk-ant-oat 开头）。</p>
          <input className="fb" autoFocus value={val} onChange={e => setVal(e.target.value)} placeholder="授权码，或者 sk-ant-oat… 令牌"
            autoComplete="off" autoCapitalize="off" autoCorrect="off" spellCheck={false} />
          <div className="two">
            <button type="button" className="btn sec" onClick={cancel}>取消</button>
            <button type="submit" className="btn pri" disabled={!val.trim() || busy}>保存</button>
          </div>
        </form>
      )}
    </div>
  );
}
