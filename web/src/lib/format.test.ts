import { describe, expect, it } from 'vitest';
import { md } from './format';

describe('md', () => {
  it('builds paragraphs, headings and lists without stray blank lines', () => {
    const h = md('## 改动\n\n- 一\n- 二\n\n第一段\n续行\n\n1. 甲\n2. 乙');
    expect(h).toBe('<div class="md-h">改动</div><ul><li>一</li><li>二</li></ul><p>第一段<br>续行</p><ol><li>甲</li><li>乙</li></ol>');
  });
  it('escapes html and keeps code blocks verbatim', () => {
    expect(md('<b>x</b> `a<b`')).toBe('<p>&lt;b&gt;x&lt;/b&gt; <code>a&lt;b</code></p>');
    expect(md('```rs\nlet a = 1;\n```')).toBe('<pre><code>let a = 1;</code></pre>');
  });
});
