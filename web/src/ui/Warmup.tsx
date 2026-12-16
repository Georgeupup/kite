// 设置页“定时触发对话”：每天到点给每个登录的 Claude 账号发一句，让 5 小时额度窗口提前开始计时（agent 的 warmup.rs）
import { useEffect, useState } from 'react';
import { saveWarmup, toast, useStore, warmupNow, WARMUP_DEFAULT, type WarmupLast } from '../lib/store';
import { Box, type Wrap } from './Accounts';
import { Icon, Tile } from './bits';
import { TimePick } from './Pick';
import type { Head } from './Prefs';

const pad = (n: number) => String(n).padStart(2, '0');

/** 毫秒时间 → “12:05”，不是今天的加上“昨天”或日期 */
function when(ms: number): string {
  const d = new Date(ms), t = new Date();
  const hm = `${d.getHours()}:${pad(d.getMinutes())}`;
  if (d.toDateString() === t.toDateString()) return hm;
  const y = new Date(t); y.setDate(t.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return `昨天 ${hm}`;
  const m = new Date(t); m.setDate(t.getDate() + 1);
  if (d.toDateString() === m.toDateString()) return `明天 ${hm}`;
  return `${d.getMonth() + 1}月${d.getDate()}日 ${hm}`;
}

/** 按存下的时区算下一个时间点 */
function nextTime(times: string[], tz: number, now = Date.now()): string | null {
  if (!times.length) return null;
  const local = Math.floor(now / 60000) + tz;
  const cur = ((local % 1440) + 1440) % 1440;
  const mins = times.map(t => { const [h, m] = t.split(':').map(Number); return h * 60 + m; });
  const today = mins.find(m => m > cur);
  const m = today ?? mins[0];
  return `${today == null ? '明天' : '今天'} ${times[mins.indexOf(m)]}`;
}

function lastLine(l: WarmupLast): { text: string; warn?: boolean } {
  const r = l.resets_at ? when(l.resets_at * 1000) : null;
  switch (l.result) {
    case 'sent': return { text: `${when(l.at)} 已发${r ? `，窗口到 ${r}` : ''}` };
    case 'skipped': return { text: `${when(l.at)} 不用发：重置后已经有新窗口了${r ? `，到 ${r}` : ''}` };
    case 'waiting': return { text: `窗口还开着，${r ? `${r} ` : ''}重置后自动发` };
    case 'sending': return { text: '正在发…' };
    default: return { text: `${when(l.at)} 没发成：${l.error ?? '不知道为什么'}`, warn: true };
  }
}

export function WarmupSection({ wrap, H }: { wrap: Wrap; H: Head }) {
  const w = useStore(s => s.settings.warmup);
  const last = useStore(s => s.warmup);
  const accounts = useStore(s => s.accounts).filter(a => a.status?.logged_in);
  const [, tick] = useState(0);
  useEffect(() => { const t = setInterval(() => tick(n => n + 1), 30_000); return () => clearInterval(t); }, []);
  const save = async (patch: Parameters<typeof saveWarmup>[0], note?: string) => {
    try { await saveWarmup(patch); if (note) toast(note); } catch (e) { toast((e as Error).message); }
  };
  const tz = -new Date().getTimezoneOffset();
  const otherTz = w.enabled && w.tz_offset !== tz;
  const utc = (m: number) => `UTC${m >= 0 ? '+' : '−'}${Math.abs(m) / 60}`;
  const isDefault = w.times.join() === WARMUP_DEFAULT.join();
  const next = w.enabled ? nextTime(w.times, w.tz_offset) : null;
  const tryNow = async () => {
    try { await warmupNow(); toast('开始了，窗口还开着的账号会等它重置后自动发'); } catch (e) { toast((e as Error).message); }
  };
  return (
    <>
      <H help={<>
        <p>每天到点，用每个登录的 Claude 账号自动发一句很短的话，让 5 小时额度窗口提前开始计时。窗口从窗口外的第一条消息开始算，5 小时后重置。</p>
        <p>默认的 7、12、17、22 点是按 10–12、14–17、20–24 点上班排的：上午用 7–12 点的窗口，下午用 12–17 点的，晚上 17–22、22–3 点两个，每段开工时都是新的额度。</p>
        <p>每次只让 Haiku 回一个“ok”（约 600 token），不留对话记录；到点时窗口还开着，就等它重置后自动再发一次；那时你已经自己开了新窗口的话就不发。电脑要开着、Kite 在运行才会发。</p>
      </>}>定时触发对话</H>
      <Box wrap={wrap}>
        <div className="srow">
          <Tile n="clock" c="var(--orange)" />
          <div className="srow-t">
            <b>定时开窗</b>
            {w.enabled && next && <small>下一次：{next}{otherTz ? `（按 ${utc(w.tz_offset)}）` : ''}</small>}
          </div>
          <button role="switch" aria-checked={w.enabled} aria-label="定时开窗" className={`switch ${w.enabled ? 'on' : ''}`}
            onClick={() => save({ enabled: !w.enabled }, w.enabled ? undefined : `已开启，按 ${utc(tz)} 的时间发`)}><i /></button>
        </div>
        {w.enabled && (
          <div className="ssub wtimes">
            <div className="wchips">
              {w.times.map(t => (
                <span key={t} className="wchip">{t}
                  <button aria-label={`删掉 ${t}`} onClick={() => save({ times: w.times.filter(x => x !== t) })}><Icon n="x" /></button>
                </span>
              ))}
              {!w.times.length && <span className="note">还没有时间点</span>}
            </div>
            <div className="wadd">
              <TimePick taken={w.times} onPick={t => save({ times: [...w.times, t] })} />
              {!isDefault && <button className="wbtn plain" onClick={() => save({ times: WARMUP_DEFAULT })}>恢复默认</button>}
            </div>
          </div>
        )}
        {w.enabled && (
          <div className="ssub wlast">
            {accounts.map(a => {
              const l = last[a.id];
              const line = l ? lastLine(l) : { text: '还没触发过' };
              return (
                <div key={a.id} className="wacct">
                  <b>{a.name}</b><small className={line.warn ? 'warn' : ''}>{line.text}</small>
                </div>
              );
            })}
            <button className="wbtn" onClick={tryNow}>现在试一次</button>
          </div>
        )}
      </Box>
    </>
  );
}
