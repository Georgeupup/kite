import { describe as d, expect, it } from 'vitest';
import { describe, size } from './upload';

d('upload', () => {
  it('告诉 Claude 附件在哪（完整路径）', () => {
    expect(describe([
      { kind: 'file', path: '/a/x1/报告.docx', name: '报告.docx' },
      { kind: 'dir', path: '/a/x2/资料', name: '资料', files: 12, from: '资料.zip' },
      { kind: 'file', path: '/a/x3/坏.zip', name: '坏.zip', note: '压缩包解不开，已原样保存' },
    ])).toBe('[附件：/a/x1/报告.docx、/a/x2/资料/（资料.zip 解压而来，12 个文件）、/a/x3/坏.zip（压缩包解不开，已原样保存）]');
  });
  it('大小', () => {
    expect([size(1), size(5 << 20), size(300 << 20), size(1 << 30)]).toEqual(['1 KB', '5.0 MB', '300 MB', '1.0 GB']);
  });
});
