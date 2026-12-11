// 等你答复的请求：运行命令、改文件、提问、计划审批……
import { useState } from 'react';
import { answer, type Pending } from '../lib/store';
import { md } from '../lib/format';
import { toolTitle } from '../lib/transcript';
import { Icon } from './bits';

function Buttons({ sid, p }: { sid: string; p: Pending }) {
  return (
    <>
      <div className="two">
        <button className="btn sec" onClick={() => answer(sid, p.request_id, false)}>拒绝</button>
        <button className="btn pri" onClick={() => answer(sid, p.request_id, true)}>允许</button>
      </div>
      <button className="btn link" onClick={() => answer(sid, p.request_id, true, { always: true })}>允许，本会话不再询问</button>
    </>
  );
}

function Question({ sid, p }: { sid: string; p: Pending }) {
  const qs: any[] = p.input?.questions ?? [];
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const single = qs.length === 1 && !qs[0].multiSelect;
  const submit = (ans: Record<string, string[]>) => {
    const answers: Record<string, string> = {};
    for (const q of qs) answers[q.question] = (ans[q.question] ?? []).join(', ');
    answer(sid, p.request_id, true, { updatedInput: { ...p.input, answers } });
  };
  const toggle = (q: any, label: string) => {
    if (single) return submit({ [q.question]: [label] });
    setPicked(s => {
      const cur = s[q.question] ?? [];
      const next = q.multiSelect ? (cur.includes(label) ? cur.filter(x => x !== label) : [...cur, label]) : [label];
      return { ...s, [q.question]: next };
    });
  };
  const done = qs.every(q => (picked[q.question] ?? []).length > 0);
  return (
    <>
      <div className="card-k"><Icon n="bubble" /> 在问你</div>
      {qs.map(q => (
        <div key={q.question} className="ask">
          <div className="q">{q.question}</div>
          <div className="opts">
            {(q.options ?? []).map((o: any) => (
              <button key={o.label} className={`opt ${(picked[q.question] ?? []).includes(o.label) ? 'on' : ''}`} onClick={() => toggle(q, o.label)}>
                <b>{o.label}</b>{o.description && <span>{o.description}</span>}
              </button>
            ))}
          </div>
        </div>
      ))}
      {!single && <button className="btn pri" disabled={!done} onClick={() => submit(picked)}>提交</button>}
      <button className="btn link" onClick={() => answer(sid, p.request_id, false, { message: '用户没有回答这个问题，请自己判断或换个方式问' })}>不回答</button>
    </>
  );
}

function Plan({ sid, p }: { sid: string; p: Pending }) {
  const [fb, setFb] = useState('');
  return (
    <>
      <div className="card-k"><Icon n="list" /> 计划写好了，等你批准</div>
      <div className="plan m-ai" dangerouslySetInnerHTML={{ __html: md(String(p.input?.plan ?? '')) }} />
      <textarea className="fb" rows={2} placeholder="要改什么（选填）" value={fb} onChange={e => setFb(e.target.value)} />
      <div className="two">
        <button className="btn sec" onClick={() => answer(sid, p.request_id, false, { message: fb || '计划需要修改' })}>继续修改</button>
        <button className="btn pri" onClick={() => answer(sid, p.request_id, true)}>批准计划</button>
      </div>
    </>
  );
}

function preview(p: Pending): { label: string; body: string | null } {
  const i = p.input ?? {};
  switch (p.tool) {
    case 'Bash': return { label: '想运行一条命令', body: String(i.command ?? '') };
    case 'Edit': case 'MultiEdit': return { label: '想修改 ' + (i.file_path ?? ''), body: i.new_string != null ? String(i.new_string).split('\n').slice(0, 14).join('\n') : null };
    case 'Write': return { label: '想写入 ' + (i.file_path ?? ''), body: String(i.content ?? '').split('\n').slice(0, 14).join('\n') };
    case 'WebFetch': return { label: '想打开网页', body: String(i.url ?? '') };
    default: return { label: '想使用 ' + toolTitle(p.tool, i), body: JSON.stringify(i, null, 1).slice(0, 600) };
  }
}

export function AskBody({ sid, p }: { sid: string; p: Pending }) {
  if (p.tool === 'AskUserQuestion') return <Question sid={sid} p={p} />;
  if (p.tool === 'ExitPlanMode') return <Plan sid={sid} p={p} />;
  const v = preview(p);
  return (
    <>
      <div className="card-k"><Icon n="hand" /> {v.label}</div>
      {v.body && <div className="cmd">{v.body}</div>}
      {(p.description || p.input?.description) && <div className="why">{p.description || p.input?.description}</div>}
      <Buttons sid={sid} p={p} />
    </>
  );
}
