// 对话页：悬浮的返回键、标题胶囊、上下文圆环；底部是玻璃输入栏，待处理的请求从输入栏上方浮起
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { closeSession, getState, interrupt, loadOlder, sendMessage, showImages, toast, useStore } from '../lib/store';
import { pct, project } from '../lib/format';
import { groupLabel, groupSteps, stepSummary, toItems, toTurns, type Group, type Item, type Step } from '../lib/transcript';
import { prepare, type Img } from '../lib/image';
import { MAX_UPLOAD, describe, size, upload, type UpResult } from '../lib/upload';
import { AskBody } from './Ask';
import { SettingsChips } from './Settings';
import { LimitBanner } from './Limit';
import { RenameSheet } from './Rename';
import { createPortal } from 'react-dom';
import type { Prefs } from '../lib/store';
import { Edges, Icon, Md, Ring, toolIcon, Working } from './bits';

const STATE = { waiting: '等你处理', running: '正在干活', idle: '空闲' } as const;

/** 一排缩略图，点开全屏看 */
export function Thumbs({ imgs, className }: { imgs: string[]; className?: string }) {
  if (!imgs.length) return null;
  return (
    <div className={`m-imgs ${className ?? ''}`}>
      {imgs.map((src, i) => (
        <button key={i} onClick={() => showImages(imgs, i)} aria-label={`查看图片 ${i + 1}`}><img src={src} alt="" loading="lazy" /></button>
      ))}
    </div>
  );
}

function ToolRow({ it }: { it: Extract<Item, { k: 'tool' }> }) {
  const [open, setOpen] = useState(false);
  const body = it.diff ? it.diff : it.output;
  return (
    <>
      <button className="m-tool" onClick={() => setOpen(o => !o)} aria-expanded={open}>
        <Icon n={toolIcon(it.name)} /><b>{it.title}</b>
        <span className={`st ${it.status === 'err' ? 'err' : ''}`}>{it.status === 'run' ? <span className="spin" style={{ display: 'inline-block' }} /> : it.status === 'err' ? '失败' : ''}</span>
      </button>
      <Thumbs imgs={it.imgs} className="tool" />
      {open && body && (Array.isArray(body)
        ? <div className="m-out diff">{body.map(([s, l], i) => <div key={i} className={s === '+' ? 'p' : 'n'}>{s} {l}</div>)}</div>
        : <div className="m-out">{body}</div>)}
    </>
  );
}

/** 连续几次工具调用收成一行：“读取 2 个文件 · 运行 3 条命令”，后面淡淡地跟着最近一步在干什么；点开是每一步 */
function ToolGroup({ g }: { g: Group }) {
  const [open, setOpen] = useState(false);
  const running = g.tools.some(t => t.status === 'run');
  const failed = g.tools.filter(t => t.status === 'err').length;
  const last = [...g.tools].reverse().find(t => t.status === 'run') ?? g.tools[g.tools.length - 1];
  const imgs = g.tools.flatMap(t => t.imgs);
  const names = new Set(g.tools.map(t => toolIcon(t.name)));
  return (
    <>
      <button className="m-tool m-group" onClick={() => setOpen(o => !o)} aria-expanded={open}>
        <Icon n={names.size === 1 ? toolIcon(g.tools[0].name) : 'list'} />
        <b>{groupLabel(g.tools)}</b>
        {last.detail && <span className="d">{last.detail}</span>}
        <span className={`st ${failed ? 'err' : ''}`}>{running ? <span className="spin" style={{ display: 'inline-block' }} /> : failed ? `${failed} 个失败` : ''}</span>
      </button>
      {!open && <Thumbs imgs={imgs} className="tool" />}
      {open && <div className="m-group-body">{g.tools.map(t => <ToolRow key={t.id} it={t} />)}</div>}
    </>
  );
}

