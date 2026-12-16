//! 网页入口：静态页面 + 一条 WebSocket（`/ws`）。
//!
//! 访问控制：从这台机器自己（回环地址）直接来的请求放行；其他来源（比如 Docker 宿主机经端口映射进来的浏览器）
//! 要带一次启动时打印的访问链接 `?k=…`，之后靠 HttpOnly Cookie。
//!
//! 经反向代理 / ssh 隧道从外网进来的请求在这里看也是回环地址，所以：带了代理头（`X-Forwarded-For` 等）的请求
//! 不算本机；`--public-listen` 开的那个端口（给隧道用）一律要令牌。
//!
//! 电脑共享给了朋友时，朋友的 claude 也跑在这台机器上：回环地址来的连接还要是 root（或 agent 自己的用户）发起的才放行，
//! 发起者看 `/proc/net/tcp` 里这条连接的属主。本机直接访问的都算主人；经 kite-relay 来的按 relay 说的身份（[`Who`]）。
//!
//! WebSocket 上的消息都是 JSON：网页发 `{"op": …}`，agent 回 `{"t": …}`；中枢的广播原样转发。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get, put};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};
use tower_http::services::{ServeDir, ServeFile};

use crate::hub::{Hub, Prefs};
use crate::spaces::{self, Space};

/// 经 kite-relay 来的请求是谁发的：空间名（主人是空字符串）。本机直接来的请求没有这个，算主人
#[derive(Clone, Debug)]
pub struct Who(pub String);

pub const COOKIE: &str = "kite_k";

#[derive(Clone)]
pub struct App {
    pub hub: Arc<Hub>,
    pub token: Arc<str>,
    /// 回环地址免令牌（公网入口那个端口设成 false）
    pub trust_loopback: bool,
}

/// 反向代理会加的头：带了就说明请求其实来自别处
const PROXY_HEADERS: [&str; 4] = ["x-forwarded-for", "x-real-ip", "forwarded", "x-forwarded-host"];

fn is_local(app: &App, peer: &SocketAddr, req: &Request) -> bool {
    app.trust_loopback && peer.ip().is_loopback() && !PROXY_HEADERS.iter().any(|h| req.headers().contains_key(*h)) && trusted_uid(peer)
}

/// 本机连进来的这条连接是不是 root 或 agent 自己的用户发起的（共享成员的 claude 不算）
fn trusted_uid(peer: &SocketAddr) -> bool {
    let me = spaces::euid();
    socket_uid(peer).is_some_and(|u| u == 0 || u == me)
}

/// 在 `/proc/net/tcp{,6}` 里找本地地址等于 `peer` 的那条连接（对方那一端），返回它的属主 UID
fn socket_uid(peer: &SocketAddr) -> Option<u32> {
    let ip = match peer.ip() {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map(std::net::IpAddr::V4).unwrap_or(peer.ip()),
        v4 => v4,
    };
    let want = SocketAddr::new(ip, peer.port());
    ["/proc/net/tcp", "/proc/net/tcp6"].iter().find_map(|f| std::fs::read_to_string(f).ok().and_then(|t| find_uid(&t, &want)))
}

fn find_uid(table: &str, want: &SocketAddr) -> Option<u32> {
    table.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (parse_addr(f.get(1)?)? == *want).then(|| f.get(7)?.parse().ok()).flatten()
    })
}

