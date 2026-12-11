// Claude 的原始消息（stream-json 输出和会话记录同一形状）→ 界面上的一条条内容。
// 工具调用和它的结果合成一行；审批请求和 Kite 的答复合成一张卡片。

/* eslint-disable @typescript-eslint/no-explicit-any */
export type Raw = Record<string, any>;

export type Item =
  | { k: 'user'; id: string; text: string; images: number; imgs: string[] }
  | { k: 'ai'; id: string; text: string }
  | { k: 'tool'; id: string; name: string; title: string; status: 'run' | 'ok' | 'err'; output: string; diff?: string[][]; imgs: string[] }
  | { k: 'ask'; id: string; requestId: string; tool: string; input: any; resolved: 'allow' | 'deny' | null }
  | { k: 'note'; id: string; text: string };

const base = (p: unknown) => String(p ?? '').split('/').filter(Boolean).pop() ?? '';
const firstLine = (s: unknown, n = 60) => {
  const l = String(s ?? '').split('\n')[0].trim();
  return l.length > n ? l.slice(0, n) + '…' : l;
};

export function toolTitle(name: string, input: any = {}): string {
  switch (name) {
    case 'Bash': return '运行 ' + firstLine(input.command);
    case 'Read': return '读取 ' + base(input.file_path);
    case 'Edit': case 'MultiEdit': return '编辑 ' + base(input.file_path);
    case 'Write': return '写入 ' + base(input.file_path);
    case 'NotebookEdit': return '编辑 ' + base(input.notebook_path);
    case 'Grep': return `搜索 “${firstLine(input.pattern, 40)}”`;
    case 'Glob': return '查找 ' + firstLine(input.pattern, 40);
    case 'WebFetch': try { return '打开 ' + new URL(input.url).host; } catch { return '打开网页'; }
    case 'WebSearch': return '搜索网页 ' + firstLine(input.query, 40);
    case 'Task': case 'Agent': return '子任务：' + firstLine(input.description, 40);
    case 'TodoWrite': return '更新任务清单';
    case 'AskUserQuestion': return '向你提问';
    case 'ExitPlanMode': return '提交计划';
    default: return name.startsWith('mcp__') ? name.split('__').slice(1).join(' · ') : name;
  }
}

function resultText(content: unknown): string {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) return content.filter(c => c?.type === 'text').map(c => c.text).join('\n');
  return '';
}

function editDiff(input: any): string[][] | undefined {
  if (typeof input?.old_string !== 'string' || typeof input?.new_string !== 'string') return undefined;
  const lines = (s: string, sign: string) => s.split('\n').map(l => [sign, l]);
  return [...lines(input.old_string, '-'), ...lines(input.new_string, '+')].slice(0, 40);
}

/** 内容块里的图片 → 能直接放进 <img> 的 data URL（会话记录和实时消息里都是 base64） */
export function imagesOf(content: unknown): string[] {
  if (!Array.isArray(content)) return [];
  return content
    .filter(c => c?.type === 'image' && c.source?.type === 'base64' && c.source.data)
    .map(c => `data:${c.source.media_type || 'image/png'};base64,${c.source.data}`);
}

function userText(content: unknown): { text: string; images: number; imgs: string[] } {
  if (typeof content === 'string') return { text: content, images: 0, imgs: [] };
  if (!Array.isArray(content)) return { text: '', images: 0, imgs: [] };
  const imgs = imagesOf(content);
  return {
    text: content.filter(c => c?.type === 'text').map(c => c.text).join('\n'),
    images: Math.max(imgs.length, content.filter(c => c?.type === 'image').length),
    imgs,
  };
}

const isEcho = (t: string) => /^\s*(<[a-z-]+>|Caveat:)/.test(t);

