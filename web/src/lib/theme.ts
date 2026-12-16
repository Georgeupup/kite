// 外观：跟随系统 / 浅色 / 深色。存在这台设备的浏览器里（手机和电脑可以不一样），不上传。
// 深色是 <html data-theme="dark">，styles.css 里的深色变量都挂在它上面。
// index.html 里有一段同样逻辑的小脚本在首屏前先设一次，这里接手之后的切换和系统变化。
import { useSyncExternalStore } from 'react';

export type Theme = 'system' | 'light' | 'dark';

const KEY = 'kite.theme';
const dark = matchMedia('(prefers-color-scheme: dark)');
const listeners = new Set<() => void>();

function read(): Theme {
  try { const v = localStorage.getItem(KEY); if (v === 'light' || v === 'dark') return v; } catch { /* 无痕模式 */ }
  return 'system';
}

let current = read();

function apply() {
  const isDark = current === 'dark' || (current === 'system' && dark.matches);
  document.documentElement.dataset.theme = isDark ? 'dark' : 'light';
  // Safari 的地址栏、状态栏颜色跟着页面底色走
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', isDark ? '#000000' : '#F2F2F7');
}

apply();
dark.addEventListener('change', () => { if (current === 'system') apply(); });
// 另一个标签页改了，这里也跟上
window.addEventListener('storage', e => { if (e.key === KEY) { current = read(); apply(); listeners.forEach(f => f()); } });

export function setTheme(t: Theme) {
  current = t;
  try { if (t === 'system') localStorage.removeItem(KEY); else localStorage.setItem(KEY, t); } catch { /* 无痕模式 */ }
  apply();
  listeners.forEach(f => f());
}

export function useTheme(): Theme {
  return useSyncExternalStore(f => { listeners.add(f); return () => listeners.delete(f); }, () => current);
}
