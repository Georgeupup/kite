// 弹出面板：额度、上下文、新会话、删除确认
import { useEffect, useState } from 'react';
import { deleteProject, deleteSession, fetchContext, fetchDirs, sendMessage, toast, useStore } from '../lib/store';
import { kTok, pct, project } from '../lib/format';
import { AccountsUsage } from './Accounts';
import { Composer } from './Chat';
import { Icon, Sheet } from './bits';
import { SettingsChips } from './Settings';
import { NewFolder } from './NewFolder';
import type { Prefs } from '../lib/store';

export function QuotaSheet({ onClose }: { onClose: () => void }) {
  return (
    <Sheet title="用量额度" sub="Claude 订阅 · 数据来自 Claude Code 的 /usage" onClose={onClose}>
      <AccountsUsage wrap="none" />
    </Sheet>
  );
}

const CAT_COLOR: Record<string, string> = {
  system_prompt: 'var(--gray)', system_tools: 'var(--purple)', mcp_tools: 'var(--teal)', mcp_instructions: 'var(--teal)',
  memory_files: 'var(--green)', skills: 'var(--indigo)', custom_agents: 'var(--orange)', messages: 'var(--accent)',
};
const CAT_NAME: Record<string, string> = {
  system_prompt: '系统提示', system_tools: '工具定义', mcp_tools: 'MCP 工具', mcp_instructions: 'MCP 说明', memory_files: '记忆文件',
  skills: '技能', custom_agents: '自定义 agent', messages: '对话消息', autocompact_buffer: '自动压缩预留', free_space: '剩余可用',
};
const STRIPES = 'repeating-linear-gradient(135deg,var(--label3) 0 2px,transparent 2px 4px)';

export function ContextSheet({ sid, onClose, onNew }: { sid: string; onClose: () => void; onNew: (cwd: string) => void }) {
  const s = useStore(st => st.sessions[sid]);
  const data = useStore(st => st.context[sid]);
  useEffect(() => { fetchContext(sid); }, [sid]);
  if (!s) return null;
  const total = data?.totalTokens ?? s.ctx?.used;
  const max = data?.rawMaxTokens ?? data?.maxTokens ?? s.ctx?.window;
  const p = pct(total, max);
  const cats: any[] = (data?.categories ?? []).filter((c: any) => c.kind !== 'deferred' && c.tokens > 0);
  const used = cats.filter(c => c.kind === 'used');
  const buffer = cats.find(c => c.kind === 'buffer');
  const free = cats.find(c => c.kind === 'free');
  return (
    <Sheet title="上下文" sub={`${project(s.cwd)}${s.model ? ' · ' + s.model : ''}`} onClose={onClose}>
      <div className="big"><b className="num">{kTok(total)}</b><span className="num">/ {kTok(max)} · {p}%</span></div>
      {used.length > 0 && max ? (
        <>
          <div className="stack">
            {used.map(c => <i key={c.id} style={{ width: `${c.tokens / max * 100}%`, background: CAT_COLOR[c.id] ?? 'var(--gray)' }} />)}
            {buffer && <i style={{ width: `${buffer.tokens / max * 100}%`, marginLeft: 'auto', background: STRIPES }} />}
          </div>
          <div className="legend">
            {used.map(c => <div key={c.id}><i style={{ background: CAT_COLOR[c.id] ?? 'var(--gray)' }} />{CAT_NAME[c.id] ?? c.name}<span className="num">{kTok(c.tokens)}</span></div>)}
            {free && <div><i style={{ background: 'var(--fill2)' }} />剩余可用<span className="num">{kTok(free.tokens)}</span></div>}
            {buffer && <div><i style={{ background: STRIPES }} />自动压缩预留<span className="num">{kTok(buffer.tokens)}</span></div>}
          </div>
        </>
      ) : (
        <div className="muted">{s.live ? '正在读取明细…' : '会话没在运行，显示的是最后一次的用量。发一条消息后可以看到明细。'}</div>
      )}
      {p >= 75 && <div className="why" style={{ color: 'var(--orange-text)' }}>快满了。可以压缩上下文，或者新开一个对话。</div>}
      <div className="two">
        <button className="btn sec" onClick={() => { onClose(); onNew(s.cwd); }}>新开对话</button>
        <button className="btn pri" onClick={async () => {
          try { await sendMessage(sid, '/compact'); toast('正在压缩上下文'); onClose(); } catch (e) { toast((e as Error).message); }
        }}>压缩上下文</button>
      </div>
    </Sheet>
  );
}

