//! 连到服务器上的 kite-relay：`kitecode login` 用账号密码换一个设备令牌（不存密码），存在 `<数据目录>/relay.json`；
//! kitecode 运行时发现有这个文件就主动连上服务器，浏览器经服务器发来的请求都在这一条 WebSocket 上，
//! 协议见 relay/src/tunnel.rs。断线自动重连；令牌被吊销（电脑在网页上被移除）就等重新登录。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use axum::body::{Body, Bytes};
use axum::response::IntoResponse;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tower::ServiceExt;

use crate::hub::Hub;

pub const DEFAULT_SERVER: &str = "https://bykite.app";
const MAX_MESSAGE: usize = 64 << 20;

#[derive(Serialize, Deserialize, Clone)]
pub struct Creds {
    pub server: String,
    pub token: String,
    pub id: String,
    pub computer: String,
    pub user: String,
}

fn file(data: &Path) -> PathBuf {
    data.join("relay.json")
}

pub fn load(data: &Path) -> Option<Creds> {
    serde_json::from_str(&std::fs::read_to_string(file(data)).ok()?).ok()
}

fn save(data: &Path, c: &Creds) -> Result<()> {
    std::fs::create_dir_all(data)?;
    let p = file(data);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(c)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

fn ask(label: &str, default: Option<&str>) -> Result<String> {
    match default {
        Some(d) => print!("{label}（回车用“{d}”）："),
        None => print!("{label}："),
    }
    std::io::stdout().flush()?;
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    let s = s.trim().to_string();
    match (s.is_empty(), default) {
        (true, Some(d)) => Ok(d.to_string()),
        (true, None) => bail!("{label}不能为空"),
        _ => Ok(s),
    }
}

/// 电脑名的默认值：主机名；Docker 容器的主机名是一串十六进制，没意义，就叫“我的电脑”
fn default_name() -> String {
    let h = std::fs::read_to_string("/etc/hostname").unwrap_or_default().trim().to_string();
    if h.is_empty() || (h.len() == 12 && h.chars().all(|c| c.is_ascii_hexdigit())) {
        "我的电脑".into()
    } else {
        h
    }
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?)
}

pub async fn login(data: &Path, server: &str, user: Option<String>, computer: Option<String>) -> Result<()> {
    let server = server.trim_end_matches('/').to_string();
    let old = load(data);
    println!("登录 {server}（账号用服务器上 kite-relay invite 生成的链接创建）");
    let user = match user {
        Some(u) => u,
        None => ask("用户名", old.as_ref().map(|c| c.user.as_str()))?,
    };
    let password = rpassword::prompt_password("密码：")?;
    let computer = match computer {
        Some(c) => c,
        None => ask("这台电脑叫什么", Some(&old.as_ref().map(|c| c.computer.clone()).unwrap_or_else(default_name)))?,
    };
    let r = client()?
        .post(format!("{server}/api/agent/login"))
        .json(&json!({ "name": user, "password": password, "computer": computer }))
        .send()
        .await
        .with_context(|| format!("连不上 {server}"))?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    if !status.is_success() {
        bail!("{}", v["error"].as_str().unwrap_or(status.as_str()));
    }
    let c = Creds {
        server: server.clone(),
        token: v["token"].as_str().context("服务器没给令牌")?.into(),
        id: v["id"].as_str().unwrap_or_default().into(),
        computer: v["computer"].as_str().unwrap_or(&computer).into(),
        user: v["user"].as_str().unwrap_or(&user).into(),
    };
    save(data, &c)?;
    println!("已登录 {}，这台电脑叫“{}”。", c.user, c.computer);
    println!("正在运行的 kitecode 几秒内会自动连上服务器（没在运行就启动它）。之后在浏览器打开 {server}，用同一个账号登录。");
    Ok(())
}

pub async fn logout(data: &Path) -> Result<()> {
    let Some(c) = load(data) else {
        println!("这台电脑没有登录");
        return Ok(());
    };
    let r = client()?.post(format!("{}/api/agent/logout", c.server)).bearer_auth(&c.token).send().await;
    std::fs::remove_file(file(data))?;
    match r {
        Ok(r) if r.status().is_success() || r.status() == reqwest::StatusCode::UNAUTHORIZED => println!("已退出，服务器上也移除了这台电脑"),
        _ => println!("本机已退出；没连上服务器，那边的记录可以在网页“选电脑”里移除"),
    }
    Ok(())
}

pub fn status(data: &Path) {
    match load(data) {
        Some(c) => println!("已登录 {}，服务器 {}，这台电脑叫“{}”", c.user, c.server, c.computer),
        None => println!("没有登录。运行 kitecode login 登录"),
    }
}

