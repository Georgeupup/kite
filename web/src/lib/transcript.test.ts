import { describe, expect, it } from 'vitest';
import { stepSummary, toItems, toTurns } from './transcript';

const ai = (content: unknown[], seq: number) => ({ type: 'assistant', _seq: seq, message: { role: 'assistant', content } });
const user = (content: unknown, seq: number) => ({ type: 'user', _seq: seq, message: { role: 'user', content } });

describe('toItems', () => {
  it('turns a plain exchange into user + ai items', () => {
    const items = toItems([user('你好', 1), ai([{ type: 'text', text: '在的' }], 2)]);
    expect(items.map(i => i.k)).toEqual(['user', 'ai']);
    expect(items[0]).toMatchObject({ k: 'user', text: '你好' });
    expect(items[1]).toMatchObject({ k: 'ai', text: '在的' });
  });

  it('pairs tool_use with its tool_result and hides the result message', () => {
    const items = toItems([
      ai([{ type: 'tool_use', id: 't1', name: 'Bash', input: { command: 'cargo build\n--release' } }], 1),
      user([{ type: 'tool_result', tool_use_id: 't1', content: 'ok', is_error: false }], 2),
    ]);
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ k: 'tool', name: 'Bash', title: '运行 cargo build', status: 'ok', output: 'ok' });
  });

  it('marks failed and unfinished tools', () => {
    const items = toItems([
      ai([{ type: 'tool_use', id: 'a', name: 'Read', input: { file_path: '/w/src/main.rs' } },
          { type: 'tool_use', id: 'b', name: 'Grep', input: { pattern: 'expires_in' } }], 1),
      user([{ type: 'tool_result', tool_use_id: 'a', content: [{ type: 'text', text: 'no such file' }], is_error: true }], 2),
    ]);
    expect(items[0]).toMatchObject({ title: '读取 main.rs', status: 'err', output: 'no such file' });
    expect(items[1]).toMatchObject({ title: '搜索 “expires_in”', status: 'run' });
  });

  it('shows edits as a small diff', () => {
    const [it0] = toItems([ai([{ type: 'tool_use', id: 'e', name: 'Edit', input: { file_path: 'a/b.rs', old_string: 'x\ny', new_string: 'x\nz' } }], 1)]);
    expect(it0).toMatchObject({ title: '编辑 b.rs' });
    expect((it0 as { diff: string[][] }).diff).toEqual([['-', 'x'], ['-', 'y'], ['+', 'x'], ['+', 'z']]);
  });

  it('keeps permission requests and resolves them with kite_answer', () => {
    const req = { type: 'control_request', _seq: 2, request_id: 'r1', request: { subtype: 'can_use_tool', tool_name: 'Bash', input: { command: 'rm -rf build' } } };
    let items = toItems([ai([{ type: 'text', text: '要清理' }], 1), req]);
    expect(items[1]).toMatchObject({ k: 'ask', requestId: 'r1', tool: 'Bash', resolved: null });
    items = toItems([req, { type: 'kite_answer', request_id: 'r1', behavior: 'deny', _seq: 3 }]);
    expect(items[0]).toMatchObject({ k: 'ask', resolved: 'deny' });
  });

  it('skips command echoes, images count, and notes errors', () => {
    const items = toItems([
      user('<command-name>/clear</command-name>', 1),
      user([{ type: 'image', source: {} }, { type: 'text', text: '看图' }], 2),
      { type: 'result', subtype: 'error_during_execution', is_error: true, _seq: 3 },
      { type: 'result', subtype: 'success', is_error: false, _seq: 4 },
      { type: 'kite_note', text: '进程退出了', _seq: 5 },
    ]);
    expect(items.map(i => i.k)).toEqual(['user', 'note', 'note']);
    expect(items[0]).toMatchObject({ text: '看图', images: 1 });
  });
});


describe('toTurns', () => {
  const msgs = [
    user('改一下', 1),
    ai([{ type: 'text', text: '我先看看' }, { type: 'tool_use', id: 'a', name: 'Read', input: { file_path: 'x.rs' } }], 2),
    user([{ type: 'tool_result', tool_use_id: 'a', content: 'ok' }], 3),
    ai([{ type: 'tool_use', id: 'b', name: 'Edit', input: { file_path: 'x.rs', old_string: 'a', new_string: 'b' } }], 4),
    ai([{ type: 'text', text: '改好了' }], 5),
    { type: 'result', subtype: 'success', is_error: false, _seq: 6 },
    user('再跑一下测试', 7),
    ai([{ type: 'tool_use', id: 'c', name: 'Bash', input: { command: 'cargo test' } }], 8),
  ];

  it('splits into turns with the last ai text as the answer', () => {
    const t = toTurns(toItems(msgs), false);
    expect(t).toHaveLength(2);
    expect(t[0].user?.text).toBe('改一下');
    expect(t[0].answer?.text).toBe('改好了');
    expect(t[0].steps.map(s => s.k)).toEqual(['ai', 'tool', 'tool']);
    expect(t[1].answer).toBeUndefined();
    expect(t[1].steps).toHaveLength(1);
  });

  it('keeps everything as steps while the last turn is still running', () => {
    const items = toItems(msgs.slice(0, 5));
    expect(toTurns(items, true)[0].answer).toBeUndefined();
    expect(toTurns(items, true)[0].live).toBe(true);
    expect(toTurns(items, false)[0].answer?.text).toBe('改好了');
  });

  it('handles a transcript that starts without a user message and keeps notes aside', () => {
    const t = toTurns(toItems([ai([{ type: 'text', text: '接着上次' }], 1), { type: 'kite_note', text: '进程退出了', _seq: 2 }]), false);
    expect(t).toHaveLength(1);
    expect(t[0].user).toBeUndefined();
    expect(t[0].answer?.text).toBe('接着上次');
    expect(t[0].notes).toHaveLength(1);
  });

  it('summarises steps by tool', () => {
    const t = toTurns(toItems(msgs), false);
    expect(stepSummary(t[0].steps)).toBe('3 步 · 读取、编辑');
  });
});

describe('images', () => {
  it('keeps images from tool results and user messages as data URLs', () => {
    const png = { type: 'image', source: { type: 'base64', media_type: 'image/png', data: 'AAAA' } };
    const items = toItems([
      user([png, { type: 'text', text: '看这张' }], 1),
      ai([{ type: 'tool_use', id: 'r', name: 'Read', input: { file_path: 'shot.png' } }], 2),
      user([{ type: 'tool_result', tool_use_id: 'r', content: [png] }], 3),
    ]);
    expect(items[0]).toMatchObject({ k: 'user', images: 1, imgs: ['data:image/png;base64,AAAA'] });
    expect(items[1]).toMatchObject({ k: 'tool', status: 'ok', imgs: ['data:image/png;base64,AAAA'] });
  });
});
