// 经服务器（kite-relay）用 Kite 账号登录时的信息：用户名、这个账号下的电脑、登录过的浏览器。
// 直接连电脑（本机、局域网令牌链接）时 /api/me 是 404，me 一直是 null，设置页不显示账号那一块。
import { useSyncExternalStore } from 'react';

export type Computer = {
  id: string; name: string; online: boolean; last_seen: number;
  /** 主人的用户名；role 是你对它的身份；members 是主人共享给的账号（只有主人看得到） */
  owner?: string; role?: 'owner' | 'member'; members?: string[];
};
export type Device = { id: string; ip: string; ua: string; created: number; last_seen: number; current: boolean };
export type Me = { user: string; current: string | null; computers: Computer[]; sessions: Device[] };

let me: Me | null = null;
const subs = new Set<() => void>();

export function useMe(): Me | null {
  return useSyncExternalStore(cb => { subs.add(cb); return () => subs.delete(cb); }, () => me);
}

/** 读一次账号信息。登录过期了直接去登录页 */
export async function loadMe(): Promise<Me | null> {
  try {
    const r = await fetch('/api/me', { cache: 'no-store' });
    if (r.status === 401) { location.replace('/login'); return null; }
    if (!r.ok || !r.headers.get('content-type')?.includes('json')) return null;
    me = await r.json();
    subs.forEach(f => f());
    return me;
  } catch { return null; }
}

/** 连接断了：经服务器登录的话，看看是不是登录过期了（过期就会跳去登录页） */
export function checkLogin() {
  if (me) void loadMe();
}

async function post(path: string, body: unknown = {}): Promise<any> {
  const r = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(j.error || `出错了（${r.status}）`);
  return j;
}

export async function logout() {
  await post('/api/logout').catch(() => {});
  location.replace('/login');
}

export async function logoutOthers(): Promise<number> {
  const j = await post('/api/logout_others');
  await loadMe();
  return j.count ?? 0;
}

/** 把这台电脑共享给另一个 Kite 账号 / 取消共享（成员退出时 name 是自己） */
export async function addMember(id: string, name: string) {
  await post('/api/member_add', { id, name });
  await loadMe();
}
export async function removeMember(id: string, name: string) {
  await post('/api/member_remove', { id, name });
  await loadMe();
}

/** 生成一条注册链接发给朋友（24 小时有效，用一次就作废） */
export async function createInvite(): Promise<{ url: string; hours: number }> {
  return post('/api/invite');
}

/** 浏览器 UA → “iPhone · Safari” 这样的一句 */
export function deviceName(ua: string): string {
  const os = /iPhone/.test(ua) ? 'iPhone' : /iPad/.test(ua) ? 'iPad' : /Android/.test(ua) ? 'Android'
    : /Macintosh/.test(ua) ? 'Mac' : /Windows/.test(ua) ? 'Windows' : /Linux/.test(ua) ? 'Linux' : '';
  const br = /Edg\//.test(ua) ? 'Edge' : /CriOS|Chrome\//.test(ua) ? 'Chrome' : /FxiOS|Firefox\//.test(ua) ? 'Firefox'
    : /Safari\//.test(ua) ? 'Safari' : '';
  return [os, br].filter(Boolean).join(' · ') || '未知设备';
}
