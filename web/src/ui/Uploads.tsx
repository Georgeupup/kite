// 存进项目文件夹的上传进度：浮在页面上（手机在顶部，电脑在右下角），每个文件一行
import { project } from '../lib/format';
import { active, dismiss, useProjectUploads, type PUp } from '../lib/projectUploads';
import { size } from '../lib/upload';
import { Icon } from './bits';

function Row({ u }: { u: PUp }) {
  const p = u.total ? Math.min(1, u.sent / u.total) : 1;
  const zip = /\.zip$/i.test(u.name);
  const where = project(u.cwd);
  const sub = u.err ? u.err
    : u.res ? (u.res.kind === 'dir' ? `已存进 ${where} · 解压出 ${u.res.files} 个文件` : u.res.note ? `已存进 ${where}，没解压` : `已存进 ${where}`)
    : p >= 1 ? (zip ? '解压中…' : '保存中…') : `存进 ${where} · ${Math.floor(p * 100)}% · ${size(u.total)}`;
  return (
    <div className={`uprow ${u.err ? 'bad' : u.res ? 'ok' : ''}`} title={u.err ?? u.res?.path ?? `${u.cwd}/${u.name}`}>
      <Icon n={u.res ? 'check' : zip ? 'folder' : 'read'} />
      <div className="fchip-t"><b>{u.res ? `${u.res.name}${u.res.kind === 'dir' ? '/' : ''}` : u.name}</b><small>{sub}</small></div>
      <button onClick={() => dismiss(u.key)} aria-label={active(u) ? `取消上传 ${u.name}` : '关掉'}><Icon n="x" /></button>
      {active(u) && <i style={{ transform: `scaleX(${p})` }} />}
    </div>
  );
}

export function UploadTray() {
  const ups = useProjectUploads();
  if (!ups.length) return null;
  return <div className="uptray glass thick" role="status" aria-label="上传到项目文件夹">{ups.map(u => <Row key={u.key} u={u} />)}</div>;
}
