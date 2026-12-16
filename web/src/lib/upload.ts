// 上传文件：存进项目文件夹（{ dir }），或者作为只给这次对话用的附件（'attach'，放在电脑上的附件目录）。切成 8MB 一块，一块一块 PUT /up（经服务器转给电脑，见 agent/src/upload.rs）。
// 断网、超时就重试；电脑说已经收到多少就从那里接着传。.zip 收齐后在电脑上自动解压。

export const MAX_UPLOAD = 1 << 30;
const CHUNK = 8 << 20;

export type Target = { dir: string } | 'attach';
export type UpResult = { kind: 'file' | 'dir'; path: string; name: string; files?: number; from?: string; note?: string };

class Fatal extends Error {}

function rid(): string {
  // randomUUID 只在 HTTPS（或 localhost）下有；用局域网地址直接打开时退回 getRandomValues
  if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join('');
}

/** 发一块，返回 HTTP 状态和 JSON。onSent 报告这一块已经发出去多少字节 */
function putChunk(url: string, body: Blob, signal: AbortSignal, onSent: (n: number) => void): Promise<{ status: number; json: any }> {
  return new Promise((resolve, reject) => {
    const x = new XMLHttpRequest();
    x.open('PUT', url);
    x.responseType = 'text';
    x.timeout = 5 * 60_000;
    x.upload.onprogress = e => onSent(e.loaded);
    x.onload = () => { let json: any = {}; try { json = JSON.parse(x.responseText || '{}'); } catch { /* 不是 JSON */ } resolve({ status: x.status, json }); };
    x.onerror = () => reject(new Error('网络断了'));
    x.ontimeout = () => reject(new Error('超时'));
    x.onabort = () => reject(new DOMException('aborted', 'AbortError'));
    signal.addEventListener('abort', () => x.abort(), { once: true });
    x.send(body);
  });
}

const sleep = (ms: number, signal: AbortSignal) => new Promise<void>((res, rej) => {
  const t = setTimeout(res, ms);
  signal.addEventListener('abort', () => { clearTimeout(t); rej(new DOMException('aborted', 'AbortError')); }, { once: true });
});

/** 传一个文件。onProgress 报告已经传到电脑上的字节数（含正在发的这一块） */
export async function upload(file: File, to: Target, onProgress: (sent: number) => void, signal: AbortSignal): Promise<UpResult> {
  if (file.size > MAX_UPLOAD) throw new Fatal('单个文件最多 1GB');
  const id = rid();
  const q = (off: number, extra = '') => `/up?${new URLSearchParams({ ...(to === 'attach' ? { to: 'attach' } : { dir: to.dir }), name: file.name, id, off: String(off), total: String(file.size) })}${extra}`;
  let off = 0, fails = 0;
  try {
    for (;;) {
      const body = file.slice(off, Math.min(off + CHUNK, file.size));
      let r: { status: number; json: any };
      try {
        r = await putChunk(q(off), body, signal, n => onProgress(off + n));
      } catch (e) {
        if ((e as Error).name === 'AbortError') throw e;
        if (++fails > 8) throw new Fatal(`上传失败：${(e as Error).message}`);
        await sleep(Math.min(30_000, 1000 * 2 ** fails), signal);
        continue;
      }
      if (r.status === 200 && r.json.done) { onProgress(file.size); return r.json as UpResult; }
      if (r.status === 200 && typeof r.json.have === 'number') { off = r.json.have; fails = 0; onProgress(off); continue; }
      if (r.status === 409 && r.json.busy) { await sleep(2000, signal); continue; }
      if (r.status === 409 && typeof r.json.have === 'number') { off = r.json.have; continue; }
      // 服务器或电脑一时连不上：等等再试
      if ((r.status === 502 || r.status === 503 || r.status === 504 || r.status === 0) && !/太旧/.test(r.json.error ?? '') && ++fails <= 8) {
        await sleep(Math.min(30_000, 1000 * 2 ** fails), signal);
        continue;
      }
      throw new Fatal(r.json.error || `上传失败（${r.status}）`);
    }
  } catch (e) {
    // 不传了：让电脑删掉半截文件（不等结果）
    if (off > 0 || (e as Error).name === 'AbortError') fetch(q(0, '&cancel=1'), { method: 'PUT' }).catch(() => {});
    throw e;
  }
}

/** 发消息时附在后面，告诉 Claude 附件在哪（完整路径；claude 启动时用 --add-dir 允许读那里） */
export function describe(results: UpResult[]): string {
  const items = results.map(r => {
    if (r.kind === 'dir') return `${r.path}/（${r.from} 解压而来，${r.files} 个文件）`;
    return r.note ? `${r.path}（${r.note}）` : r.path;
  });
  return `[附件：${items.join('、')}]`;
}

export function size(n: number): string {
  if (n >= 1 << 30) return `${(n / (1 << 30)).toFixed(1)} GB`;
  if (n >= 1 << 20) return `${(n / (1 << 20)).toFixed(n >= 100 << 20 ? 0 : 1)} MB`;
  return `${Math.max(1, Math.ceil(n / 1024))} KB`;
}
