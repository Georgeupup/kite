// 额度用完的提示：选恢复后自动继续，或者不继续
import { setLimitAuto, switchAccount, toast, useStore, type Summary } from '../lib/store';
import { Icon } from './bits';

const KIND: Record<string, string> = { five_hour: '5 小时额度', seven_day: '本周额度', seven_day_opus: '本周 Opus 额度', seven_day_sonnet: '本周 Sonnet 额度' };

function when(sec: number): string {
  const d = new Date(sec * 1000), now = new Date();
  const hm = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
  if (d.toDateString() === now.toDateString()) return `今天 ${hm}`;
  const t = new Date(now); t.setDate(now.getDate() + 1);
  if (d.toDateString() === t.toDateString()) return `明天 ${hm}`;
  return `${d.getMonth() + 1}月${d.getDate()}日 ${hm}`;
}

export function LimitBanner({ s, className }: { s: Summary; className?: string }) {
  const l = s.limit;
  const accounts = useStore(st => st.accounts);
  if (!l) return null;
  const what = KIND[l.kind] ?? '额度';
  // 别的已经登录的账号：换过去马上接着干
  const others = accounts.filter(a => a.id !== (s.account ?? 'default') && a.status?.logged_in);
  const sw = (id: string) => switchAccount(s.id, id).catch(e => toast((e as Error).message));
  return (
    <div className={`limit ${l.auto ? 'auto' : ''} ${className ?? ''}`} role="status">
      <div className="limit-t">
        <Icon n={l.auto ? 'check' : 'gauge'} />
        <div>
          <b>{l.auto ? `${when(l.resets_at)} 额度恢复后自动继续` : `${what}用完了`}</b>
          <span>{l.auto ? '到时会自动发一句“继续”，接着刚才没完成的任务'
            : others.length ? `${when(l.resets_at)} 恢复。可以换个账号马上接着干，或者等恢复后自动继续。` : `${when(l.resets_at)} 恢复。要恢复后自动接着干吗？`}</span>
        </div>
      </div>
      {!l.auto && others.length > 0 && <div className="limit-b">
        {others.slice(0, 2).map(a => <button key={a.id} className="btn pri" onClick={() => sw(a.id)}>换到“{a.name}”继续</button>)}
      </div>}
      <div className="limit-b">
        {l.auto
          ? <button className="btn sec" onClick={() => setLimitAuto(s.id, false)}>取消自动继续</button>
          : <>
              <button className="btn sec" onClick={() => setLimitAuto(s.id, false, true)}>不继续</button>
              <button className={`btn ${others.length ? 'sec' : 'pri'}`} onClick={() => setLimitAuto(s.id, true)}>恢复后自动继续</button>
            </>}
      </div>
    </div>
  );
}
