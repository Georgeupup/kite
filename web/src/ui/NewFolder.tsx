// “新建文件夹”：一行按钮，点了变成输入框，回车创建
import { useState } from 'react';
import { createDir, toast } from '../lib/store';
import { Icon } from './bits';

export function NewFolder({ className, onCreated }: { className?: string; onCreated: (path: string) => void }) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!name.trim() || busy) return;
    setBusy(true);
    try {
      const path = await createDir(name);
      setName(''); setEditing(false);
      onCreated(path);
    } catch (e) { toast((e as Error).message); }
    finally { setBusy(false); }
  };
  if (!editing) return (
    <button className={`newfolder ${className ?? ''}`} onClick={() => setEditing(true)}><Icon n="plus" /><span>新建文件夹</span></button>
  );
  return (
    <form className={`newfolder editing ${className ?? ''}`} onSubmit={e => { e.preventDefault(); submit(); }}>
      <Icon n="folder" />
      <input autoFocus value={name} onChange={e => setName(e.target.value)} placeholder="文件夹名" maxLength={80}
        onKeyDown={e => { if (e.key === 'Escape') { e.stopPropagation(); setEditing(false); setName(''); } }} />
      <button type="submit" disabled={!name.trim() || busy}>创建</button>
    </form>
  );
}
