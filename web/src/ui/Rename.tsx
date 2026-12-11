// 会话改名：电脑上标题直接变输入框；手机上弹出面板
import { useState } from 'react';
import { renameSession } from '../lib/store';
import { Sheet } from './bits';

export function InlineTitle({ sid, title }: { sid: string; title: string }) {
  const [edit, setEdit] = useState<string | null>(null);
  if (edit === null) return <b className="dtitle" onClick={() => setEdit(title)} title="点击改名">{title}</b>;
  const done = () => { if (edit.trim() !== title) renameSession(sid, edit); setEdit(null); };
  return (
    <input className="dtitle-in" autoFocus value={edit} maxLength={80} onChange={e => setEdit(e.target.value)} onBlur={done}
      onFocus={e => e.currentTarget.select()}
      onKeyDown={e => {
        if (e.key === 'Enter' && !e.nativeEvent.isComposing) done();
        if (e.key === 'Escape') { e.stopPropagation(); setEdit(null); }
      }} />
  );
}

export function RenameSheet({ sid, title, onClose }: { sid: string; title: string; onClose: () => void }) {
  const [v, setV] = useState(title);
  const save = () => { renameSession(sid, v); onClose(); };
  return (
    <Sheet title="给会话改名" sub="留空就恢复成自动生成的名字" onClose={onClose}>
      <form onSubmit={e => { e.preventDefault(); save(); }} className="ask">
        <input className="fb" autoFocus value={v} maxLength={80} onChange={e => setV(e.target.value)} placeholder="会话名字" />
        <button className="btn pri" type="submit">保存</button>
      </form>
    </Sheet>
  );
}
