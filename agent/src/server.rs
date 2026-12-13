//! 网页入口：静态页面 + 一条 WebSocket（`/ws`）。
//!
//! 访问控制：从这台机器自己（回环地址）直接来的请求放行；其他来源（比如 Docker 宿主机经端口映射进来的浏览器）
//! 要带一次启动时打印的访问链接 `?k=…`，之后靠 HttpOnly Cookie。
//!
//! 经反向代理 / ssh 隧道从外网进来的请求在这里看也是回环地址，所以：带了代理头（`X-Forwarded-For` 等）的请求
//! 不算本机；`--public-listen` 开的那个端口（给隧道用）一律要令牌。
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
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};
use tower_http::services::{ServeDir, ServeFile};

use crate::hub::{Hub, Prefs};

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
    app.trust_loopback && peer.ip().is_loopback() && !PROXY_HEADERS.iter().any(|h| req.headers().contains_key(*h))
}

fn via_https(req: &Request) -> bool {
    req.headers().get("x-forwarded-proto").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"))
}

pub fn router(app: App, web: &Path) -> Router {
    let files = ServeDir::new(web).not_found_service(ServeFile::new(web.join("index.html")));
    Router::new()
        .route("/ws", get(ws))
        .route("/img/{epoch}/{sid}/{seq}/{n}", get(img))
        .fallback_service(files)
        .layer(middleware::from_fn(cache_headers))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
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
    (StatusCode::UNAUTHORIZED, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "请用 kite-agent 启动时打印的链接打开（带 ?k=…）").into_response()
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
async fn img(State(app): State<App>, axum::extract::Path((epoch, sid, seq, n)): axum::extract::Path<(u64, String, usize, usize)>) -> Response {
    if epoch != crate::slim::epoch() {
        return StatusCode::NOT_FOUND.into_response();
    }
    match app.hub.image(&sid, seq, n) {
        Some((kind, bytes)) => ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "private, max-age=31536000, immutable".to_string())], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn ws(State(app): State<App>, up: WebSocketUpgrade) -> Response {
    up.max_message_size(32 << 20).on_upgrade(move |s| session(app.hub, s))
}

async fn session(hub: Arc<Hub>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let mut events = hub.subscribe();
    let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    if sink.send(text(hub.snapshot().to_string())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            ev = events.recv() => {
                let s = match ev {
                    Ok(s) => s.to_string(),
                    // 网页跟不上：发一份完整快照让它重新对齐
                    Err(broadcast::error::RecvError::Lagged(_)) => json!({ "t": "resync" }).to_string(),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if sink.send(text(s)).await.is_err() { break; }
            }
            out = out_rx.recv() => {
                let Some(s) = out else { break };
                if sink.send(text(s)).await.is_err() { break; }
            }
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(t))) => {
                    let Ok(cmd) = serde_json::from_str::<Value>(&t) else { continue };
                    let hub = hub.clone();
                    let out = out_tx.clone();
                    tokio::spawn(async move {
                        let reply = handle(&hub, &cmd).await.unwrap_or_else(|e| json!({ "t": "error", "op": cmd["op"], "nonce": cmd["nonce"], "msg": e.to_string() }));
                        if !reply.is_null() { let _ = out.send(reply.to_string()).await; }
                    });
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
            _ = ping.tick() => {
                if sink.send(Message::Ping(Vec::new().into())).await.is_err() { break; }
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

async fn handle(hub: &Arc<Hub>, cmd: &Value) -> Result<Value> {
    let sid = str_of(cmd, "sid");
    Ok(match cmd["op"].as_str().unwrap_or_default() {
        "snapshot" => hub.snapshot(),
        "open" => hub.open(&sid, cmd["since"].as_u64(), cmd["epoch"].as_u64())?,
        "older" => hub.older(&sid, cmd["before"].as_u64().unwrap_or(0), cmd["epoch"].as_u64().unwrap_or(0))?,
        "send" => {
            let images = cmd["images"].as_array().cloned().unwrap_or_default();
            let id = hub
                .send(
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
            hub.configure(&sid, Prefs::from_cmd(cmd)).await?;
            Value::Null
        }
        "rename" => {
            hub.rename(&sid, &str_of(cmd, "title"))?;
            Value::Null
        }
        "limit" => {
            hub.set_limit_auto(&sid, cmd["auto"].as_bool().unwrap_or(false), cmd["dismiss"].as_bool().unwrap_or(false))?;
            Value::Null
        }
        "stop" => {
            hub.stop(&sid)?;
            Value::Null
        }
        "interrupt" => {
            hub.interrupt(&sid).await?;
            Value::Null
        }
        "context" => json!({ "t": "context", "sid": sid, "data": hub.context(&sid).await? }),
        "usage" => json!({ "t": "usage", "data": hub.usage.get(cmd["force"].as_bool().unwrap_or(false)).await? }),
        "dirs" => hub.dirs(),
        "mkdir" => {
            let mut v = hub.mkdir(&str_of(cmd, "name"))?;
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
        let hub = Hub::new(crate::hub::Config {
            claude: "claude".into(),
            root: d.path().into(),
            projects: d.path().into(),
            idle: Duration::from_secs(60),
            model: None,
            data: d.path().into(),
        });
        App { hub, token: "t".into(), trust_loopback }
    }

    #[tokio::test]
    async fn proxied_loopback_is_not_local() {
        let lo: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let lan: SocketAddr = "192.168.1.2:9".parse().unwrap();
        let a = app(true);
        assert!(is_local(&a, &lo, &req(&[])));
        assert!(!is_local(&a, &lan, &req(&[])));
        assert!(!is_local(&a, &lo, &req(&[("X-Forwarded-For", "1.2.3.4")])));
        assert!(!is_local(&a, &lo, &req(&[("Forwarded", "for=1.2.3.4")])));
        assert!(!is_local(&app(false), &lo, &req(&[])));
    }

    #[test]
    fn compares_tokens() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
    }
}