/// `/proc/net/tcp` 的地址：十六进制，每 4 字节一组按本机字节序；端口是大端。IPv4 映射的 IPv6 地址换成 IPv4
fn parse_addr(s: &str) -> Option<SocketAddr> {
    let (a, p) = s.split_once(':')?;
    let port = u16::from_str_radix(p, 16).ok()?;
    let mut bytes = Vec::with_capacity(16);
    for i in (0..a.len()).step_by(8) {
        bytes.extend(u32::from_str_radix(a.get(i..i + 8)?, 16).ok()?.to_ne_bytes());
    }
    let ip = match bytes.len() {
        4 => std::net::IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?),
        16 => {
            let v6 = std::net::Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?);
            v6.to_ipv4_mapped().map(std::net::IpAddr::V4).unwrap_or(std::net::IpAddr::V6(v6))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

fn via_https(req: &Request) -> bool {
    req.headers().get("x-forwarded-proto").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"))
}

pub fn router(app: App, web: &Path) -> Router {
    inner(app.clone(), web).layer(middleware::from_fn_with_state(app, guard))
}

/// 不查令牌的路由：经 kite-relay 进来的请求已经在服务器上登录过了，直接用这个
pub fn inner(app: App, web: &Path) -> Router {
    let files = ServeDir::new(web).not_found_service(ServeFile::new(web.join("index.html")));
    Router::new()
        .route("/ws", get(ws))
        .route("/img/{epoch}/{sid}/{seq}/{n}", get(img))
        .route("/up", put(upload).layer(axum::extract::DefaultBodyLimit::max(crate::upload::MAX_CHUNK + 1024)))
        // `/api/` 是 kite-relay 的；直接连电脑时没有，网页据此判断是不是经服务器登录的
        .route("/api/{*rest}", any(|| async { StatusCode::NOT_FOUND }))
        .fallback_service(files)
        .layer(middleware::from_fn(cache_headers))
        .with_state(app)
}

fn cookie_token(req: &Request) -> Option<String> {
    let raw = req.headers().get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|kv| kv.trim().strip_prefix(&format!("{COOKIE}=")).map(String::from))
}

fn query_token(req: &Request) -> Option<String> {
    req.uri().query()?.split('&').find_map(|kv| kv.strip_prefix("k=").map(String::from))
}

/// 常数时间比较，避免按响应时间猜令牌
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn guard(State(app): State<App>, ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request, next: Next) -> Response {
    if is_local(&app, &peer, &req) || cookie_token(&req).is_some_and(|t| same(&t, &app.token)) {
        return next.run(req).await;
    }
    if query_token(&req).is_some_and(|t| same(&t, &app.token)) {
        let mut r = Redirect::to(req.uri().path()).into_response();
        let secure = if via_https(&req) { "; Secure" } else { "" };
        let c = format!("{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age=31536000{secure}", app.token);
        r.headers_mut().insert(header::SET_COOKIE, c.parse().unwrap());
        return r;
    }
    (StatusCode::UNAUTHORIZED, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "请用 kitecode 启动时打印的链接打开（带 ?k=…）").into_response()
}

/// 网页文件的缓存。`/assets/` 下的文件名带内容哈希，内容变了名字就变，让浏览器缓存一年、不再回来确认
/// （每次确认都要跨太平洋走一个来回）；页面本身和图标每次都确认一下，新版本能马上拿到。
/// 只给成功的响应加：没登录时的 401 不能被缓存住。在 `guard` 里面一层，401 根本不经过这里
async fn cache_headers(req: Request, next: Next) -> Response {
    let assets = req.uri().path().starts_with("/assets/");
    let mut r = next.run(req).await;
    if r.status() != StatusCode::OK || r.headers().contains_key(header::CACHE_CONTROL) {
        return r;
    }
    let v = if assets { "private, max-age=31536000, immutable" } else { "no-cache" };
    r.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static(v));
    r
}