export function Row({ it }: { it: Item | Step }) {
  switch (it.k) {
    case 'user': return (
      <div className="m-user-wrap" id={`u-${it.id}`}>
        <Thumbs imgs={it.imgs} className="user" />
        {(it.text.trim() || !it.imgs.length) && <div className="m-user">{it.text}{it.images > it.imgs.length && <small>[{it.images} 张图片]</small>}</div>}
      </div>
    );
    case 'ai': return <Md className="m-ai" text={it.text} />;
    case 'think': return <Md className="m-think" text={it.text} />;
    case 'tool': return <ToolRow it={it} />;
    case 'group': return <ToolGroup g={it} />;
    case 'note': return <div className="m-note">{it.text}</div>;
    case 'ask': return (
      <div className={`m-ask ${it.resolved ? 'done' : ''}`}><Icon n="hand" />
        {it.resolved === 'allow' ? '已允许' : it.resolved === 'deny' ? '已拒绝' : '等你决定'}
      </div>
    );
  }
}

/** 对话内容：每轮是你的消息 → 处理过程 → 最后的回答。
 *  Claude 还在干活时过程展开着，能看到每一步；这一轮答完自动收成一行“处理过程”，点开能再看。 */
export function Transcript({ items, running }: { items: Item[]; running: boolean }) {
  const [opened, setOpened] = useState<Record<string, boolean>>({});
  return <>{toTurns(items, running).map(t => {
    const exp = opened[t.id] ?? t.live;
    return (
      <Fragment key={t.id}>
        {t.user && <Row it={t.user} />}
        {t.steps.length > 0 && (
          <button className={`m-steps ${exp ? 'open' : ''}`} onClick={() => setOpened(o => ({ ...o, [t.id]: !exp }))} aria-expanded={exp} title={stepSummary(t.steps)}>
            <span className="chev"><Icon n="chev" /></span>
            <span className="t">{t.live ? '正在处理' : '处理过程'}</span>
            {t.live && <span className="spin" />}
            <span className="rule" />
          </button>
        )}
        {exp && t.steps.length > 0 && <div className="m-steps-body">{groupSteps(t.steps).map(s => <Row key={s.id} it={s} />)}</div>}
        {t.answer && <Row it={t.answer} />}
        {t.notes.map(n => <Row key={n.id} it={n} />)}
      </Fragment>
    );
  })}</>;
}

