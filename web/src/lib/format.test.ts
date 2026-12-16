import { describe, expect, it } from 'vitest';
import { elapsed, hasMath, md, short } from './format';

describe('elapsed', () => {
  it('counts seconds, then minutes, then hours', () => {
    expect(elapsed(0, 9_400)).toBe('9 秒');
    expect(elapsed(0, 185_000)).toBe('3 分 05 秒');
    expect(elapsed(0, 4_830_000)).toBe('1 小时 20 分');
    expect(elapsed(5_000, 0)).toBe('0 秒');
  });
});

describe('short', () => {
  it('goes from minutes to hours to days to dates', () => {
    const now = new Date(2026, 11, 16, 15, 30).getTime();
    const at = (...a: [number, number, number, number?, number?]) => new Date(a[0], a[1], a[2], a[3] ?? 12, a[4] ?? 0).getTime();
    expect(short(now - 20_000, now)).toBe('刚刚');
    expect(short(now - 5 * 60_000, now)).toBe('5 分钟');
    expect(short(at(2026, 11, 16, 9), now)).toBe('6 小时');
    expect(short(at(2026, 11, 15, 23), now)).toBe('昨天');
    expect(short(at(2026, 11, 12), now)).toBe('4 天');
    expect(short(at(2026, 11, 7), now)).toBe('12/7');
    expect(short(at(2025, 10, 30), now)).toBe('2025/11/30');
  });
});

describe('md', () => {
  it('builds paragraphs, headings and lists without stray blank lines', () => {
    const h = md('## 改动\n\n- 一\n- 二\n\n第一段\n续行\n\n1. 甲\n2. 乙');
    expect(h).toBe('<div class="md-h">改动</div><ul><li>一</li><li>二</li></ul><p>第一段<br>续行</p><ol><li>甲</li><li>乙</li></ol>');
  });
  it('escapes html and keeps code blocks verbatim', () => {
    expect(md('<b>x</b> `a<b`')).toBe('<p>&lt;b&gt;x&lt;/b&gt; <code>a&lt;b</code></p>');
    expect(md('```rs\nlet a = 1;\n```')).toBe('<pre><code>let a = 1;</code></pre>');
  });
  it('turns math into tex calls and leaves look-alikes alone', () => {
    const tex = (s: string, d: boolean) => `[${d ? 'D' : 'I'}:${s}]`;
    expect(md('信噪比 $\\gamma_U = 2/N_R$，约 \\(7\\) dB', tex)).toBe('<p>信噪比 [I:\\gamma_U = 2/N_R]，约 [I:7] dB</p>');
    expect(md('前文\n$$\n\\frac{a}{b}\n$$\n后文', tex)).toBe('<p>前文</p><div class="md-block"><span class="md-math">[D:\\frac{a}{b}]</span></div><p>后文</p>');
    expect(md('\\[x<y\\]', tex)).toBe('<div class="md-block"><span class="md-math">[D:x<y]</span></div>');
    expect(md('$HOME/$USER 花了 $5 和 $10，\\$x\\$', tex)).toBe('<p>$HOME/$USER 花了 $5 和 $10，$x$</p>');
    expect(md('`echo $a$` 和 **$x$**', tex)).toBe('<p><code>echo $a$</code> 和 <b>[I:x]</b></p>');
    expect(md('```sh\necho $x$\n```', tex)).toBe('<pre><code>echo $x$</code></pre>');
  });
  it('builds tables with alignment, inline marks and math in cells', () => {
    const tex = (s: string) => `[${s}]`;
    expect(md('前言\n| a | **b** | c |\n|:-|:-:|--:|\n| 1 | $|h_A|^2$ | `x|y` |\n| 2 |\n后文', tex)).toBe(
      '<p>前言</p><div class="md-table"><table><thead><tr><th>a</th><th class="c"><b>b</b></th><th class="r">c</th></tr></thead>'
      + '<tbody><tr><td>1</td><td class="c">[|h_A|^2]</td><td class="r"><code>x|y</code></td></tr><tr><td>2</td><td class="c"></td><td class="r"></td></tr></tbody></table></div>'
      + '<p>后文</p>');
  });
  it('keeps cells whose text has bare pipes, like ||x||', () => {
    const h = md('| 次 | 每符号功率 ||·||²/k | SNR |\n|---|---|---|\n| 第 1 次 | 1.69 | 8.45 |');
    expect(h).toContain('<th>每符号功率 ||·||²/k</th><th>SNR</th>');
    expect(h).toContain('<td>第 1 次</td><td>1.69</td><td>8.45</td>');
  });
  it('leaves a lone pipe line or a bare rule alone', () => {
    expect(md('a | b\n---')).toBe('<p>a | b<br>---</p>');
  });
  it('shows escaped source until KaTeX is loaded', () => {
    expect(md('$a<b$')).toBe('<p><span class="tex">a&lt;b</span></p>');
  });
});

describe('hasMath', () => {
  it('only fires on real math outside code', () => {
    expect(hasMath('设 $x$ 为')).toBe(true);
    expect(hasMath('$$\nE=mc^2\n$$')).toBe(true);
    expect(hasMath('cd $HOME && echo $5')).toBe(false);
    expect(hasMath('`$x$`\n```\n$y$\n```')).toBe(false);
  });
});
