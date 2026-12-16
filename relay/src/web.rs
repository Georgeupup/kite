//! 中转的网页入口。只监听本机，前面是 Caddy（HTTPS、真实 IP 在 `X-Forwarded-For`）。
//!
//! - `/login`、`/setup`、`/computers`：中转自己的小页面（`page.html`）
//! - `/api/*`：登录、退出、选电脑、电脑登录和电脑连进来的 WebSocket
//! - 其他所有路径：登录后转给选中的那台电脑（`/ws` 是 WebSocket，`PUT /up` 是上传文件的一块，其余是 GET）
//!
//! 浏览器靠 `kite_s` Cookie（会话令牌，30 天不用失效）；选中的电脑记在 `kite_pc` Cookie 里。
//! 改状态的 POST 和浏览器的 `/ws` 都要求 `Origin` 是本站，防跨站请求。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::cache::Cache;
use crate::db::{self, now, sha256, Db, Role, SESSION_DAYS};
use crate::tunnel::{Agent, Agents, Head, Who, MAX_MESSAGE, MAX_UPLOAD_CHUNK};

const SESSION_COOKIE: &str = "kite_s";
const PC_COOKIE: &str = "kite_pc";

pub struct Invite {
    /// None = 新建账号；Some = 给这个用户重设密码
    pub user: Option<String>,
    pub expires: u64,
    /// 谁在网页上邀请的（服务器命令行生成的是 None）
    pub by: Option<String>,
}

/// 网页上生成的邀请链接：24 小时有效（要发给朋友，30 分钟太短），每人最多同时 5 条
pub const WEB_INVITE_SECS: u64 = 24 * 3600;
pub const WEB_INVITE_MAX: usize = 5;

#[derive(Clone)]
pub struct S {
    pub db: Arc<Db>,
    pub agents: Arc<Agents>,
    pub limiter: Arc<Limiter>,
    /// 一次性设置链接：令牌的 SHA-256 → 用途
    pub invites: Arc<Mutex<HashMap<String, Invite>>>,
    /// 电脑发来的、内容不会变的文件
    pub cache: Arc<Cache>,
}

pub fn router(s: S) -> Router {
    Router::new()
        .route("/login", get(page_login))
        .route("/setup", get(page_setup))
        .route("/computers", get(page_computers))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/logout_others", post(logout_others))
        .route("/api/me", get(me))
        .route("/api/select", post(select))
        .route("/api/computer_remove", post(computer_remove))
        .route("/api/member_add", post(member_add))
        .route("/api/member_remove", post(member_remove))
        .route("/api/invite", post(invite))
        .route("/api/setup", post(setup))
        .route("/api/agent/login", post(agent_login))
        .route("/api/agent/logout", post(agent_logout))
        .route("/api/agent/ws", get(agent_ws))
        .route("/api/{*rest}", get(not_found).post(not_found))
        .route("/ws", get(browser_ws))
        .fallback(proxy)
        .layer(middleware::from_fn(security_headers))
        .with_state(s)
}

async fn security_headers(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("same-origin"));
    r
}

async fn not_found() -> Response {
    err(StatusCode::NOT_FOUND, "没有这个接口")
}

// ---------- 小工具 ----------

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

fn cookie(h: &HeaderMap, name: &str) -> Option<String> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

fn secure(h: &HeaderMap) -> bool {
    h.get("x-forwarded-proto").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"))
}

fn set_cookie(h: &HeaderMap, name: &str, value: &str, max_age: u64) -> String {
    let sec = if secure(h) { "; Secure" } else { "" };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{sec}")
}

/// 真实 IP：Caddy 把客户端地址放在 X-Forwarded-For（不信任外面带进来的），没有就用对端地址
fn client_ip(h: &HeaderMap, peer: &SocketAddr) -> String {
    h.get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| peer.ip().to_string())
}

fn user_agent(h: &HeaderMap) -> String {
    h.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string()
}