export function Composer({ sid, running, onSent, cwd, autoFocus, opts, desk, chips, placeholder, suggestion }: {
  sid: string | null; running?: boolean; onSent?: (sid: string) => void; cwd?: string; autoFocus?: boolean; opts?: Prefs;
  /** 桌面样式：一个大圆角框，附件、模型、模式、发送都在底栏 */ desk?: boolean; chips?: ReactNode; placeholder?: string;
  /** 预测的下一句：输入框空着时显示在上方，点一下（或按 Tab）填进去 */ suggestion?: string | null;
}) {
  const [text, setText] = useState('');
  const [imgs, setImgs] = useState<Img[]>([]);
  const [busy, setBusy] = useState(false);
  // 图片以外的文件作为这次对话的附件传到电脑上（不进项目文件夹；存进项目用侧栏项目那一行的上传按钮）
  const [ups, setUps] = useState<Up[]>([]);
  const uploading = ups.some(u => !u.res && !u.err);
  useEffect(() => {
    if (!uploading) return;
    const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); };
    addEventListener('beforeunload', warn);
    return () => removeEventListener('beforeunload', warn);
  }, [uploading]);
  // 输入框没了（换了会话、关了面板）就不传了
  const upsRef = useRef(ups);
  upsRef.current = ups;
  useEffect(() => () => upsRef.current.forEach(u => { if (!u.res && !u.err) u.ctrl.abort(); }), []);
  const file = useRef<HTMLInputElement>(null);
  const ta = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const t = ta.current;
    if (t) {
      t.style.height = 'auto';
      t.style.height = t.scrollHeight + 'px';
      // 超过最大高度才出现滚动条（Windows 上单行时也会冒出上下箭头）
      t.style.overflowY = t.scrollHeight > t.clientHeight + 1 ? 'auto' : 'hidden';
    }
  }, [text]);
  const done = ups.filter(u => u.res).map(u => u.res!);
  const canSend = (text.trim() || imgs.length || done.length) && !busy && !uploading;
  const submit = async () => {
    if (!canSend) return;
    setBusy(true);
    try {
      const msg = done.length ? [text.trim(), describe(done)].filter(Boolean).join('\n\n') : text;
      const id = await sendMessage(sid, msg, imgs.map(({ media_type, data }) => ({ media_type, data })), cwd, opts);
      setText(''); setImgs([]); setUps([]);
      onSent?.(id);
    } catch (e) { toast((e as Error).message); }
    finally { setBusy(false); }
  };
  const startUpload = (f: File) => {
    if (f.size > MAX_UPLOAD) { toast(`${f.name} 超过 1GB，传不了`); return; }
    const u: Up = { key: `${Date.now()}-${Math.random()}`, name: f.name, total: f.size, sent: 0, ctrl: new AbortController() };
    const patch = (p: Partial<Up>) => setUps(xs => xs.map(x => x.key === u.key ? { ...x, ...p } : x));
    setUps(xs => [...xs, u]);
    upload(f, 'attach', sent => patch({ sent }), u.ctrl.signal)
      .then(res => patch({ res, sent: f.size }))
      .catch(e => { if ((e as Error).name !== 'AbortError') patch({ err: (e as Error).message }); });
  };
  // 常见格式的图片直接给 Claude 看（一次最多 6 张）；其他文件（文档、表格、压缩包、不常见的图片……）作为附件传上去
  const addFiles = async (fs: File[]) => {
    const inline = (f: File) => /^image\/(png|jpe?g|gif|webp|heic|heif)$/.test(f.type) && f.size < 30 << 20;
    const pics = fs.filter(inline).slice(0, Math.max(0, 6 - imgs.length));
    fs.filter(f => !pics.includes(f)).forEach(startUpload);
    if (!pics.length) return;
    try { const add = await Promise.all(pics.map(f => prepare(f))); setImgs(x => [...x, ...add].slice(0, 6)); }
    catch { toast('这张图片读不了'); }
  };
  const [drag, setDrag] = useState(false);
  const coarse = typeof matchMedia !== 'undefined' && matchMedia('(pointer: coarse)').matches;
  const showSugg = !!suggestion && !text && !imgs.length && !ups.length && !running;
  const pickSugg = () => { if (!suggestion) return; setText(suggestion); requestAnimationFrame(() => { const t = ta.current; if (t) { t.focus(); t.setSelectionRange(t.value.length, t.value.length); } }); };
  const sugg = showSugg && (
    <button className={`sugg ${desk ? 'desk' : 'glass'}`} onClick={pickSugg} title="用这句（Tab）">
      <Icon n="spark" /><span>{suggestion}</span>{desk && !coarse && <kbd>Tab</kbd>}
    </button>
  );
  const fileInput = <input ref={file} type="file" multiple hidden onChange={e => { const fs = Array.from(e.target.files ?? []); e.target.value = ''; addFiles(fs); }} />;
  const dnd = {
    onDragOver: (e: React.DragEvent) => { if (e.dataTransfer.types.includes('Files')) { e.preventDefault(); setDrag(true); } },
    onDragLeave: () => setDrag(false),
    onDrop: (e: React.DragEvent) => {
      e.preventDefault(); setDrag(false);
      // 拖进来的文件夹读不了，请用户先压缩
      const items = Array.from(e.dataTransfer.items);
      const dirs = new Set(items.map(i => i.webkitGetAsEntry?.()).filter(x => x?.isDirectory).map(x => x!.name));
      if (dirs.size) toast(`文件夹请先压缩成 zip 再拖进来（${[...dirs].join('、')}）`);
      addFiles(Array.from(e.dataTransfer.files).filter(f => !dirs.has(f.name)));
    },
  };
  const thumbs = (imgs.length > 0 || ups.length > 0) && <div className="thumbs">{imgs.map((im, i) => (
    <div className="thumb" key={i}><img src={im.url} alt="" /><button onClick={() => setImgs(x => x.filter((_, j) => j !== i))} aria-label="移除图片"><Icon n="x" /></button></div>
  ))}{ups.map(u => <FileChip key={u.key} u={u} onRemove={() => { if (!u.res && !u.err) u.ctrl.abort(); setUps(xs => xs.filter(x => x.key !== u.key)); }} />)}</div>;
  const textarea = (
    <textarea ref={ta} rows={1} value={text} placeholder={placeholder ?? (sid ? '回复 Claude…' : '让 Claude 做点什么…')} autoFocus={autoFocus}
      onChange={e => setText(e.target.value)}
      onPaste={e => {
        const fs = Array.from(e.clipboardData.files);
        if (fs.length) { e.preventDefault(); addFiles(fs); }
      }}
      onKeyDown={e => {
        if (e.key === 'Enter' && !e.shiftKey && !coarse && !e.nativeEvent.isComposing) { e.preventDefault(); submit(); }
        if (e.key === 'Tab' && !e.shiftKey && showSugg) { e.preventDefault(); pickSugg(); }
      }} />
  );
  const sendBtn = running && !canSend
    ? <button className="send stop" onClick={() => sid && interrupt(sid)} aria-label="停止" title="停止"><Icon n="stop" /></button>
    : <button className="send" disabled={!canSend} onClick={submit} aria-label="发送" title="发送（Enter）"><Icon n="up" /></button>;
  if (desk) return (
    <>
    {sugg}
    <div className={`dcomp ${drag ? 'drag' : ''}`} {...dnd}>
      {thumbs}
      {textarea}
      <div className="dcomp-bar">
        <button className="dicon" onClick={() => file.current?.click()} aria-label="添加图片或文件" title="添加图片或文件，只给这次对话用（也可以粘贴或拖进来）"><Icon n="plus" /></button>
        {chips}
        <span className="spacer" />
        {sendBtn}
      </div>
      {fileInput}
    </div>
    </>
  );
  return (
    <>
    {sugg}
    <div className="comp">
      <button className="gbtn glass" onClick={() => file.current?.click()} aria-label="添加图片或文件"><Icon n="plus" /></button>
      {fileInput}
      <div className={`field glass ${drag ? 'drag' : ''}`} {...dnd}>
        {thumbs}
        <div className="row-in">{textarea}{sendBtn}</div>
      </div>
    </div>
    </>
  );
}

