// Claude 的原始消息（stream-json 输出和会话记录同一形状）→ 界面上的一条条内容。
// 工具调用和它的结果合成一行；审批请求和 Kite 的答复合成一张卡片。

/* eslint-disable @typescript-eslint/no-explicit-any */
export type Raw = Record<string, any>;

export type Item =
  | { k: 'user'; id: string; text: string; images: number; imgs: string[] }
  | { k: 'ai'; id: string; text: string }
  /** 有内容的思考块（多是 Claude 写给你看的进度说明，比如“原因已找到，我正在修复……”）；空的不显示 */
  | { k: 'think'; id: string; text: string }
  | { k: 'tool'; id: string; name: string; title: string; detail: string; status: 'run' | 'ok' | 'err'; output: string; diff?: string[][]; imgs: string[] }
  | { k: 'ask'; id: string; requestId: string; tool: string; input: any; resolved: 'allow' | 'deny' | null }
  | { k: 'note'; id: string; text: string };

const base = (p: unknown) => String(p ?? '').split('/').filter(Boolean).pop() ?? '';
const firstLine = (s: unknown, n = 60) => {
  const l = String(s ?? '').split('\n')[0].trim();
  return l.length > n ? l.slice(0, n) + '…' : l;
};

/** 工具的对象：命令第一行、文件名、搜索词……没有就是空 */
export function toolDetail(name: string, input: any = {}): string {
  switch (name) {
    case 'Bash': return firstLine(input.command, 200);
    case 'Read': case 'Edit': case 'MultiEdit': case 'Write': return base(input.file_path);
    case 'NotebookEdit': return base(input.notebook_path);
    case 'Grep': case 'Glob': return firstLine(input.pattern, 80);
    case 'WebFetch': try { return new URL(input.url).host; } catch { return ''; }
    case 'WebSearch': return firstLine(input.query, 80);
    case 'Task': case 'Agent': return firstLine(input.description, 80);
    default: return '';
  }
}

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

/** 内容块里的图片 → 能直接放进 <img> 的地址。电脑发来的是 /img/... 地址（用到时才下载）；自己刚发的还是 base64 */
export function imagesOf(content: unknown): string[] {
  if (!Array.isArray(content)) return [];
  return content.flatMap(c => {
    if (c?.type !== 'image') return [];
    if (c.source?.type === 'url' && c.source.url) return [c.source.url];
    if (c.source?.type === 'base64' && c.source.data) return [`data:${c.source.media_type || 'image/png'};base64,${c.source.data}`];
    return [];
  });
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
        if (c.type === 'thinking' && typeof c.thinking === 'string' && c.thinking.trim()) out.push({ k: 'think', id: `${id}.${j}`, text: c.thinking.trim() });
        if (c.type === 'text' && c.text?.trim()) out.push({ k: 'ai', id: `${id}.${j}`, text: c.text });
        if (c.type === 'tool_use') {
          const t = { k: 'tool' as const, id: c.id ?? `${id}.${j}`, name: c.name, title: toolTitle(c.name, c.input), detail: toolDetail(c.name, c.input), status: 'run' as const, output: '', imgs: [] as string[], diff: c.name === 'Edit' ? editDiff(c.input) : undefined };
          tools.set(t.id, t);
          out.push(t);
        }
      });
    } else if (m.type === 'user') {
      // claude 自己插入的消息（技能正文等）：实时流里标 isSynthetic，对话记录里标 isMeta
      if (m.isSynthetic || m.isMeta) return;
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
  return `${steps.filter(s => s.k !== 'think').length} 步${parts.length ? ' · ' + parts.join('、') : ''}`;
}

// ---------- 连续的工具调用合成一组：“读取 2 个文件 · 运行 3 条命令” ----------
type Tool = Extract<Item, { k: 'tool' }>;
export type Group = { k: 'group'; id: string; tools: Tool[] };
export type Step = Exclude<Item, Tool> | Tool | Group;

/** 连续两个以上的工具调用合成一组；中间夹着说的话、思考、审批就断开 */
export function groupSteps(steps: Item[]): Step[] {
  const out: Step[] = [];
  let run: Tool[] = [];
  const flush = () => {
    if (run.length === 1) out.push(run[0]);
    else if (run.length > 1) out.push({ k: 'group', id: run[0].id, tools: run });
    run = [];
  };
  for (const s of steps) {
    if (s.k === 'tool') run.push(s);
    else { flush(); out.push(s); }
  }
  flush();
  return out;
}

const UNIT: Record<string, [string, string]> = {
  Bash: ['运行', '条命令'], Read: ['读取', '个文件'], Edit: ['编辑', '个文件'], MultiEdit: ['编辑', '个文件'], NotebookEdit: ['编辑', '个文件'],
  Write: ['写入', '个文件'], Grep: ['搜索', '次'], Glob: ['查找', '次'], WebFetch: ['打开', '个网页'], WebSearch: ['搜索网页', '次'],
  Task: ['运行', '个子任务'], Agent: ['运行', '个子任务'],
};

/** “读取 2 个文件 · 运行 3 条命令”，按第一次出现的顺序 */
export function groupLabel(tools: Tool[]): string {
  const count = new Map<string, number>();
  for (const t of tools) {
    const [verb, unit] = UNIT[t.name] ?? [t.name.startsWith('mcp__') ? '调用工具' : t.name, '次'];
    const key = `${verb}\u0000${unit}`;
    count.set(key, (count.get(key) ?? 0) + 1);
  }
  return [...count.entries()].map(([k, n]) => { const [verb, unit] = k.split('\u0000'); return `${verb} ${n} ${unit}`; }).join(' · ');
}
