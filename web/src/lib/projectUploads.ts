// 存进项目文件夹的上传（从侧栏项目那一行的上传按钮发起）：全局一份列表，进度显示在浮动面板里（ui/Uploads.tsx），
// 和对话无关，换页面、开关会话都不打断。传完几秒后自动从面板上消失，出错的留着等你关掉。
import { useSyncExternalStore } from 'react';
import { MAX_UPLOAD, upload, type UpResult } from './upload';
import { toast } from './store';

export type PUp = { key: string; name: string; cwd: string; total: number; sent: number; ctrl: AbortController; res?: UpResult; err?: string };

let list: PUp[] = [];
const subs = new Set<() => void>();
const emit = () => subs.forEach(f => f());
const patch = (key: string, p: Partial<PUp>) => { list = list.map(x => x.key === key ? { ...x, ...p } : x); emit(); };
export const active = (u: PUp) => !u.res && !u.err;

export function useProjectUploads(): PUp[] {
  return useSyncExternalStore(cb => { subs.add(cb); return () => { subs.delete(cb); }; }, () => list);
}

// 还在传时关页面要确认
addEventListener('beforeunload', e => { if (list.some(active)) e.preventDefault(); });

export function dismiss(key: string) {
  const u = list.find(x => x.key === key);
  if (u && active(u)) u.ctrl.abort();
  list = list.filter(x => x.key !== key);
  emit();
}

export function uploadToProject(files: File[], cwd: string) {
  for (const f of files) {
    if (f.size > MAX_UPLOAD) { toast(`${f.name} 超过 1GB，传不了`); continue; }
    const u: PUp = { key: `${Date.now()}-${Math.random()}`, name: f.name, cwd, total: f.size, sent: 0, ctrl: new AbortController() };
    list = [...list, u];
    emit();
    upload(f, { dir: cwd }, sent => patch(u.key, { sent }), u.ctrl.signal)
      .then(res => { patch(u.key, { res, sent: f.size }); setTimeout(() => dismiss(u.key), 6000); })
      .catch(e => { if ((e as Error).name !== 'AbortError') patch(u.key, { err: (e as Error).message }); });
  }
}

/** 弹出系统的选文件框，选好就传进 cwd（要在点击事件里调用） */
export function pickAndUpload(cwd: string) {
  const inp = document.createElement('input');
  inp.type = 'file';
  inp.multiple = true;
  inp.hidden = true;
  document.body.append(inp);
  inp.addEventListener('change', () => { uploadToProject(Array.from(inp.files ?? []), cwd); inp.remove(); });
  inp.addEventListener('cancel', () => inp.remove());
  inp.click();
}