type Up = { key: string; name: string; total: number; sent: number; ctrl: AbortController; res?: UpResult; err?: string };

/** 输入框上方的一个上传中的文件：图标、名字、进度（或结果），右上角移除 */
function FileChip({ u, onRemove }: { u: Up; onRemove: () => void }) {
  const zip = /\.zip$/i.test(u.name);
  const p = u.total ? Math.min(1, u.sent / u.total) : 1;
  const sub = u.err ? u.err
    : u.res ? (u.res.kind === 'dir' ? `附件 · 解压出 ${u.res.files} 个文件` : u.res.note ? '附件 · 没解压' : '附件')
    : p >= 1 ? (zip ? '解压中…' : '保存中…') : `${Math.floor(p * 100)}% · ${size(u.total)}`;
  const label = u.res ? `${u.res.name}${u.res.kind === 'dir' ? '/' : ''}` : u.name;
  return (
    <div className={`fchip ${u.err ? 'bad' : u.res ? 'ok' : ''}`} title={u.err ?? (u.res?.path || u.name)}>
      <Icon n={zip || u.res?.kind === 'dir' ? 'folder' : 'read'} />
      <div className="fchip-t"><b>{label}</b><small>{sub}</small></div>
      {!u.res && !u.err && <i style={{ transform: `scaleX(${p})` }} />}
      <button onClick={onRemove} aria-label={u.res ? '不附这个文件' : '取消上传'}><Icon n="x" /></button>
    </div>
  );
}

/**
 * 往上翻：离顶部不远时自动取更早的一页（内容不满一屏时也取）；取回来插在上面，保持你正在看的位置不跳。
 * 返回给滚动容器 onScroll 用的函数，和放在对话最上面的那一行
 */
