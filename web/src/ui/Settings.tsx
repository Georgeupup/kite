// 模型和权限模式：两个小按钮，点开在按钮正上方弹出选项列表（不是弹窗）
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { configure, useStore, type Effort, type Mode, type Model, type Prefs } from '../lib/store';
import { Icon } from './bits';

export const MODES: { value: Mode; name: string; description: string; danger?: boolean }[] = [
  { value: 'manual', name: '每次询问', description: '改文件、运行命令之前都先问你' },
  { value: 'acceptEdits', name: '自动接受编辑', description: '改文件直接改，运行命令还是会问' },
  { value: 'plan', name: '计划模式', description: '先只读代码、写计划，你批准后才动手' },
  { value: 'auto', name: '自动', description: 'Claude 判断安全的操作直接做，有风险的才问' },
  { value: 'bypassPermissions', name: '全部允许', description: '所有操作直接执行，不再询问。只在你信任这次任务时用', danger: true },
];

export const EFFORTS: { value: Effort | 'default'; name: string; description: string }[] = [
  { value: 'default', name: '默认强度', description: '用这个模型的默认设置' },
  { value: 'low', name: '低', description: '想得最少、最快，适合简单的小改动' },
  { value: 'medium', name: '中', description: '速度和质量折中' },
  { value: 'high', name: '高', description: '想得更仔细，适合大多数开发任务' },
  { value: 'xhigh', name: '超高', description: '复杂的设计、排查难题' },
  { value: 'max', name: '最高', description: '想得最深，最慢，也最耗额度' },
];

/** 没拿到 claude 的模型列表时先用这几个别名 */
const FALLBACK: Model[] = [
  { value: 'default', name: '默认', description: 'Claude Code 推荐的模型' },
  { value: 'opus', name: 'Opus' },
  { value: 'sonnet', name: 'Sonnet' },
  { value: 'haiku', name: 'Haiku' },
];

export function modelName(models: Model[], choice?: string | null, actual?: string | null): string {
  const list = models.length ? models : FALLBACK;
  const m = list.find(x => x.value === (choice || 'default'));
  if (m && (choice || !actual)) return m.value === 'default' ? '默认模型' : m.name;
  // 没选过：显示 claude 实际用的，如 claude-opus-5-5 → Opus 5.5
  const r = /claude-([a-z]+)-(\d+)-(\d+)/.exec(actual ?? '');
  return r ? `${r[1][0].toUpperCase()}${r[1].slice(1)} ${r[2]}.${r[3]}` : '默认模型';
}

type Opt<T> = { value: T; name: string; description?: string; danger?: boolean };

/** 按钮 + 贴着按钮弹出的选项列表。上方放得下就往上弹，否则往下；点外面或按 Esc 关掉 */
function Menu<T extends string>({ label, title, className, options, value, onPick }: {
  label: React.ReactNode; title: string; className: string; options: Opt<T>[]; value: T; onPick: (v: T) => void;
}) {
  const [open, setOpen] = useState(false);
  const [down, setDown] = useState(false);
  const [shift, setShift] = useState(0);
  const wrap = useRef<HTMLSpanElement>(null);
  const list = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!open || !wrap.current || !list.current) return;
    const r = wrap.current.getBoundingClientRect();
    setDown(r.top < list.current.offsetHeight + 16);
    // 右边放不下就往左挪，始终留 12px 边距
    const over = r.left + list.current.offsetWidth - (window.innerWidth - 12);
    setShift(over > 0 ? -Math.min(over, r.left - 12) : 0);
    list.current.querySelector<HTMLButtonElement>('.on')?.focus();
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => { if (!wrap.current?.contains(e.target as Node)) setOpen(false); };
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape') { e.stopPropagation(); setOpen(false); } };
    document.addEventListener('pointerdown', away);
    document.addEventListener('keydown', key, true);
    return () => { document.removeEventListener('pointerdown', away); document.removeEventListener('keydown', key, true); };
  }, [open]);
  return (
    <span className="pick" ref={wrap}>
      <button className={className} onClick={() => setOpen(o => !o)} aria-haspopup="listbox" aria-expanded={open} title={title}>{label}<Icon n="down" /></button>
      {open && (
        <div className={`pick-menu ${down ? 'down' : ''}`} role="listbox" aria-label={title} ref={list} style={{ left: shift }}>
          <div className="pick-h">{title}</div>
          {options.map(o => (
            <button key={o.value} role="option" aria-selected={o.value === value} className={`${o.value === value ? 'on' : ''} ${o.danger ? 'danger' : ''}`}
              onClick={() => { onPick(o.value); setOpen(false); }}>
              <span className="pick-t"><b>{o.name}</b>{o.description && <small>{o.description}</small>}</span>
              {o.value === value && <Icon n="check" />}
            </button>
          ))}
        </div>
      )}
    </span>
  );
}

/** 两个按钮。传了 sid 就直接改那个会话；没传（新会话）就通过 onChange 交给调用方 */
export function SettingsChips({ sid, model, mode, effort, actual, onChange, plain }: {
  sid?: string; model?: string | null; mode?: Mode; effort?: Effort | 'default' | null; actual?: string | null; onChange?: (o: Prefs) => void;
  /** 放在桌面输入框底栏里：不要玻璃，只是文字按钮 */ plain?: boolean;
}) {
  const models = useStore(s => s.models);
  const curMode = mode ?? 'manual';
  const set = (o: Prefs) => (sid ? configure(sid, o) : onChange?.(o));
  // 当前模型支持哪些强度（模型列表里没写的当作都支持）
  const cur = (models.length ? models : FALLBACK).find(x => x.value === (model || 'default'));
  const levels = cur?.efforts ?? EFFORTS.map(e => e.value).filter(v => v !== 'default');
  const effortOpts = EFFORTS.filter(e => e.value === 'default' || levels.includes(e.value as Effort));
  const curEffort = effort || 'default';
  const effortName = curEffort === 'default' ? '默认强度' : `强度 ${EFFORTS.find(e => e.value === curEffort)?.name ?? curEffort}`;
  const m = MODES.find(x => x.value === curMode);
  const base = `chip ${plain ? 'dchip' : 'glass'}`;
  const modelOpts = (models.length ? models : FALLBACK)
    .filter(x => !x.value.startsWith('claude-') || x.value === model)
    .map(x => ({ ...x, name: x.value === 'default' ? `默认（${x.name.replace(/\s*\(.*\)/, '')}）` : x.name }));
  return (
    <div className={plain ? 'dchips' : 'chips-row'}>
      <Menu title="模型" className={base} label={modelName(models, model, actual)} options={modelOpts} value={model || 'default'} onPick={v => set({ model: v })} />
      {effortOpts.length > 1 && <Menu title="思考强度" className={`${base} ${curEffort !== 'default' ? 'tinted' : ''}`} label={effortName}
        options={effortOpts} value={curEffort} onPick={v => set({ effort: v })} />}
      <Menu title="权限模式" className={`${base} ${m?.danger ? 'danger' : curMode !== 'manual' ? 'tinted' : ''}`} label={m?.name ?? curMode}
        options={MODES} value={curMode} onPick={v => set({ mode: v })} />
    </div>
  );
}
