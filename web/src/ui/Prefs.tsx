// 设置页：Kite 账号、共享给朋友、Claude 账号、定时触发对话、预测回复、上下文长度、外观。共享来的成员只有 Kite 账号和外观两块。各项的说明收在小节标题旁的问号里，页面上只留开关和状态。手机上是第四个标签，电脑上从侧栏的齿轮进来
import type { CSSProperties, ReactNode } from 'react';
import { saveSettings, toast, useStore, type KiteSettings } from '../lib/store';
import { ago } from '../lib/format';
import { setTheme, useTheme, type Theme } from '../lib/theme';
import { CODE_SIZES, setCodeSize, useCodeSize } from '../lib/code';
import { deviceName, logout, logoutOthers, removeMember, useMe } from '../lib/relay';
import { AccountsManage, Box } from './Accounts';
import { Help, Icon, Tile, type IconName } from './bits';
import { Menu } from './Pick';
import { WarmupSection } from './Warmup';
import { ShareSection } from './Share';

/** 小节标题，help 是问号里的说明 */
export type Head = (p: { children: ReactNode; help?: ReactNode }) => ReactNode;

/** 自动压缩的长度选项（token）；null = 按模型默认 */
const WINDOWS: { value: number | null; name: string; hint: string }[] = [
  { value: null, name: '默认', hint: '按模型自己的上限，Claude Code 推荐' },
  { value: 100_000, name: '10 万', hint: '最省，压缩最勤，长任务容易忘细节' },
  { value: 200_000, name: '20 万', hint: '大多数任务够用' },
  { value: 400_000, name: '40 万', hint: '大项目、长任务' },
  { value: 1_000_000, name: '100 万', hint: '只对支持 1M 上下文的模型有效，最耗额度' },
];

const THEMES: { value: Theme; name: string }[] = [
  { value: 'system', name: '跟随系统' },
  { value: 'light', name: '浅色' },
  { value: 'dark', name: '深色' },
];

function Switch({ on, onChange, label }: { on: boolean; onChange: (v: boolean) => void; label: string }) {
  return <button role="switch" aria-checked={on} aria-label={label} className={`switch ${on ? 'on' : ''}`} onClick={() => onChange(!on)}><i /></button>;
}

function Row({ title, desc, icon, children }: { title: string; desc?: string; icon?: ReactNode; children: ReactNode }) {
  return (
    <div className="srow">
      {icon}
      <div className="srow-t"><b>{title}</b>{desc && <small>{desc}</small>}</div>
      {children}
    </div>
  );
}

export function SettingsPage({ desktop }: { desktop?: boolean }) {
  const st = useStore(s => s.settings);
  const theme = useTheme();
  const codeSize = useCodeSize();
  const nAccounts = useStore(s => s.accounts.length);
  const member = useStore(s => s.role === 'member');
  const wrap = desktop ? 'dcard' : 'group';
  const save = async (patch: Partial<KiteSettings>, note?: string) => {
    try { await saveSettings(patch); if (note) toast(note); } catch (e) { toast((e as Error).message); }
  };
  // 当前选的压缩长度；存的值不在列表里（以前手动设的）也列出来，不让下拉显示错
  const saved = st.compact_window ?? null;
  const windows = WINDOWS.some(w => w.value === saved) ? WINDOWS
    : [...WINDOWS, { value: saved, name: `${(saved ?? 0) / 10_000} 万`, hint: '自定义的长度，到这么长就自动压缩' }];
  const win = windows.find(w => w.value === saved)!;
  const ctxNote = '已保存。空闲的会话下次发消息时用新设置，正在干活的等它下次重新接上';
  const H: Head = ({ children, help }) => {
    const q = help && <Help label={String(children)}>{help}</Help>;
    return desktop ? <h2 className="shead">{children}{q}</h2> : <div className="sec-h shead"><span>{children}{q}</span></div>;
  };
  const body = (
    <>
      <KiteAccount wrap={wrap} H={H} />
      {!member && <ShareSection wrap={wrap} H={H} />}
      <Browsers wrap={wrap} H={H} />

      {!member && <>
      <H help={nAccounts > 1
        ? <><p>每个账号的额度单独算。一个账号用完了，在对话里换到另一个账号就能接着聊，对话记录不变。</p><p>换过去的第一轮要重新读一遍上下文，会多用一些额度。</p></>
        : <p>额度用完时想马上接着干，可以再加一个 Claude 账号：换过去接着同一段对话。</p>}>Claude 账号</H>
      <AccountsManage wrap={wrap} />

      <WarmupSection wrap={wrap} H={H} />

      <H help={<>
        <p><b>预测下一句</b>：每轮回答完，Claude 猜你接下来可能想说的话，显示在输入框上方，点一下就能用（电脑上按 Tab）。</p>
        <p>开启后每轮回答完都要多调用一次模型来猜这句话，会额外消耗一些 token 和额度。</p>
      </>}>回复</H>
      <Box wrap={wrap}>
        <Row icon={<Tile n="spark" c="var(--purple)" />} title="预测下一句">
          <Switch label="预测下一句" on={st.prompt_suggestions} onChange={v => save({ prompt_suggestions: v }, v ? '已开启，新开或重新接上的会话生效' : undefined)} />
        </Row>
      </Box>

      <H help={<>
        <p><b>自动压缩</b>：对话太长时，把前面的内容总结成一段，腾出空间继续聊。关掉后上下文满了要你自己在对话里点“压缩上下文”，否则会报错。</p>
        <p><b>上下文长度</b>：对话到这么长就自动压缩。设得太低，压缩得勤，Claude 容易忘掉前面的细节；设得太高，每一轮都带着很长的上下文，更耗 token 和额度，也更慢。超过模型自己的上限时按模型上限算。</p>
        <ul>{WINDOWS.map(w => <li key={w.name}><b>{w.name}</b>：{w.hint}</li>)}</ul>
      </>}>上下文</H>
      <Box wrap={wrap}>
        <Row icon={<Tile n="shrink" c="var(--teal)" />} title="自动压缩">
          <Switch label="自动压缩" on={st.auto_compact} onChange={v => save({ auto_compact: v }, ctxNote)} />
        </Row>
        {st.auto_compact && (
          <div className="ssub">
            <Row icon={<Tile n="stack" c="var(--indigo)" />} title="上下文长度">
              <Menu end prefer="down" caret="updown" title="上下文长度" className="spick" label={win.name} value={String(win.value ?? '')}
                options={windows.map(w => ({ value: String(w.value ?? ''), name: w.name, description: w.hint }))}
                onPick={v => save({ compact_window: v ? Number(v) : null }, ctxNote)} />
            </Row>
          </div>
        )}
      </Box>

      </>}

      <H help={<><p>只改这台设备上的 Kite，手机和电脑可以各设各的。选“跟随系统”时，系统切到深色模式 Kite 也跟着变。</p><p><b>代码字号</b>：回复里代码框中代码的大小。</p></>}>外观</H>
      <Box wrap={wrap}>
        <Row icon={<Tile n="appearance" c="var(--gray)" />} title="主题">
          <Menu end prefer="down" caret="updown" title="主题" className="spick" label={THEMES.find(t => t.value === theme)!.name}
            value={theme} options={THEMES} onPick={v => setTheme(v)} />
        </Row>
        <Row icon={<Tile n="bash" c="var(--indigo)" />} title="代码字号">
          <Menu end prefer="down" caret="updown" title="回复里代码框的字号" className="spick" label={CODE_SIZES.find(s => s.value === codeSize)!.name}
            value={codeSize} options={CODE_SIZES.map(s => ({ value: s.value, name: s.name, description: `${s.px} px` }))} onPick={setCodeSize} />
        </Row>
      </Box>
    </>
  );
  if (desktop) return (
    <div className="dmain"><div className="dscroll"><div className="dcol dpage">
      <h1>设置</h1>
      {body}
    </div></div></div>
  );
  return (
    <div className="home"><div className="aura" />
      <div className="h-title">设置</div>
      {body}
    </div>
  );
}