export function NewSheet({ cwd, onClose, onCreated }: { cwd?: string; onClose: () => void; onCreated: (sid: string) => void }) {
  const dirs = useStore(s => s.dirs);
  const root = useStore(s => s.root);
  const [dir, setDir] = useState(cwd ?? '');
  const defaults = useStore(st => st.defaults);
  const [opts, setOpts] = useState<Prefs>(defaults);
  useEffect(() => { setOpts(o => (Object.keys(o).length ? o : defaults)); }, [defaults]);
  useEffect(() => { fetchDirs(); }, []);
  useEffect(() => { if (!dir && dirs[0]) setDir(dirs[0].path); }, [dirs, dir]);
  return (
    <Sheet title="新会话" sub={dir ? `在 ${dir}` : root ? `在 ${root} 下选一个目录` : ''} onClose={onClose}>
      <div className="group" style={{ margin: 0, maxHeight: '32vh', overflowY: 'auto' }}>
        <NewFolder className="dir-row" onCreated={setDir} />
        {dirs.map(d => (
          <button key={d.path} className={`dir-row ${dir === d.path ? 'on' : ''}`} onClick={() => setDir(d.path)}>
            <Icon n="folder" /><b>{d.name}</b>{dir === d.path && <Icon n="check" />}
          </button>
        ))}
        {dirs.length === 0 && <div className="inset muted">{root} 下面还没有文件夹</div>}
      </div>
      {dir && <div className="ask">
        <SettingsChips model={opts.model} mode={opts.mode} effort={opts.effort} account={opts.account} onChange={o => setOpts(x => ({ ...x, ...o }))} />
        <Composer sid={null} cwd={dir} opts={opts} autoFocus onSent={id => { onClose(); onCreated(id); }} />
      </div>}
    </Sheet>
  );
}


export type DelTarget = { kind: 'session'; sid: string } | { kind: 'project'; cwd: string };

/** 删除前确认：删的是电脑上的对话记录，不能恢复，所以一定要再问一次 */
export function DeleteSheet({ target, onClose }: { target: DelTarget; onClose: () => void }) {
  const title = useStore(st => (target.kind === 'session' ? st.sessions[target.sid]?.title : undefined));
  const count = useStore(st => (target.kind === 'project' ? Object.values(st.sessions).filter(x => x.cwd === target.cwd).length : 0));
  const [busy, setBusy] = useState(false);
  const one = target.kind === 'session';
  const go = async () => {
    setBusy(true);
    try {
      const n = one ? await deleteSession(target.sid) : await deleteProject(target.cwd);
      toast(one ? '会话已删除' : `已删除 ${n} 个会话`);
      onClose();
    } catch (e) {
      toast((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Sheet title={one ? '删除这个会话？' : `删除“${project(target.cwd)}”的全部会话？`}
      sub={one ? title || '未命名会话' : target.cwd} onClose={onClose}>
      <p className="del-why">{one
        ? '对话记录会从电脑上删掉，删了就找不回来了。'
        : `列表里的 ${count} 个会话，连同更早的记录，都会从电脑上删掉，删了就找不回来了。项目文件夹和里面的文件不受影响。`}</p>
      <div className="two">
        <button className="btn sec" onClick={onClose} autoFocus>取消</button>
        <button className="btn danger" onClick={go} disabled={busy}>{busy ? '正在删除…' : '删除'}</button>
      </div>
    </Sheet>
  );
}
