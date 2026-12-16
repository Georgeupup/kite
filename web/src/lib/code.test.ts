import { describe, expect, it } from 'vitest';
import { codeKey, langOf } from './code';
import { fences } from './format';

describe('fences', () => {
  it('splits prose and fenced code, keeping the tag', () => {
    expect(fences('a\n```py\nx = 1\n```\nb')).toEqual([
      { code: false, text: 'a\n' }, { code: true, lang: 'py', text: 'x = 1' }, { code: false, text: 'b' },
    ]);
  });
  it('keeps c++ style tags and treats an unclosed block as code', () => {
    expect(fences('```c++\nint a;')).toEqual([{ code: false, text: '' }, { code: true, lang: 'c++', text: 'int a;' }]);
    expect(fences('```\nraw\n```')[1]).toEqual({ code: true, lang: '', text: 'raw' });
  });
});

describe('langOf', () => {
  it('maps tags to highlighter ids; untagged means default', () => {
    expect(langOf('')).toBeNull();
    expect(langOf('Python3')).toBe('python');
    expect(langOf('sh')).toBe('bash');
    expect(langOf('tsx')).toBe('typescript');
    expect(langOf('text')).toBe('');
    expect(langOf('mermaid')).toBe('mermaid');
  });
  it('keys code by content', () => {
    expect(codeKey('print(1)')).toBe(codeKey('print(1)'));
    expect(codeKey('print(1)')).not.toBe(codeKey('print(2)'));
  });
});