export function useOlder(scroller: RefObject<HTMLDivElement | null>, sid: string) {
  const open = useStore(st => (st.open?.sid === sid ? st.open : null));
  const first: number | undefined = open?.msgs[0]?._seq;
  const prev = useRef<{ h: number; first?: number }>({ h: 0 });
  const check = (el: HTMLDivElement) => {
    const o = getState().open;
    if (o?.sid === sid && o.start > 0 && !o.older && !o.loading && el.scrollTop < 600) loadOlder(sid);
  };
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const p = prev.current;
    if (p.first !== undefined && first !== undefined && first < p.first) el.scrollTop += el.scrollHeight - p.h;
    prev.current = { h: el.scrollHeight, first };
    if (el.scrollHeight <= el.clientHeight + 600) check(el);
  });
  const onScroll = (el: HTMLDivElement) => {
    prev.current = { ...prev.current, h: el.scrollHeight };
    check(el);
  };
  const top = open && open.start > 0
    ? <button className="m-older" onClick={() => loadOlder(sid)} disabled={open.older}>{open.older ? <><span className="spin" />正在加载更早的消息</> : `还有 ${open.start} 条更早的消息`}</button>
    : null;
  return { onScroll, top };
}

export function Chat({ sid, onContext, embedded }: { sid: string; onContext: () => void; embedded?: boolean }) {
  const s = useStore(st => st.sessions[sid]);
  const open = useStore(st => st.open);
  const items = useMemo(() => toItems(open?.sid === sid ? open.msgs : []), [open, sid]);
  const scroller = useRef<HTMLDivElement>(null);
  const dock = useRef<HTMLDivElement>(null);
  const [pad, setPad] = useState(120);
  const stick = useRef(true);
  const older = useOlder(scroller, sid);
  const pending = s?.pending?.[0];
  const [renaming, setRenaming] = useState(false);

  useEffect(() => {
    const el = dock.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setPad(el.offsetHeight + 30));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [items, pad]);

  if (!s) return null;
  const p = pct(s.ctx?.used, s.ctx?.window);
  return (
    <div className={`screen ${embedded ? '' : 'push-in'}`}>
      <div className="scroll" ref={scroller} onScroll={e => { const el = e.currentTarget; stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80; older.onScroll(el); }}>
        <div className="msgs" style={{ paddingBottom: pad }}>
          {older.top}
          {open?.loading && items.length === 0 && <div className="m-now"><div className="spin" />正在读取对话…</div>}
          <Transcript items={items} running={s.state === 'running'} />
          {s.state === 'running' && <Working from={s.turn_at} />}
          {s.error && <div className="m-err">{s.error}</div>}
        </div>
      </div>
      <Edges />
      <div className="float-top">
        {embedded ? <span className="gbtn" /> : <button className="gbtn glass" onClick={closeSession} aria-label="返回"><Icon n="back" /></button>}
        <div className="title-pill glass" role="button" tabIndex={0} onClick={() => setRenaming(true)} title="点一下改名"><b>{s.title || project(s.cwd)}</b><span><span className={`dot ${s.state}`} />{project(s.cwd)} · {STATE[s.state]}</span></div>
        <button className="gbtn glass" onClick={onContext} aria-label={s.ctx?.window ? `上下文已用 ${p}%` : '上下文用量'}>
          {s.ctx?.window ? <Ring p={p} size={30} label /> : <Icon n="gauge" />}
        </button>
      </div>
      <div className="float-bottom" ref={dock}>
        {pending && <div className="ask-dock glass thick ask" key={pending.request_id}><AskBody sid={sid} p={pending} /></div>}
        <LimitBanner s={s} className="glass thick" />
        <SettingsChips sid={sid} model={s.model_choice} mode={s.mode} effort={s.effort} account={s.account} actual={s.model} />
        <Composer sid={sid} running={s.state === 'running'} suggestion={s.state === 'idle' ? s.suggestion : null} />
      </div>
      {renaming && document.querySelector('.app') && createPortal(<RenameSheet sid={sid} title={s.title} onClose={() => setRenaming(false)} />, document.querySelector('.app')!)}
    </div>
  );
}