export function toItems(msgs: Raw[]): Item[] {
  const out: Item[] = [];
  const tools = new Map<string, Extract<Item, { k: 'tool' }>>();
  const asks = new Map<string, Extract<Item, { k: 'ask' }>>();
  msgs.forEach((m, i) => {
    const id = String(m._seq ?? m.uuid ?? i);
    const content = m.message?.content;
    if (m.type === 'assistant' && Array.isArray(content)) {
      content.forEach((c: any, j: number) => {
        if (c.type === 'text' && c.text?.trim()) out.push({ k: 'ai', id: `${id}.${j}`, text: c.text });
        if (c.type === 'tool_use') {
          const t = { k: 'tool' as const, id: c.id ?? `${id}.${j}`, name: c.name, title: toolTitle(c.name, c.input), status: 'run' as const, output: '', imgs: [] as string[], diff: c.name === 'Edit' ? editDiff(c.input) : undefined };
          tools.set(t.id, t);
          out.push(t);
        }
      });
    } else if (m.type === 'user') {
      if (Array.isArray(content) && content.some((c: any) => c?.type === 'tool_result')) {
        for (const c of content) {
          const t = c?.type === 'tool_result' && tools.get(c.tool_use_id);
          if (t) Object.assign(t, { status: c.is_error ? 'err' : 'ok', output: resultText(c.content).slice(0, 4000), imgs: imagesOf(c.content) });
        }
        return;
      }
      const u = userText(content);
      if ((!u.text.trim() && !u.images) || isEcho(u.text)) return;
      out.push({ k: 'user', id, text: u.text, images: u.images, imgs: u.imgs });
    } else if (m.type === 'control_request' && m.request?.subtype === 'can_use_tool') {
      const a = { k: 'ask' as const, id, requestId: m.request_id, tool: m.request.tool_name, input: m.request.input, resolved: null };
      asks.set(a.requestId, a);
      out.push(a);
    } else if (m.type === 'kite_answer') {
      const a = asks.get(m.request_id);
      if (a) a.resolved = m.behavior === 'allow' ? 'allow' : 'deny';
    } else if (m.type === 'result' && m.is_error) {
      out.push({ k: 'note', id, text: m.subtype === 'error_max_turns' ? '达到回合上限，停下了' : '这一回合出错了' });
    } else if (m.type === 'kite_note') {
      out.push({ k: 'note', id, text: m.text });
    }
  });
  return out;
}

// ---------- 按轮分组：你说一句 → Claude 处理若干步 → 最后的回答 ----------
export type Turn = {
  id: string;
  user?: Extract<Item, { k: 'user' }>;
  /** 中间过程：工具调用、过程中说的话、审批记录 */
  steps: Item[];
  /** 这一轮最后的回答（还在干活、或者以工具调用结尾时没有） */
  answer?: Extract<Item, { k: 'ai' }>;
  /** 出错提示之类，收起时也照样显示 */
  notes: Extract<Item, { k: 'note' }>[];
  live: boolean;
};

export function toTurns(items: Item[], running: boolean): Turn[] {
  const turns: Turn[] = [];
  let cur: Turn | null = null;
  for (const it of items) {
    if (it.k === 'user' || !cur) {
      cur = { id: it.id, steps: [], notes: [], live: false };
      turns.push(cur);
      if (it.k === 'user') { cur.user = it; continue; }
    }
    if (it.k === 'note') cur.notes.push(it);
    else cur.steps.push(it);
  }
  turns.forEach((t, i) => {
    t.live = running && i === turns.length - 1;
    const last = t.steps[t.steps.length - 1];
    if (!t.live && last?.k === 'ai') t.answer = t.steps.pop() as Extract<Item, { k: 'ai' }>;
  });
  return turns;
}

const VERB: Record<string, string> = { Bash: '运行命令', Read: '读取', Edit: '编辑', MultiEdit: '编辑', Write: '写入', Grep: '搜索', Glob: '查找', WebFetch: '打开网页', WebSearch: '搜索网页', Task: '子任务', Agent: '子任务', TodoWrite: '任务清单' };

/** “8 步 · 读取 3、编辑 2、运行命令 3” */
export function stepSummary(steps: Item[]): string {
  const tools = steps.filter(s => s.k === 'tool') as Extract<Item, { k: 'tool' }>[];
  const count = new Map<string, number>();
  for (const t of tools) {
    const v = VERB[t.name] ?? (t.name.startsWith('mcp__') ? 'MCP' : t.name);
    count.set(v, (count.get(v) ?? 0) + 1);
  }
  const parts = [...count.entries()].sort((a, b) => b[1] - a[1]).slice(0, 3).map(([v, n]) => (n > 1 ? `${v} ${n}` : v));
  return `${steps.length} 步${parts.length ? ' · ' + parts.join('、') : ''}`;
}