/// 后台一直跑：有登录信息就连服务器，断了重连
pub async fn run(hub: Arc<Hub>, router: Router, data: PathBuf) {
    let mut wait = 2u64;
    let mut said_none = false;
    loop {
        let Some(c) = load(&data) else {
            if !said_none {
                tracing::info!("没有登录服务器（kitecode login），只能本机访问");
                said_none = true;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        said_none = false;
        let started = Instant::now();
        match connect(&c, &hub, &router).await {
            Ok(false) => tracing::info!("和服务器的连接断开了"),
            Ok(true) => {
                tracing::warn!("服务器不认这台电脑的令牌（可能在网页上被移除了），请重新运行 kitecode login");
                // 等换了新令牌再连
                while load(&data).is_some_and(|n| n.token == c.token) {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                wait = 2;
                continue;
            }
            Err(e) => tracing::warn!("连服务器出错：{e:#}"),
        }
        if started.elapsed() > Duration::from_secs(60) {
            wait = 2;
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
        wait = (wait * 2).min(15);
    }
}

/// 连一次，直到断开。返回 true 表示令牌被拒
async fn connect(c: &Creds, hub: &Arc<Hub>, router: &Router) -> Result<bool> {
    let url = format!("{}/api/agent/ws", c.server).replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    let mut req = url.into_client_request()?;
    req.headers_mut().insert(axum::http::header::AUTHORIZATION, format!("Bearer {}", c.token).parse()?);
    // 告诉服务器：这个 agent 会按身份把共享的成员隔开（没这个头的旧版 agent，服务器不会把成员转过来）
    req.headers_mut().insert("x-kite-spaces", "1".parse()?);
    // 会收服务器转来的上传（二进制帧，见 http()）
    req.headers_mut().insert("x-kite-upload", "1".parse()?);
    let cfg = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    // 经代理连美国服务器，握手包偶尔会丢：不设超时的话，系统要重发两分多钟才放弃
    let host = req.uri().host().context("服务器地址里没有主机名")?.to_string();
    let port = req.uri().port_u16().unwrap_or(if req.uri().scheme_str() == Some("ws") { 80 } else { 443 });
    let proxy = crate::proxy::for_host(&host)?;
    let open = async {
        let tcp = match &proxy {
            Some(p) => crate::proxy::dial(p, &host, port).await.map_err(|e| WsError::Io(std::io::Error::other(format!("{e:#}"))))?,
            None => tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(WsError::Io)?,
        };
        let _ = tcp.set_nodelay(true);
        tokio_tungstenite::client_async_tls_with_config(req, tcp, Some(cfg), None).await
    };
    let via = proxy.as_ref().map(|p| format!("（经代理 {p}）")).unwrap_or_default();
    let ws = match tokio::time::timeout(Duration::from_secs(10), open).await {
        Err(_) => bail!("10 秒没连上{via}，重试"),
        Ok(Ok((ws, _))) => ws,
        Ok(Err(WsError::Http(r))) if r.status() == 401 => return Ok(true),
        Ok(Err(e)) => return Err(anyhow!("{e}{via}")),
    };
    tracing::info!("已连上 {}{via}（{} 的“{}”）", c.server, c.user, c.computer);
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::channel::<Message>(256);
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
    });
    // 浏览器的每条 /ws：编号 → 发给那个会话的队列
    let mut streams: HashMap<u64, mpsc::Sender<String>> = HashMap::new();
    let res = loop {
        // 服务器每 20 秒 ping 一次，45 秒没动静就当断了
        let m = match tokio::time::timeout(Duration::from_secs(45), stream.next()).await {
            Err(_) => break Err(anyhow!("服务器 45 秒没动静")),
            Ok(None) => break Ok(()),
            Ok(Some(Err(e))) => break Err(e.into()),
            Ok(Some(Ok(m))) => m,
        };
        match m {
            Message::Text(t) => {
                let Ok(f) = serde_json::from_str::<Value>(&t) else { continue };
                let id = f["id"].as_u64().unwrap_or(0);
                match f["k"].as_str().unwrap_or_default() {
                    "get" => {
                        tokio::spawn(http(router.clone(), id, f, Bytes::new(), tx.clone()));
                    }
                    "open" => {
                        let (in_tx, in_rx) = mpsc::channel(256);
                        let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
                        streams.insert(id, in_tx);
                        tokio::spawn(crate::server::session_core(hub.clone(), space_of(&f), in_rx, out_tx));
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            while let Some(s) = out_rx.recv().await {
                                if tx.send(Message::Text(json!({ "k": "msg", "id": id, "d": s }).to_string().into())).await.is_err() {
                                    return;
                                }
                            }
                            let _ = tx.send(Message::Text(json!({ "k": "close", "id": id }).to_string().into())).await;
                        });
                    }
                    "msg" => {
                        if let Some(s) = streams.get(&id) {
                            if s.send(f["d"].as_str().unwrap_or_default().to_string()).await.is_err() {
                                streams.remove(&id);
                            }
                        }
                    }
                    "close" => {
                        streams.remove(&id);
                    }
                    _ => {}
                }
            }
            // 带请求体的请求（上传）：4 字节大端长度 + 请求头 JSON `{"k":"put","id",…}` + 请求体
            Message::Binary(b) => match split_frame(&b) {
                Some((f, body)) => {
                    let id = f["id"].as_u64().unwrap_or(0);
                    tokio::spawn(http(router.clone(), id, f, body, tx.clone()));
                }
                None => tracing::warn!("服务器发来的二进制帧不对"),
            },
            Message::Ping(p) => {
                let _ = tx.send(Message::Pong(p)).await;
            }
            Message::Close(_) => break Ok(()),
            _ => {}
        }
    };
    writer.abort();
    res.map(|_| false)
}

