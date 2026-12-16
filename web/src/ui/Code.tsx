// 回复里的代码框：上面一条显示语言（点开能换）和“复制”，下面是上了色的代码。语言怎么定、怎么记住见 lib/code.ts
import { useEffect, useState } from 'react';
import { LANGS, langName, pickLang, useCodeLang, useHighlight } from '../lib/code';
import { toast } from '../lib/store';
import { Menu, type Opt } from './Pick';

export function CodeBox({ code, tag }: { code: string; tag: string }) {
  const { lang, natural } = useCodeLang(code, tag);
  const html = useHighlight(code, lang);
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(t);
  }, [copied]);
  // 不是 https 打开的页面没有 navigator.clipboard
  const copy = () => (navigator.clipboard?.writeText(code) ?? Promise.reject()).then(() => setCopied(true), () => toast('复制失败'));
  const options: Opt<string>[] = [
    ...LANGS.map(l => ({ value: l.id, name: l.name, description: l.id === natural ? (tag.trim() ? '回复里标的语言' : '默认') : undefined })),
    // 回复里标了个列表里没有的语言：也列出来，能选回去
    ...(LANGS.some(l => l.id === natural) ? [] : [{ value: natural, name: natural, description: '回复里标的语言' }]),
  ];
  return (
    <div className="codebox">
      <div className="code-h">
        <Menu label={langName(lang)} title="按哪种语言显示" className="code-btn code-lang" options={options} value={lang}
          onPick={v => pickLang(code, v, natural)} prefer="down" />
        <button className="code-btn" onClick={copy} aria-live="polite">{copied ? '已复制' : '复制'}</button>
      </div>
      {html != null
        ? <pre><code className="hl" dangerouslySetInnerHTML={{ __html: html }} /></pre>
        : <pre><code>{code}</code></pre>}
    </div>
  );
}