const deviceIcon = (ua: string): IconName => (/iPhone|Android|iPad/.test(ua) ? 'phone' : 'laptop');

/** 经服务器登录时：Kite 账号、正在操控的电脑。直接连电脑时不显示 */
function KiteAccount({ wrap, H }: { wrap: 'group' | 'dcard'; H: Head }) {
  const me = useMe();
  if (!me) return null;
  const pc = me.computers.find(c => c.id === me.current);
  const shared = pc?.role === 'member';
  const leave = async () => {
    if (!pc || !confirm(`退出“${pc.name}”的共享？之后要 ${pc.owner} 重新共享给你才能再用。你在上面的文件和对话不会被删。`)) return;
    try { await removeMember(pc.id, me.user); location.assign('/computers'); } catch (e) { toast((e as Error).message); }
  };
  return (
    <>
      <H>Kite 账号</H>
      <Box wrap={wrap}>
        <Row icon={<span className="avatar" style={{ '--av': 'var(--accent-bg)' } as CSSProperties}><Icon n="person" /></span>} title={me.user} desc={pc ? `正在操控“${pc.name}”${shared ? `（${pc.owner} 共享的）` : ''}` : '还没选电脑'}>
          <a className="wbtn" href="/computers">{me.computers.length > 1 ? '换电脑' : '管理电脑'}</a>
        </Row>
        {shared && <p className="note">这台电脑是 {pc!.owner} 共享给你的。你有自己单独的文件夹，你们互相看不到对方的会话。用的是 {pc!.owner} 的 Claude 账号，额度大家一起用。</p>}
        <div className="acts">
          {shared && <button className="act danger" onClick={leave}>退出共享</button>}
          <button className="act danger" onClick={() => { if (confirm('退出登录？')) void logout(); }}>退出登录</button>
        </div>
      </Box>
    </>
  );
}

/** 经服务器登录时：登录过这个 Kite 账号的浏览器（放在“共享给朋友”后面） */
function Browsers({ wrap, H }: { wrap: 'group' | 'dcard'; H: Head }) {
  const me = useMe();
  if (!me) return null;
  const others = async () => {
    if (!confirm('让其他所有浏览器都退出登录？它们要重新输入密码才能再用。')) return;
    try { const n = await logoutOthers(); toast(n ? `已退出 ${n} 个设备` : '没有其他设备'); } catch (e) { toast((e as Error).message); }
  };
  return (
    <>
      <H help={<p>30 天没用过的浏览器会自动退出。看到不认识的设备：先退出其他所有设备，再在服务器上运行 sudo kite-relay reset {me.user} 换密码。</p>}>登录的浏览器</H>
      <Box wrap={wrap}>
        {me.sessions.map(d => (
          <Row key={d.id} icon={<Tile n={deviceIcon(d.ua)} c={d.current ? 'var(--green)' : 'var(--gray)'} />} title={`${deviceName(d.ua)}${d.current ? '（这个）' : ''}`} desc={`${d.ip} · ${d.current ? '正在使用' : ago(d.last_seen * 1000)}`}>{null}</Row>
        ))}
        {me.sessions.length > 1 && <div className="acts"><button className="act danger" onClick={others}>退出其他所有设备</button></div>}
      </Box>
    </>
  );
}