/// 服务器说的身份 → 空间名：主人（或者没说身份的旧版服务器）是空字符串，共享的成员是他的用户名
fn space_of(f: &Value) -> String {
    match f["r"].as_str() {
        Some("member") => f["u"].as_str().unwrap_or("?").to_string(),
        _ => crate::spaces::OWNER.to_string(),
    }
}

fn split_frame(b: &[u8]) -> Option<(Value, Bytes)> {
    let n = u32::from_be_bytes(b.get(..4)?.try_into().ok()?) as usize;
    let head = serde_json::from_slice(b.get(4..4 + n)?).ok()?;
    Some((head, Bytes::copy_from_slice(&b[4 + n..])))
}

/// 服务器转来的一个请求（GET，或者带请求体的 PUT）：交给本机的路由处理（不经过令牌检查），响应打包成一个二进制帧送回
async fn http(router: Router, id: u64, f: Value, body: Bytes, tx: mpsc::Sender<Message>) {
    let method = if f["k"] == "put" { "PUT" } else { "GET" };
    let mut b = axum::http::Request::builder().method(method).uri(f["p"].as_str().unwrap_or("/")).extension(crate::server::Who(space_of(&f)));
    for kv in f["h"].as_array().into_iter().flatten() {
        if let (Some(k), Some(v)) = (kv[0].as_str(), kv[1].as_str()) {
            b = b.header(k, v);
        }
    }
    let resp = match b.body(Body::from(body)) {
        Ok(req) => router.oneshot(req).await.into_response(),
        Err(_) => axum::http::StatusCode::BAD_REQUEST.into_response(),
    };
    let (parts, body) = resp.into_parts();
    let body = axum::body::to_bytes(body, MAX_MESSAGE).await.unwrap_or_default();
    let headers: Vec<(String, String)> = parts.headers.iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string()))).collect();
    let _ = tx.send(Message::Binary(frame(id, parts.status.as_u16(), &headers, &body).into())).await;
}

fn frame(id: u64, status: u16, headers: &[(String, String)], body: &[u8]) -> Vec<u8> {
    let head = json!({ "id": id, "s": status, "h": headers }).to_string();
    let mut buf = Vec::with_capacity(4 + head.len() + body.len());
    buf.extend_from_slice(&(head.len() as u32).to_be_bytes());
    buf.extend_from_slice(head.as_bytes());
    buf.extend_from_slice(body);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creds_roundtrip_private() {
        let d = tempfile::tempdir().unwrap();
        assert!(load(d.path()).is_none());
        let c = Creds { server: "https://x".into(), token: "t".into(), id: "i".into(), computer: "电脑".into(), user: "me".into() };
        save(d.path(), &c).unwrap();
        assert_eq!(load(d.path()).unwrap().computer, "电脑");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(file(d.path())).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn roles() {
        assert_eq!(space_of(&json!({ "k": "open", "id": 1 })), "");
        assert_eq!(space_of(&json!({ "u": "me", "r": "owner" })), "");
        assert_eq!(space_of(&json!({ "u": "amy", "r": "member" })), "amy");
        // 成员没带名字：给个不合法的名字，准备空间时会被拒
        assert!(crate::spaces::check_name(&space_of(&json!({ "r": "member" }))).is_err());
    }

    #[test]
    fn frame_layout() {
        let f = frame(3, 200, &[("a".into(), "b".into())], b"xy");
        let n = u32::from_be_bytes([f[0], f[1], f[2], f[3]]) as usize;
        let head: Value = serde_json::from_slice(&f[4..4 + n]).unwrap();
        assert_eq!(head["id"], 3);
        assert_eq!(head["h"][0][1], "b");
        assert_eq!(&f[4 + n..], b"xy");
    }
}
