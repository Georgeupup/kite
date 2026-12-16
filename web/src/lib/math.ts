/// <reference types="vite/client" />
// 公式渲染：KaTeX 有几百 KB，只在消息里真有公式时才加载。
// 论文项目里自定义的宏（\vct、\pack 这类）从会话目录的 .tex 里读出来一起交给 KaTeX，不然显示成红字
import { useEffect, useState } from 'react';
import { hasMath, type Tex } from './format';
import { texMacros } from './store';

type Katex = typeof import('katex').default;
type Macros = Record<string, string>;

let katex: Promise<Katex> | undefined;
/** 每个目录的宏：读一次用 5 分钟，论文改了前言过一会儿就跟上 */
const macros = new Map<string, { at: number; p: Promise<Macros> }>();
/** 每个目录配好宏的渲染函数；宏没变就是同一个，消息不用重画 */
const texs = new Map<string, { m: Macros; f: Tex }>();
const FRESH = 5 * 60_000;
const NONE: Macros = {};

function loadKatex(): Promise<Katex> {
  return katex ??= Promise.all([import('katex'), import('katex/dist/katex.min.css')]).then(([{ default: k }]) => k);
}

function loadMacros(cwd: string): Promise<Macros> {
  if (!cwd) return Promise.resolve({});
  const c = macros.get(cwd);
  if (c && Date.now() - c.at < FRESH) return c.p;
  // 读不到（没连上、目录没了）就先不带宏，下次再试
  const p = texMacros(cwd).catch(() => { macros.delete(cwd); return c ? c.p : {}; });
  macros.set(cwd, { at: Date.now(), p });
  return p;
}

function texFor(cwd: string, k: Katex, m: Macros): Tex {
  const c = texs.get(cwd);
  if (c?.m === m) return c.f;
  // KaTeX 会往 macros 里写（\gdef），每次给一份副本，免得一条公式影响别的
  const f: Tex = (src, display) => k.renderToString(src, { displayMode: display, throwOnError: false, strict: 'ignore', macros: { ...m } });
  texs.set(cwd, { m, f });
  return f;
}

/** 文字里有公式就去加载 KaTeX 和 `cwd` 里的自定义宏，加载好之前返回 undefined（公式先按源码显示） */
export function useTex(text: string, cwd = ''): Tex | undefined {
  const [t, setT] = useState(() => texs.get(cwd)?.f);
  const need = hasMath(text);
  useEffect(() => {
    if (!need) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    loadKatex().then(k => {
      // 宏一时读不回来（链路慢）就先不带宏画出来，读到了再重画
      timer = setTimeout(() => { if (live) setT(() => texFor(cwd, k, NONE)); }, 1500);
      loadMacros(cwd).then(m => { clearTimeout(timer); if (live) setT(() => texFor(cwd, k, m)); });
    }, () => { katex = undefined; });
    return () => { live = false; clearTimeout(timer); };
  }, [need, cwd]);
  return t;
}