/// 对话里的图片。地址带着 agent 这次运行的代号，内容不会变，让浏览器一直缓存
async fn img(
    State(app): State<App>,
    who: Option<axum::Extension<Who>>,
    axum::extract::Path((epoch, sid, seq, n)): axum::extract::Path<(u64, String, usize, usize)>,
) -> Response {
    if epoch != crate::slim::epoch() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(sp) = app.hub.spaces().get(who.as_ref().map(|w| w.0 .0.as_str()).unwrap_or(spaces::OWNER)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match app.hub.image(&sp, &sid, seq, n) {
        Some((kind, bytes)) => ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "private, max-age=31536000, immutable".to_string())], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// 上传文件的一块（见 upload.rs）。`dir` 是会话的工作目录，必须在这个空间的根目录下面；`to=attach` 是对话附件，放进附件目录
async fn upload(
    State(app): State<App>,
    who: Option<axum::Extension<Who>>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    let reply = |status: u16, v: Value| (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), axum::Json(v)).into_response();
    let c = match crate::upload::Chunk::parse(&q) {
        Ok(c) => c,
        Err(e) => return reply(e.status, e.body),
    };
    let name = who.map(|w| w.0 .0).unwrap_or_else(|| spaces::OWNER.to_string());
    let hub = app.hub.clone();
    let dir = q.get("dir").cloned().unwrap_or_default();
    let attach = q.get("to").is_some_and(|v| v == "attach");
    let res = tokio::task::spawn_blocking(move || {
        let sp = hub.spaces().resolve(&name).map_err(|e| crate::upload::UpErr { status: 403, body: json!({ "error": format!("{e:#}") }) })?;
        if attach {
            let root = hub.attach_dir(&sp);
            let dir = root.join(&c.id[..8]);
            return crate::upload::put(&sp.name, sp.run_as.clone(), dir, c, body.to_vec(), Some(root));
        }
        let dir = hub.check_cwd(&sp, &dir).map_err(|e| crate::upload::UpErr { status: 400, body: json!({ "error": format!("{e:#}") }) })?;
        crate::upload::put(&sp.name, sp.run_as.clone(), dir, c, body.to_vec(), None)
    })
    .await;
    match res {
        Ok(Ok(v)) => reply(200, v),
        Ok(Err(e)) => reply(e.status, e.body),
        Err(e) => reply(500, json!({ "error": e.to_string() })),
    }
}

/// 本机直接连的 `/ws`：一定是主人（经 kite-relay 来的不走这里，见 relay.rs）
async fn ws(State(app): State<App>, up: WebSocketUpgrade) -> Response {
    up.max_message_size(32 << 20).on_upgrade(move |s| session(app.hub, s))
}

async fn session(hub: Arc<Hub>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (in_tx, in_rx) = mpsc::channel::<String>(64);
    let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
    let core = tokio::spawn(session_core(hub, spaces::OWNER.to_string(), in_rx, out_tx));
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    loop {
        tokio::select! {
            out = out_rx.recv() => {
                let Some(s) = out else { break };
                if sink.send(text(s)).await.is_err() { break; }
            }
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(t))) => if in_tx.send(t.to_string()).await.is_err() { break },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
            _ = ping.tick() => {
                if sink.send(Message::Ping(Vec::new().into())).await.is_err() { break; }
            }
        }
    }
    core.abort();
}

/// 一个网页连接：先发快照，之后转发中枢的广播、处理网页发来的指令。
/// `space` 是谁在用（主人是空字符串），只转发这个空间的变化、只能动这个空间的会话。
/// `inbox` 是网页发来的原文，`out` 是要发给网页的；本机的 WebSocket 和经 kite-relay 来的连接都走这里
pub async fn session_core(hub: Arc<Hub>, space: String, mut inbox: mpsc::Receiver<String>, out: mpsc::Sender<String>) {
    let spaces = hub.spaces().clone();
    let name = space.clone();
    let sp = match tokio::task::spawn_blocking(move || spaces.resolve(&name)).await {
        Ok(Ok(sp)) => sp,
        res => {
            let e = res.map_or_else(|e| e.to_string(), |r| r.err().map(|e| format!("{e:#}")).unwrap_or_default());
            tracing::warn!("准备 {space} 的空间失败：{e}");
            let _ = out.send(json!({ "t": "error", "msg": format!("这台电脑没法给你开空间：{e}") }).to_string()).await;
            return;
        }
    };
    let mut events = hub.subscribe();
    if out.send(hub.snapshot(&sp).to_string()).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            ev = events.recv() => {
                let s = match ev {
                    Ok(e) if !e.for_space(&sp.name) => continue,
                    Ok(e) => e.body.to_string(),
                    // 网页跟不上：发一份完整快照让它重新对齐
                    Err(broadcast::error::RecvError::Lagged(_)) => json!({ "t": "resync" }).to_string(),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if out.send(s).await.is_err() { break; }
            }
            msg = inbox.recv() => {
                let Some(t) = msg else { break };
                let Ok(cmd) = serde_json::from_str::<Value>(&t) else { continue };
                let hub = hub.clone();
                let out = out.clone();
                let sp = sp.clone();
                tokio::spawn(async move {
                    let mut reply = handle(&hub, &sp, &cmd).await.unwrap_or_else(|e| json!({ "t": "error", "op": cmd["op"], "nonce": cmd["nonce"], "msg": e.to_string() }));
                    // 回执都带上请求的 nonce，网页那边的 call() 才等得到
                    if reply.is_object() && reply.get("nonce").is_none() && !cmd["nonce"].is_null() {
                        reply["nonce"] = cmd["nonce"].clone();
                    }
                    if !reply.is_null() { let _ = out.send(reply.to_string()).await; }
                });
            }
        }
    }
}

