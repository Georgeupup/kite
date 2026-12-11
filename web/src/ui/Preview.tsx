// 图片全屏预览：点背景或按 Esc 关闭，多张图可以左右切换
import { useEffect } from 'react';
import { closePreview, stepPreview, useStore } from '../lib/store';
import { Icon } from './bits';

export function Preview() {
  const p = useStore(s => s.preview);
  useEffect(() => {
    if (!p) return;
    const f = (e: KeyboardEvent) => {
      if (e.key === 'Escape') { e.stopPropagation(); closePreview(); }
      if (e.key === 'ArrowLeft') stepPreview(-1);
      if (e.key === 'ArrowRight') stepPreview(1);
    };
    document.addEventListener('keydown', f, true);
    return () => document.removeEventListener('keydown', f, true);
  }, [p]);
  if (!p) return null;
  const many = p.imgs.length > 1;
  return (
    <div className="lightbox" role="dialog" aria-label="图片预览" onClick={closePreview}>
      <img src={p.imgs[p.i]} alt="" onClick={e => e.stopPropagation()} />
      <button className="lb-x" onClick={closePreview} aria-label="关闭"><Icon n="x" /></button>
      {many && <>
        <button className="lb-nav l" onClick={e => { e.stopPropagation(); stepPreview(-1); }} aria-label="上一张"><Icon n="back" /></button>
        <button className="lb-nav r" onClick={e => { e.stopPropagation(); stepPreview(1); }} aria-label="下一张"><Icon n="chev" /></button>
        <div className="lb-n">{p.i + 1} / {p.imgs.length}</div>
      </>}
    </div>
  );
}