/// `Origin` 必须是本站（浏览器发 POST、WebSocket 都会带）
fn same_origin(h: &HeaderMap) -> bool {
    let (Some(o), Some(host)) = (h.get(header::ORIGIN).and_then(|v| v.to_str().ok()), h.get(header::HOST).and_then(|v| v.to_str().ok())) else {
        return false;
    };
    o.strip_prefix("https://").or_else(|| o.strip_prefix("http://")).is_some_and(|rest| rest.eq_ignore_ascii_case(host))
}

fn with_cookies(mut r: Response, cookies: impl IntoIterator<Item = String>) -> Response {
    for c in cookies {
        if let Ok(v) = c.parse() {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    r
}

fn wants_html(h: &HeaderMap) -> bool {
    h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("text/html"))
}

// ---------- 登录状态 ----------

struct Auth {
    user: String,
    sid: String,
    /// 会话顺延了，要把 Cookie 的有效期也往后推
    refresh: Option<String>,
}

fn auth(s: &S, h: &HeaderMap, ip: &str) -> Option<Auth> {
    let t = cookie(h, SESSION_COOKIE)?;
    let (user, sid, last) = s.db.session(&t)?;
    // 每小时最多写一次盘
    let refresh = if now().saturating_sub(last) > 3600 {
        let _ = s.db.touch_session(&user, &sid, ip);
        Some(set_cookie(h, SESSION_COOKIE, &t, SESSION_DAYS * 86400))
    } else {
        None
    };
    Some(Auth { user, sid, refresh })
}

enum Pick {
    Chosen(String, Option<String>),
    Choose,
}

/// 这次请求要去哪台电脑：Cookie 里选过的；没选过且只有一台就用那台（自己的和别人共享的都算）
fn pick(s: &S, user: &str, h: &HeaderMap) -> Pick {
    let ids: Vec<String> = s.db.computers_for(user).into_iter().map(|a| a.id).collect();
    if let Some(c) = cookie(h, PC_COOKIE).filter(|c| ids.contains(c)) {
        return Pick::Chosen(c, None);
    }
    if ids.len() == 1 {
        return Pick::Chosen(ids[0].clone(), Some(set_cookie(h, PC_COOKIE, &ids[0], 365 * 86400)));
    }
    Pick::Choose
}

// ---------- 试错限速 ----------

/// 同一个用户名连错 5 次锁 15 分钟；同一个 IP 一小时内错 20 次锁一小时
#[derive(Default)]
pub struct Limiter {
    m: Mutex<HashMap<String, Slot>>,
}

#[derive(Default, Clone, Copy)]
struct Slot {
    fails: u32,
    first: u64,
    until: u64,
}

impl Limiter {
    pub fn blocked(&self, ip: &str, user: &str) -> Option<u64> {
        let n = now();
        let m = self.m.lock().unwrap();
        // 用户名为空：只看 IP（一次性链接用）
        let keys = [Some(format!("ip:{ip}")), (!user.is_empty()).then(|| format!("u:{user}"))];
        keys.iter().flatten().filter_map(|k| m.get(k)).filter(|s| s.until > n).map(|s| s.until - n).max()
    }

    pub fn fail(&self, ip: &str, user: &str) {
        let n = now();
        let mut m = self.m.lock().unwrap();
        if m.len() > 10_000 {
            m.retain(|_, s| s.until > n || n - s.first < 3600);
        }
        if !user.is_empty() {
            let u = m.entry(format!("u:{user}")).or_default();
            u.fails += 1;
            if u.fails >= 5 {
                *u = Slot { fails: 0, first: n, until: n + 15 * 60 };
            }
        }
        let i = m.entry(format!("ip:{ip}")).or_default();
        if n.saturating_sub(i.first) > 3600 {
            *i = Slot { fails: 0, first: n, until: 0 };
        }
        i.fails += 1;
        if i.fails >= 20 {
            *i = Slot { fails: 0, first: n, until: n + 3600 };
        }
    }

    pub fn ok(&self, user: &str) {
        self.m.lock().unwrap().remove(&format!("u:{user}"));
    }
}

fn too_many(secs: u64) -> Response {
    err(StatusCode::TOO_MANY_REQUESTS, &format!("试错太多次了，{} 分钟后再试", secs.div_ceil(60)))
}

/// 核对用户名密码（浏览器登录和电脑登录共用）。成功返回规范化的用户名
async fn check_login(s: &S, ip: &str, name: &str, pw: &str) -> Result<String, Response> {
    let name = name.trim().to_lowercase();
    if let Some(wait) = s.limiter.blocked(ip, &name) {
        return Err(too_many(wait));
    }
    let hash = s.db.user_hash(&name);
    let pw = pw.to_string();
    let ok = tokio::task::spawn_blocking(move || match hash {
        Some(h) => db::verify_password(&pw, &h),
        None => {
            db::dummy_verify(&pw);
            false
        }
    })
    .await
    .unwrap_or(false);
    if !ok {
        s.limiter.fail(ip, &name);
        tracing::warn!("登录失败：用户 {name:?}，来自 {ip}");
        return Err(err(StatusCode::UNAUTHORIZED, "用户名或密码不对"));
    }
    s.limiter.ok(&name);
    Ok(name)
}

// ---------- 页面 ----------

fn page(view: Value) -> Response {
    // `<` 转义，电脑名里写 </script> 也跳不出脚本
    let html = include_str!("page.html").replace("\"__VIEW__\"", &view.to_string().replace('<', "\\u003c"));
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response()
}

async fn page_login(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap) -> Response {
    if auth(&s, &h, &client_ip(&h, &peer)).is_some() {
        return Redirect::to("/").into_response();
    }
    page(json!({ "view": "login" }))
}

#[derive(Deserialize)]
struct SetupQuery {
    #[serde(default)]
    t: String,
}

async fn page_setup(State(s): State<S>, Query(q): Query<SetupQuery>) -> Response {
    let inv = s.invites.lock().unwrap().get(&sha256(&q.t)).filter(|i| i.expires > now()).map(|i| (i.user.clone(), i.by.clone()));
    match inv {
        Some((user, by)) => page(json!({ "view": "setup", "user": user, "by": by })),
        None => page(json!({ "view": "expired" })),
    }
}

async fn page_computers(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap) -> Response {
    match auth(&s, &h, &client_ip(&h, &peer)) {
        Some(a) => with_cookies(page(json!({ "view": "computers" })), a.refresh),
        None => Redirect::to("/login").into_response(),
    }
}

// ---------- 浏览器的接口 ----------

#[derive(Deserialize)]
struct LoginBody {
    name: String,
    password: String,
}

async fn login(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, Json(b): Json<LoginBody>) -> Response {
    if !same_origin(&h) {
        return err(StatusCode::FORBIDDEN, "来源不对");
    }
    let ip = client_ip(&h, &peer);
    let name = match check_login(&s, &ip, &b.name, &b.password).await {
        Ok(n) => n,
        Err(r) => return r,
    };
    match s.db.new_session(&name, &ip, &user_agent(&h)) {
        Ok(t) => {
            tracing::info!("用户 {name} 在 {ip} 登录了网页");
            with_cookies(Json(json!({ "ok": true })).into_response(), [set_cookie(&h, SESSION_COOKIE, &t, SESSION_DAYS * 86400)])
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// 要登录、要本站来源的 POST 接口
fn guarded(s: &S, h: &HeaderMap, peer: &SocketAddr) -> Result<Auth, Response> {
    if !same_origin(h) {
        return Err(err(StatusCode::FORBIDDEN, "来源不对"));
    }
    auth(s, h, &client_ip(h, peer)).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "请先登录"))
}

async fn logout(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap) -> Response {
    let a = match guarded(&s, &h, &peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let _ = s.db.drop_sessions(&a.user, None, Some(&a.sid));
    with_cookies(Json(json!({ "ok": true })).into_response(), [set_cookie(&h, SESSION_COOKIE, "", 0)])
}

async fn logout_others(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap) -> Response {
    let a = match guarded(&s, &h, &peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    match s.db.drop_sessions(&a.user, Some(&a.sid), None) {
        Ok(n) => Json(json!({ "ok": true, "count": n })).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn me(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap) -> Response {
    let Some(a) = auth(&s, &h, &client_ip(&h, &peer)) else {
        return err(StatusCode::UNAUTHORIZED, "请先登录");
    };
    let current = match pick(&s, &a.user, &h) {
        Pick::Chosen(id, _) => Some(id),
        Pick::Choose => None,
    };
    let computers: Vec<Value> = s
        .db
        .computers_for(&a.user)
        .into_iter()
        .map(|c| {
            json!({ "id": c.id, "name": c.name, "online": s.agents.online(&c.id), "last_seen": c.last_seen,
                    "owner": c.owner, "role": c.role.as_str(), "members": c.members })
        })
        .collect();
    let v = s.db.read(|d| {
        let u = d.users.iter().find(|u| u.name == a.user)?;
        Some(json!({
            "user": u.name,
            "current": current,
            "computers": computers,
            "sessions": u.sessions.iter().rev().map(|x| json!({ "id": x.id, "ip": x.ip, "ua": x.ua, "created": x.created, "last_seen": x.last_seen, "current": x.id == a.sid })).collect::<Vec<_>>(),
        }))
    });
    match v {
        Some(v) => with_cookies(Json(v).into_response(), a.refresh),
        None => err(StatusCode::UNAUTHORIZED, "请先登录"),
    }
}

#[derive(Deserialize)]
struct IdBody {
    id: String,
}

async fn select(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, Json(b): Json<IdBody>) -> Response {
    let a = match guarded(&s, &h, &peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if s.db.access(&a.user, &b.id).is_none() {
        return err(StatusCode::NOT_FOUND, "没有这台电脑");
    }
    with_cookies(Json(json!({ "ok": true })).into_response(), [set_cookie(&h, PC_COOKIE, &b.id, 365 * 86400)])
}

async fn computer_remove(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, Json(b): Json<IdBody>) -> Response {
    let a = match guarded(&s, &h, &peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    match s.db.remove_computer(&a.user, &b.id) {
        Ok(true) => {
            s.agents.kick(&b.id);
            s.cache.forget(&b.id);
            tracing::info!("用户 {} 移除了电脑 {}", a.user, b.id);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => err(StatusCode::NOT_FOUND, "没有这台电脑"),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

#[derive(Deserialize)]
struct MemberBody {
    id: String,
    name: String,
}

/// 主人把这台电脑共享给另一个 Kite 账号
async fn member_add(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, Json(b): Json<MemberBody>) -> Response {
    let a = match guarded(&s, &h, &peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    match s.db.add_member(&a.user, &b.id, &b.name) {
        Ok(()) => {
            tracing::info!("用户 {} 把电脑 {} 共享给了 {}", a.user, b.id, b.name);
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => err(StatusCode::BAD_REQUEST, &e.to_string()),
    }
}

/// 取消共享：主人移除某个成员，或者成员自己退出。他开着的连接马上断开
async fn member_remove(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, Json(b): Json<MemberBody>) -> Response {
    let a = match guarded(&s, &h, &peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let name = b.name.trim().to_lowercase();
    match s.db.remove_member(&a.user, &b.id, &name) {
        Ok(true) => {
            s.agents.drop_user(&b.id, &name);
            tracing::info!("用户 {} 取消了电脑 {} 对 {} 的共享", a.user, b.id, name);
            Json(json!({ "ok": true })).into_response()
        }
        Ok(false) => err(StatusCode::NOT_FOUND, "没有这个成员"),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// 在网页上生成一条注册链接发给朋友（只有名下有电脑的账号能生成）。朋友注册好以后把用户名发回来，再用“添加朋友”共享
async fn invite(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap) -> Response {
    let a = match guarded(&s, &h, &peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if !s.db.computers_for(&a.user).iter().any(|c| c.role == Role::Owner) {
        return err(StatusCode::FORBIDDEN, "只有名下有电脑的账号能邀请朋友");
    }
    let t = db::token();
    {
        let mut inv = s.invites.lock().unwrap();
        inv.retain(|_, i| i.expires > now());
        if inv.values().filter(|i| i.by.as_deref() == Some(a.user.as_str())).count() >= WEB_INVITE_MAX {
            return err(StatusCode::TOO_MANY_REQUESTS, "没用掉的邀请链接太多了，等朋友用掉或者过期（24 小时）再生成");
        }
        inv.insert(sha256(&t), Invite { user: None, expires: now() + WEB_INVITE_SECS, by: Some(a.user.clone()) });
    }
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("bykite.app");
    let scheme = if secure(&h) { "https" } else { "http" };
    tracing::info!("用户 {} 生成了一条邀请链接", a.user);
    Json(json!({ "url": format!("{scheme}://{host}/setup?t={t}"), "hours": WEB_INVITE_SECS / 3600 })).into_response()
}

#[derive(Deserialize)]
struct SetupBody {
    t: String,
    #[serde(default)]
    name: String,
    password: String,
}

/// 用一次性链接建账号或重设密码，成功后直接登录
async fn setup(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, Json(b): Json<SetupBody>) -> Response {
    if !same_origin(&h) {
        return err(StatusCode::FORBIDDEN, "来源不对");
    }
    let ip = client_ip(&h, &peer);
    if let Some(wait) = s.limiter.blocked(&ip, "") {
        return too_many(wait);
    }
    let key = sha256(&b.t);
    let inv = s.invites.lock().unwrap().get(&key).filter(|i| i.expires > now()).map(|i| i.user.clone());
    let Some(target) = inv else {
        s.limiter.fail(&ip, "");
        return err(StatusCode::GONE, "链接已失效（过期了或者已经用过），请让发链接给你的人重新生成一条");
    };
    let pw = b.password.clone();
    let db = s.db.clone();
    let name = target.clone().unwrap_or_else(|| b.name.clone());
    let res = tokio::task::spawn_blocking(move || match &target {
        Some(u) => db.set_password(u, &pw).map(|_| u.clone()),
        None => db.create_user(&name, &pw).and_then(|_| db::check_name(&name)),
    })
    .await
    .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
    let user = match res {
        Ok(u) => u,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    s.invites.lock().unwrap().remove(&key);
    tracing::info!("用户 {user} 通过一次性链接设置了密码（{ip}）");
    match s.db.new_session(&user, &ip, &user_agent(&h)) {
        Ok(t) => with_cookies(Json(json!({ "ok": true })).into_response(), [set_cookie(&h, SESSION_COOKIE, &t, SESSION_DAYS * 86400)]),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

// ---------- 电脑的接口 ----------

#[derive(Deserialize)]
struct AgentLoginBody {
    name: String,
    password: String,
    computer: String,
}

async fn agent_login(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, Json(b): Json<AgentLoginBody>) -> Response {
    let ip = client_ip(&h, &peer);
    let user = match check_login(&s, &ip, &b.name, &b.password).await {
        Ok(n) => n,
        Err(r) => return r,
    };
    let computer = b.computer.trim();
    if computer.is_empty() || computer.chars().count() > 40 {
        return err(StatusCode::BAD_REQUEST, "电脑名字要 1–40 个字");
    }
    match s.db.add_computer(&user, computer) {
        Ok((id, token)) => {
            // 同一台电脑重新登录：旧令牌作废，旧连接踢掉
            s.agents.kick(&id);
            tracing::info!("用户 {user} 的电脑 {computer}（{id}）在 {ip} 登录");
            Json(json!({ "token": token, "id": id, "computer": computer, "user": user })).into_response()
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

async fn agent_logout(State(s): State<S>, h: HeaderMap) -> Response {
    let Some((user, id, _)) = bearer(&h).and_then(|t| s.db.computer(t)) else {
        return err(StatusCode::UNAUTHORIZED, "令牌无效");
    };
    let _ = s.db.remove_computer(&user, &id);
    s.agents.kick(&id);
    s.cache.forget(&id);
    Json(json!({ "ok": true })).into_response()
}

async fn agent_ws(State(s): State<S>, h: HeaderMap, up: WebSocketUpgrade) -> Response {
    let Some((owner, id, _)) = bearer(&h).and_then(|t| s.db.computer(t)) else {
        return err(StatusCode::UNAUTHORIZED, "令牌无效，请在电脑上重新 kitecode login");
    };
    // 新版 agent 声明会按身份隔开共享的成员；旧版的只转主人的请求
    let spaces = h.get("x-kite-spaces").is_some_and(|v| v == "1");
    let upload = h.get("x-kite-upload").is_some_and(|v| v == "1");
    let _ = s.db.seen_computer(&id);
    let agents = s.agents.clone();
    let db = s.db.clone();
    let cache = s.cache.clone();
    up.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |sock| async move {
        // 连上一会儿后把网页文件预先拉进缓存
        let (a, c, i) = (agents.clone(), cache, id.clone());
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if let Some(agent) = a.get(&i) {
                crate::cache::prewarm(c, agent, i, Who { user: owner, role: Role::Owner }).await;
            }
        });
        agents.serve(id.clone(), sock, spaces, upload).await;
        let _ = db.seen_computer(&id);
    })
}

// ---------- 转给电脑 ----------

/// 登录了、选好了电脑、电脑在线：返回那台电脑和“谁在用”；否则返回该给浏览器的响应
fn target(s: &S, h: &HeaderMap, peer: &SocketAddr, path: &str) -> Result<(Arc<Agent>, Vec<String>, String, Who), Response> {
    let html = wants_html(h);
    let Some(a) = auth(s, h, &client_ip(h, peer)) else {
        return Err(if html { Redirect::to("/login").into_response() } else { err(StatusCode::UNAUTHORIZED, "请先登录") });
    };
    let mut cookies: Vec<String> = a.refresh.into_iter().collect();
    let id = match pick(s, &a.user, h) {
        Pick::Chosen(id, c) => {
            cookies.extend(c);
            id
        }
        Pick::Choose => return Err(if html { Redirect::to("/computers").into_response() } else { err(StatusCode::CONFLICT, "先选一台电脑") }),
    };
    let Some(acc) = s.db.access(&a.user, &id) else {
        return Err(err(StatusCode::NOT_FOUND, "没有这台电脑"));
    };
    let who = Who { user: a.user.clone(), role: acc.role };
    match s.agents.get(&id) {
        Some(agent) if acc.role == Role::Member && !agent.spaces => {
            Err(with_cookies(err(StatusCode::SERVICE_UNAVAILABLE, "这台电脑上的 Kite 版本太旧，还不支持共享，请主人更新"), cookies))
        }
        Some(agent) => Ok((agent, cookies, id, who)),
        None => {
            let name = Some(acc.name.clone());
            let r = if html && path != "/ws" {
                let mut r = page(json!({ "view": "offline", "computer": name }));
                *r.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
                r
            } else {
                err(StatusCode::SERVICE_UNAVAILABLE, "电脑不在线")
            };
            Err(with_cookies(r, cookies))
        }
    }
}

const FORWARD_REQ: [&str; 4] = ["accept", "if-none-match", "if-modified-since", "range"];
const FORWARD_RESP: [&str; 7] = ["content-type", "cache-control", "etag", "last-modified", "content-range", "accept-ranges", "vary"];

/// 内容不会变的路径：文件名带哈希的网页文件、对话图片。缓存里没有时不带条件头去电脑拿完整内容，好存下来
fn immutable_path(p: &str) -> bool {
    p.starts_with("/assets/") || p.starts_with("/img/")
}

fn respond(status: u16, headers: &[(String, String)], body: Body, cookies: Vec<String>) -> Response {
    let mut r = Response::new(body);
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    for (k, v) in headers {
        if FORWARD_RESP.contains(&k.to_ascii_lowercase().as_str()) {
            if let (Ok(k), Ok(v)) = (header::HeaderName::try_from(k.as_str()), HeaderValue::try_from(v.as_str())) {
                r.headers_mut().insert(k, v);
            }
        }
    }
    with_cookies(r, cookies)
}

async fn proxy(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request) -> Response {
    let h = req.headers().clone();
    let path = req.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let (agent, cookies, id, who) = match target(&s, &h, &peer, req.uri().path()) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if req.method() == Method::PUT && req.uri().path() == "/up" {
        return upload(agent, who, path, cookies, h, req).await;
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return err(StatusCode::METHOD_NOT_ALLOWED, "只能 GET");
    }
    let head_only = req.method() == Method::HEAD;
    let cachable = immutable_path(req.uri().path()) && !h.contains_key(header::RANGE);
    // 对话图片只给有权看的人：缓存按账号分开，不经过电脑就不能拿到别人的
    let key = if req.uri().path().starts_with("/img/") { format!("{path}\u{0}{}", who.user) } else { path.clone() };
    let hit = if cachable { s.cache.get(&id, &key) } else { None };
    let hit = match hit {
        Some(e) => Some(e),
        None if cachable => match agent.get(&who, &path, vec![]).await {
            Ok((head, body)) => {
                s.cache.put(&id, &key, &head, &body);
                match s.cache.get(&id, &key) {
                    Some(e) => Some(e),
                    // 不该缓存的（比如 404）：原样给浏览器
                    None => return respond(head.status, &head.headers, if head_only { Body::empty() } else { Body::from(body) }, cookies),
                }
            }
            Err(e) => return err(StatusCode::BAD_GATEWAY, &e.to_string()),
        },
        None => None,
    };
    if let Some(e) = hit {
        let cond = |n: header::HeaderName| h.get(n).and_then(|v| v.to_str().ok());
        if e.not_modified(cond(header::IF_NONE_MATCH), cond(header::IF_MODIFIED_SINCE)) {
            return respond(304, &e.headers, Body::empty(), cookies);
        }
        let mut r = respond(e.status, &e.headers, if head_only { Body::empty() } else { Body::from(e.body.clone()) }, cookies);
        r.headers_mut().insert("x-kite-cache", HeaderValue::from_static("hit"));
        return r;
    }
    let fwd: Vec<(String, String)> =
        FORWARD_REQ.iter().filter_map(|k| h.get(*k).and_then(|v| v.to_str().ok()).map(|v| (k.to_string(), v.to_string()))).collect();
    match agent.get(&who, &path, fwd).await {
        Ok((Head { status, headers }, body)) => respond(status, &headers, if head_only { Body::empty() } else { Body::from(body) }, cookies),
        Err(e) => err(StatusCode::BAD_GATEWAY, &e.to_string()),
    }
}

/// 上传文件的一块：原样转给电脑（电脑按账号决定放哪、能不能放）
async fn upload(agent: Arc<Agent>, who: Who, path: String, cookies: Vec<String>, h: HeaderMap, req: Request) -> Response {
    if !same_origin(&h) {
        return err(StatusCode::FORBIDDEN, "来源不对");
    }
    if !agent.upload {
        return with_cookies(err(StatusCode::SERVICE_UNAVAILABLE, "这台电脑上的 Kite 版本太旧，还不支持上传文件，请主人更新"), cookies);
    }
    let body = match axum::body::to_bytes(req.into_body(), MAX_UPLOAD_CHUNK).await {
        Ok(b) => b,
        Err(_) => return err(StatusCode::PAYLOAD_TOO_LARGE, "这一块太大或者没传完"),
    };
    match agent.put(&who, &path, body).await {
        Ok((Head { status, headers }, body)) => respond(status, &headers, Body::from(body), cookies),
        Err(e) => err(StatusCode::BAD_GATEWAY, &e.to_string()),
    }
}

async fn browser_ws(State(s): State<S>, ConnectInfo(peer): ConnectInfo<SocketAddr>, h: HeaderMap, up: WebSocketUpgrade) -> Response {
    if !same_origin(&h) {
        return err(StatusCode::FORBIDDEN, "来源不对");
    }
    let (agent, _, _, user) = match target(&s, &h, &peer, "/ws") {
        Ok(x) => x,
        Err(r) => return r,
    };
    let who = client_ip(&h, &peer);
    up.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |sock| pump(agent, sock, who, user))
}

/// 浏览器那条 `/ws` 和电脑之间来回搬消息
async fn pump(agent: Arc<Agent>, socket: WebSocket, who: String, user: Who) {
    let Ok((id, mut from_agent)) = agent.open(&user).await else { return };
    let started = std::time::Instant::now();
    let (mut up, mut down) = (0usize, 0usize);
    let mut why = "浏览器关闭";
    let (mut sink, mut stream) = socket.split();
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    loop {
        tokio::select! {
            m = from_agent.recv() => match m {
                Some(t) => {
                    down += t.len();
                    if sink.send(Message::Text(t.into())).await.is_err() { why = "发给浏览器失败"; break }
                }
                None => { why = "电脑那边断了或浏览器太慢"; break }
            },
            m = stream.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    up += t.len();
                    if agent.send_msg(id, t.to_string()).await.is_err() { why = "电脑断了"; break }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => { why = "浏览器连接出错"; break }
                _ => {}
            },
            _ = ping.tick() => if sink.send(Message::Ping(Default::default())).await.is_err() { why = "ping 发不出去"; break },
        }
    }
    tracing::info!("浏览器连接结束（{} 在 {who}）：{why}，持续 {} 秒，收 {} KB、发 {} KB", user.user, started.elapsed().as_secs(), up / 1024, down / 1024);
    agent.close(id).await;
    let _ = sink.send(Message::Close(None)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hm(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(header::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        h
    }

    #[test]
    fn origin_check() {
        assert!(same_origin(&hm(&[("origin", "https://bykite.app"), ("host", "bykite.app")])));
        assert!(!same_origin(&hm(&[("origin", "https://evil.example"), ("host", "bykite.app")])));
        assert!(!same_origin(&hm(&[("origin", "https://bykite.app.evil.example"), ("host", "bykite.app")])));
        assert!(!same_origin(&hm(&[("host", "bykite.app")])));
    }

    #[test]
    fn cookies_and_ip() {
        let h = hm(&[("cookie", "a=1; kite_s=abc"), ("cookie", "kite_pc=p1"), ("x-forwarded-for", "9.9.9.9, 10.0.0.1"), ("x-forwarded-proto", "https")]);
        assert_eq!(cookie(&h, "kite_s").as_deref(), Some("abc"));
        assert_eq!(cookie(&h, "kite_pc").as_deref(), Some("p1"));
        assert_eq!(cookie(&h, "kite"), None);
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        assert_eq!(client_ip(&h, &peer), "9.9.9.9");
        assert_eq!(client_ip(&HeaderMap::new(), &peer), "127.0.0.1");
        assert!(set_cookie(&h, "x", "y", 5).ends_with("; Secure"));
    }

    #[test]
    fn limiter_locks_user_then_ip() {
        let l = Limiter::default();
        for _ in 0..4 {
            l.fail("1.1.1.1", "me");
        }
        assert!(l.blocked("1.1.1.1", "me").is_none());
        l.fail("1.1.1.1", "me");
        assert!(l.blocked("2.2.2.2", "me").is_some(), "用户被锁，换 IP 也不行");
        assert!(l.blocked("1.1.1.1", "other").is_none());
        for i in 0..20 {
            l.fail("3.3.3.3", &format!("u{i}"));
        }
        assert!(l.blocked("3.3.3.3", "fresh").is_some(), "IP 被锁");
        l.ok("me");
        assert!(l.blocked("2.2.2.2", "me").is_none());
    }
}