fn text(s: String) -> Message {
    Message::Text(s.into())
}

fn str_of(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// 共享的成员能用的指令。其余的（设置、Claude 账号、定时开窗……）只有主人能用
const MEMBER_OPS: &[&str] = &[
    "snapshot", "ping", "open", "older", "send", "answer", "configure", "rename", "delete", "delete_project", "limit", "stop", "interrupt",
    "context", "usage", "accounts", "dirs", "tex_macros", "mkdir",
];

async fn handle(hub: &Arc<Hub>, sp: &Arc<Space>, cmd: &Value) -> Result<Value> {
    let sid = str_of(cmd, "sid");
    let op = cmd["op"].as_str().unwrap_or_default();
    if !sp.is_owner() && !MEMBER_OPS.contains(&op) {
        anyhow::bail!("只有电脑的主人能做这个");
    }
    Ok(match op {
        "snapshot" => hub.snapshot(sp),
        // 网页的心跳：确认整条链路（手机 → 服务器 → 电脑）还通
        "ping" => json!({ "t": "pong" }),
        "open" => hub.open(sp, &sid, cmd["since"].as_u64(), cmd["epoch"].as_u64())?,
        "older" => hub.older(sp, &sid, cmd["before"].as_u64().unwrap_or(0), cmd["epoch"].as_u64().unwrap_or(0))?,
        "send" => {
            let images = cmd["images"].as_array().cloned().unwrap_or_default();
            let id = hub
                .send(
                    sp,
                    (!sid.is_empty()).then_some(sid),
                    cmd["cwd"].as_str().map(String::from),
                    str_of(cmd, "text"),
                    images,
                    Prefs::from_cmd(cmd),
                )
                .await?;
            json!({ "t": "sent", "sid": id, "nonce": cmd["nonce"] })
        }
        "answer" => {
            hub.answer(
                sp,
                &sid,
                &str_of(cmd, "request_id"),
                cmd["allow"].as_bool().unwrap_or(false),
                cmd["always"].as_bool().unwrap_or(false),
                cmd.get("updatedInput").cloned().filter(|v| !v.is_null()),
                cmd["message"].as_str().map(String::from),
            )
            .await?;
            Value::Null
        }
        "configure" => {
            hub.configure(sp, &sid, Prefs::from_cmd(cmd)).await?;
            Value::Null
        }
        "rename" => {
            hub.rename(sp, &sid, &str_of(cmd, "title"))?;
            Value::Null
        }
        "delete" => json!({ "t": "deleted", "count": hub.delete_session(sp, &sid).await?, "nonce": cmd["nonce"] }),
        "delete_project" => json!({ "t": "deleted", "count": hub.delete_project(sp, &str_of(cmd, "cwd")).await?, "nonce": cmd["nonce"] }),
        "limit" => {
            hub.set_limit_auto(sp, &sid, cmd["auto"].as_bool().unwrap_or(false), cmd["dismiss"].as_bool().unwrap_or(false))?;
            Value::Null
        }
        "stop" => {
            hub.stop(sp, &sid)?;
            Value::Null
        }
        "interrupt" => {
            hub.interrupt(sp, &sid).await?;
            Value::Null
        }
        "context" => json!({ "t": "context", "sid": sid, "data": hub.context(sp, &sid).await? }),
        // 成员用的是主人的本机账号（主人给的令牌），额度看它的
        "usage" => {
            let account = if sp.is_owner() { cmd["account"].as_str().unwrap_or(crate::accounts::DEFAULT).to_string() } else { crate::accounts::DEFAULT.to_string() };
            let data = hub.usage_of(&account, cmd["force"].as_bool().unwrap_or(false)).await?;
            json!({ "t": "usage", "account": account, "data": data })
        }
        "settings" => json!({ "t": "settings", "settings": hub.set_settings(&cmd["settings"]).await? }),
        "warmup_now" => {
            hub.clone().warmup_now();
            Value::Null
        }
        // 成员只看得到一个账号，不带邮箱、套餐这些主人的信息
        "accounts" if !sp.is_owner() => {
            let status = json!({ "logged_in": hub.spaces().token().is_some() });
            json!({ "t": "accounts", "accounts": [{ "id": crate::accounts::DEFAULT, "name": "主人的 Claude 账号", "status": status }] })
        }
        "accounts" => json!({ "t": "accounts", "accounts": hub.accounts().overview(cmd["force"].as_bool().unwrap_or(false)).await }),
        "friend_token" => {
            hub.spaces().set_token(cmd["token"].as_str())?;
            json!({ "t": "friend_token", "set": hub.spaces().token().is_some(), "nonce": cmd["nonce"] })
        }
        // 在手机上生成共享用的令牌：开始 → 授权链接；贴授权码 → 令牌直接存好，不发给网页
        "token_start" => json!({ "t": "token_url", "url": hub.token_flow.start().await?, "nonce": cmd["nonce"] }),
        "token_code" => {
            let t = hub.token_flow.code(&str_of(cmd, "code")).await?;
            hub.spaces().set_token(Some(&t))?;
            tracing::info!("生成了共享用的 Claude 令牌");
            json!({ "t": "friend_token", "set": true, "nonce": cmd["nonce"] })
        }
        "token_cancel" => {
            hub.token_flow.cancel().await;
            Value::Null
        }
        "account_add" => {
            let a = hub.accounts().add(&str_of(cmd, "name"))?;
            hub.emit_accounts().await;
            json!({ "t": "account_added", "id": a.id, "nonce": cmd["nonce"] })
        }
        "account_remove" => {
            let id = str_of(cmd, "id");
            if hub.account_in_use(&id) {
                anyhow::bail!("还有会话正用着这个账号，先把它们停下");
            }
            hub.accounts().remove(&id).await?;
            hub.emit_accounts().await;
            json!({ "t": "ok" })
        }
        "login_start" => {
            let id = str_of(cmd, "id");
            let url = hub.accounts().login_start(&id).await?;
            hub.emit_accounts().await;
            json!({ "t": "login", "id": id, "url": url, "nonce": cmd["nonce"] })
        }
        "login_code" => {
            let id = str_of(cmd, "id");
            let r = hub.accounts().login_code(&id, &str_of(cmd, "code")).await;
            hub.emit_accounts().await;
            json!({ "t": "login_done", "id": id, "status": r?, "nonce": cmd["nonce"] })
        }
        "login_cancel" => {
            hub.accounts().login_cancel(&str_of(cmd, "id")).await;
            hub.emit_accounts().await;
            Value::Null
        }
        "switch_account" => {
            hub.switch_account(sp, &sid, &str_of(cmd, "account")).await?;
            json!({ "t": "switched", "sid": sid, "nonce": cmd["nonce"] })
        }
        "dirs" => hub.dirs(sp),
        // 会话目录里论文自定义的 LaTeX 宏，网页渲染公式时用
        "tex_macros" => {
            let dir = hub.check_cwd(sp, &str_of(cmd, "cwd"))?;
            let macros = tokio::task::spawn_blocking(move || crate::texmacros::scan(&dir)).await?;
            json!({ "t": "tex_macros", "cwd": cmd["cwd"], "macros": macros })
        }
        "mkdir" => {
            let mut v = hub.mkdir(sp, &str_of(cmd, "name"))?;
            v["nonce"] = cmd["nonce"].clone();
            v
        }
        other => anyhow::bail!("不认识的指令：{other}"),
    })
}

/// 本机访问令牌：第一次启动时生成，存在数据目录里，重启后不变（浏览器里的 Cookie 继续有效）
pub fn load_token(dir: &Path) -> Result<String> {
    let p: PathBuf = dir.join("local-token");
    if let Ok(t) = std::fs::read_to_string(&p) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            return Ok(t);
        }
    }
    std::fs::create_dir_all(dir)?;
    let bytes: [u8; 24] = rand::random();
    let t: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(&p, &t)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_stable_and_private() {
        let d = tempfile::tempdir().unwrap();
        let a = load_token(d.path()).unwrap();
        assert_eq!(a.len(), 48);
        assert_eq!(load_token(d.path()).unwrap(), a);
    }

    fn req(headers: &[(&str, &str)]) -> Request {
        let mut b = Request::builder().uri("/");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(axum::body::Body::empty()).unwrap()
    }

    fn app(trust_loopback: bool) -> App {
        let d = tempfile::tempdir().unwrap();
        let spaces = Arc::new(crate::spaces::Spaces::new(Space::owner(d.path().into(), d.path().into()), d.path().join("f"), d.path().into(), vec![]));
        let hub = Hub::new(crate::hub::Config {
            claude: "claude".into(),
            spaces,
            idle: Duration::from_secs(60),
            model: None,
            data: d.path().into(),
            accounts: Arc::new(crate::accounts::Accounts::new("claude".into(), d.path().join("m"), d.path().into())),
        });
        App { hub, token: "t".into(), trust_loopback }
    }

    #[tokio::test]
    async fn proxied_loopback_is_not_local() {
        // 真的连一条，才查得到发起者
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let c = tokio::net::TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        let lo = c.local_addr().unwrap();
        let lan: SocketAddr = "192.168.1.2:9".parse().unwrap();
        let a = app(true);
        assert!(is_local(&a, &lo, &req(&[])));
        assert!(!is_local(&a, &"127.0.0.1:9".parse().unwrap(), &req(&[])), "查不到发起者的不算");
        assert!(!is_local(&a, &lan, &req(&[])));
        assert!(!is_local(&a, &lo, &req(&[("X-Forwarded-For", "1.2.3.4")])));
        assert!(!is_local(&a, &lo, &req(&[("Forwarded", "for=1.2.3.4")])));
        assert!(!is_local(&app(false), &lo, &req(&[])));
    }

    #[test]
    fn proc_net_tcp() {
        // 127.0.0.1:45678 → 127.0.0.1:8000，属主 60100；::ffff:127.0.0.1:5555，属主 0
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:B26E 0100007F:1F40 01 00000000:00000000 00:00000000 00000000 60100        0 1 1\n";
        let lo: SocketAddr = "127.0.0.1:45678".parse().unwrap();
        assert_eq!(find_uid(v4, &lo), Some(60100));
        assert_eq!(find_uid(v4, &"127.0.0.1:1".parse().unwrap()), None);
        let v6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0000000000000000FFFF00000100007F:15B3 0000000000000000FFFF00000100007F:1F40 01 00000000:00000000 00:00000000 00000000     0        0 1 1\n";
        assert_eq!(find_uid(v6, &"127.0.0.1:5555".parse().unwrap()), Some(0));
    }

    #[tokio::test]
    async fn real_loopback_owner() {
        // 自己连自己：属主是当前用户，算可信
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let c = tokio::net::TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        let peer = c.local_addr().unwrap();
        assert_eq!(socket_uid(&peer), Some(spaces::euid()));
        assert!(trusted_uid(&peer));
    }

    #[test]
    fn compares_tokens() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
    }
}
