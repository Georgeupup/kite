// 对话页：悬浮的返回键、标题胶囊、上下文圆环；底部是玻璃输入栏，待处理的请求从输入栏上方浮起
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { closeSession, getState, interrupt, loadOlder, sendMessage, showImages, toast, useStore } from '../lib/store';
import { md, pct, project } from '../lib/format';
import { groupLabel, groupSteps, stepSummary, toItems, toTurns, type Group, type Item, type Step } from '../lib/transcript';
import { prepare, type Img } from '../lib/image';
import { AskBody } from './Ask';
import { SettingsChips } from './Settings';
import { LimitBanner } from './Limit';
import { RenameSheet } from './Rename';
import { createPortal } from 'react-dom';
import type { Prefs } from '../lib/store';
import { Edges, Icon, Ring, toolIcon } from './bits';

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
    case 'ai': return <div className="m-ai" dangerouslySetInnerHTML={{ __html: md(it.text) }} />;
    case 'think': return <div className="m-think" dangerouslySetInnerHTML={{ __html: md(it.text) }} />;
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

export function Composer({ sid, running, onSent, cwd, autoFocus, opts, desk, chips, placeholder }: {
  sid: string | null; running?: boolean; onSent?: (sid: string) => void; cwd?: string; autoFocus?: boolean; opts?: Prefs;
  /** 桌面样式：一个大圆角框，附件、模型、模式、发送都在底栏 */ desk?: boolean; chips?: ReactNode; placeholder?: string;
}) {
  const [text, setText] = useState('');
  const [imgs, setImgs] = useState<Img[]>([]);
  const [busy, setBusy] = useState(false);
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
  const canSend = (text.trim() || imgs.length) && !busy;
  const submit = async () => {
    if (!canSend) return;
    setBusy(true);
    try {
      const id = await sendMessage(sid, text, imgs.map(({ media_type, data }) => ({ media_type, data })), cwd, opts);
      setText(''); setImgs([]);
      onSent?.(id);
    } catch (e) { toast((e as Error).message); }
    finally { setBusy(false); }
  };
  const addFiles = async (fs: File[]) => {
    const images = fs.filter(f => f.type.startsWith('image/'));
    if (!images.length) return;
    try { const add = await Promise.all(images.map(f => prepare(f))); setImgs(x => [...x, ...add].slice(0, 6)); }
    catch { toast('这张图片读不了'); }
  };
  const [drag, setDrag] = useState(false);
  const coarse = typeof matchMedia !== 'undefined' && matchMedia('(pointer: coarse)').matches;
  const fileInput = <input ref={file} type="file" accept="image/*" multiple hidden onChange={e => { const fs = Array.from(e.target.files ?? []); e.target.value = ''; addFiles(fs); }} />;
  const dnd = {
    onDragOver: (e: React.DragEvent) => { if (e.dataTransfer.types.includes('Files')) { e.preventDefault(); setDrag(true); } },
    onDragLeave: () => setDrag(false),
    onDrop: (e: React.DragEvent) => { e.preventDefault(); setDrag(false); addFiles(Array.from(e.dataTransfer.files)); },
  };
  const thumbs = imgs.length > 0 && <div className="thumbs">{imgs.map((im, i) => (
    <div className="thumb" key={i}><img src={im.url} alt="" /><button onClick={() => setImgs(x => x.filter((_, j) => j !== i))} aria-label="移除图片"><Icon n="x" /></button></div>
  ))}</div>;
  const textarea = (
    <textarea ref={ta} rows={1} value={text} placeholder={placeholder ?? (sid ? '回复 Claude…' : '让 Claude 做点什么…')} autoFocus={autoFocus}
      onChange={e => setText(e.target.value)}
      onPaste={e => {
        const fs = Array.from(e.clipboardData.files);
        if (fs.some(f => f.type.startsWith('image/'))) { e.preventDefault(); addFiles(fs); }
      }}
      onKeyDown={e => { if (e.key === 'Enter' && !e.shiftKey && !coarse && !e.nativeEvent.isComposing) { e.preventDefault(); submit(); } }} />
  );
  const sendBtn = running && !canSend
    ? <button className="send stop" onClick={() => sid && interrupt(sid)} aria-label="停止" title="停止"><Icon n="stop" /></button>
    : <button className="send" disabled={!canSend} onClick={submit} aria-label="发送" title="发送（Enter）"><Icon n="up" /></button>;
  if (desk) return (
    <div className={`dcomp ${drag ? 'drag' : ''}`} {...dnd}>
      {thumbs}
      {textarea}
      <div className="dcomp-bar">
        <button className="dicon" onClick={() => file.current?.click()} aria-label="添加图片" title="添加图片（也可以直接粘贴或拖进来）"><Icon n="plus" /></button>
        {chips}
        <span className="spacer" />
        {sendBtn}
      </div>
      {fileInput}
    </div>
  );
  return (
    <div className="comp">
      <button className="gbtn glass" onClick={() => file.current?.click()} aria-label="添加图片"><Icon n="plus" /></button>
      {fileInput}
      <div className={`field glass ${drag ? 'drag' : ''}`} {...dnd}>
        {thumbs}
        <div className="row-in">{textarea}{sendBtn}</div>
      </div>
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
          {s.state === 'running' && <div className="m-now"><div className="spin" />Claude 正在干活…</div>}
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
        <SettingsChips sid={sid} model={s.model_choice} mode={s.mode} effort={s.effort} actual={s.model} />
        <Composer sid={sid} running={s.state === 'running'} />
      </div>
      {renaming && document.querySelector('.app') && createPortal(<RenameSheet sid={sid} title={s.title} onClose={() => setRenaming(false)} />, document.querySelector('.app')!)}
    </div>
  );
}
