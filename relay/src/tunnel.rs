//! 电脑连进来的那条 WebSocket（`/api/agent/ws`），浏览器的请求都在它上面复用。
//!
//! 中转 → 电脑（文本帧，JSON）：
//! - `{"k":"get","id":1,"p":"/assets/x.js","h":[["if-none-match","…"]],"u":"amy","r":"member"}`：一个 GET 请求
//! - `{"k":"open","id":2,"u":"amy","r":"member"}`：浏览器开了一条 `/ws`
//!
//! `u` 是浏览器登录的账号，`r` 是它对这台电脑的身份（`owner` 主人 / `member` 主人共享给的成员）。
//! 电脑连进来时带 `x-kite-spaces: 1` 表示它会按身份把成员隔开；没带的（旧版）只转主人的请求。
//! - 二进制帧：4 字节大端长度 + 请求头 JSON `{"k":"put","id":3,"p":"/up?…","u":…,"r":…}` + 请求体：上传文件的一块（电脑连进来时带了 `x-kite-upload: 1` 才发）
//! - `{"k":"msg","id":2,"d":"…"}`：浏览器在那条 `/ws` 上发来的一条消息（原文）
//! - `{"k":"close","id":2}`：浏览器断开
//!
//! 电脑 → 中转：
//! - 二进制帧：4 字节大端长度 + 响应头 JSON `{"id":1,"s":200,"h":[[k,v]…]}` + 响应体
//! - `{"k":"msg","id":2,"d":"…"}` / `{"k":"close","id":2}`：发给浏览器的消息 / 电脑那边关掉了这条 `/ws`

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

/// 一条消息最大多少（浏览器发图片，单条可能几十 MB）
pub const MAX_MESSAGE: usize = 64 << 20;

pub struct Head {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

pub struct Agent {
    tx: mpsc::Sender<Message>,
    next: AtomicU64,
    http: Mutex<HashMap<u64, oneshot::Sender<(Head, Bytes)>>>,
    /// 浏览器的每条 `/ws`：编号 → (账号, 发给浏览器的队列)
    ws: Mutex<HashMap<u64, (String, mpsc::Sender<String>)>>,
    /// 电脑声明了会按身份隔开成员
    pub spaces: bool,
    /// 电脑声明了能收上传的文件
    pub upload: bool,
}

/// 上传的一块最大多少（网页每块 8MB）
pub const MAX_UPLOAD_CHUNK: usize = 16 << 20;

/// 发请求的是谁
#[derive(Clone, Debug)]
pub struct Who {
    pub user: String,
    pub role: crate::db::Role,
}

#[derive(Default)]
pub struct Agents {
    map: Mutex<HashMap<String, Arc<Agent>>>,
}

impl Agents {
    pub fn get(&self, computer: &str) -> Option<Arc<Agent>> {
        self.map.lock().unwrap().get(computer).cloned()
    }

    pub fn online(&self, computer: &str) -> bool {
        self.map.lock().unwrap().contains_key(computer)
    }

    /// 踢掉一台电脑（被移除了）
    pub fn kick(&self, computer: &str) {
        if let Some(a) = self.map.lock().unwrap().remove(computer) {
            let _ = a.tx.try_send(Message::Close(None));
        }
    }

    /// 某个账号不能再用这台电脑了（被取消共享）：断开他开着的连接
    pub fn drop_user(&self, computer: &str, user: &str) {
        if let Some(a) = self.get(computer) {
            let ids: Vec<u64> = a.ws.lock().unwrap().iter().filter(|(_, (u, _))| u == user).map(|(id, _)| *id).collect();
            for id in ids {
                a.ws.lock().unwrap().remove(&id);
                let _ = a.tx.try_send(Message::Text(json!({ "k": "close", "id": id }).to_string().into()));
            }
        }
    }

    /// 电脑连上来了：一直跑到断开。同一台电脑再连一次，旧的那条被顶掉
    pub async fn serve(self: Arc<Self>, computer: String, socket: WebSocket, spaces: bool, upload: bool) {
        let (mut sink, mut stream) = socket.split();
        let (tx, mut rx) = mpsc::channel::<Message>(256);
        let agent = Arc::new(Agent { tx, next: AtomicU64::new(1), http: Mutex::default(), ws: Mutex::default(), spaces, upload });
        if let Some(old) = self.map.lock().unwrap().insert(computer.clone(), agent.clone()) {
            let _ = old.tx.try_send(Message::Close(None));
        }
        tracing::info!("电脑 {computer} 连上了");
        let writer = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let close = matches!(m, Message::Close(_));
                if sink.send(m).await.is_err() || close {
                    break;
                }
            }
        });
        let mut ping = tokio::time::interval(Duration::from_secs(20));
        let mut last = tokio::time::Instant::now();
        loop {
            tokio::select! {
                m = stream.next() => match m {
                    Some(Ok(m)) => {
                        last = tokio::time::Instant::now();
                        if let Err(e) = agent.dispatch(m) {
                            tracing::warn!("电脑 {computer} 发来的消息不对：{e:#}");
                        }
                    }
                    _ => break,
                },
                _ = ping.tick() => {
                    // 45 秒没任何动静（连 pong 都没有）就当断了
                    if last.elapsed() > Duration::from_secs(45) || agent.tx.send(Message::Ping(Bytes::new())).await.is_err() {
                        break;
                    }
                }
            }
        }
        writer.abort();
        {
            let mut map = self.map.lock().unwrap();
            if map.get(&computer).is_some_and(|a| Arc::ptr_eq(a, &agent)) {
                map.remove(&computer);
            }
        }
        // 等着的请求和浏览器连接都随之结束
        agent.http.lock().unwrap().clear();
        agent.ws.lock().unwrap().clear();
        tracing::info!("电脑 {computer} 断开了");
    }
}

#[derive(Deserialize)]
struct Frame {
    k: String,
    id: u64,
    #[serde(default)]
    d: Option<String>,
}

#[derive(Deserialize)]
struct RespHead {
    id: u64,
    s: u16,
    #[serde(default)]
    h: Vec<(String, String)>,
}

impl Agent {
    fn dispatch(&self, m: Message) -> Result<()> {
        match m {
            Message::Binary(b) => {
                let (head, body) = split_response(&b)?;
                if let Some(w) = self.http.lock().unwrap().remove(&head.id) {
                    let _ = w.send((Head { status: head.s, headers: head.h }, body));
                }
            }
            Message::Text(t) => {
                let f: Frame = serde_json::from_str(&t)?;
                match f.k.as_str() {
                    "msg" => {
                        let tx = self.ws.lock().unwrap().get(&f.id).map(|(_, tx)| tx.clone());
                        // 浏览器那边太慢、队列满了：断开它，网页重连时会拿完整快照
                        if let Some(tx) = tx {
                            if tx.try_send(f.d.unwrap_or_default()).is_err() {
                                self.ws.lock().unwrap().remove(&f.id);
                            }
                        }
                    }
                    "close" => {
                        self.ws.lock().unwrap().remove(&f.id);
                    }
                    other => bail!("不认识的帧 {other}"),
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// 转发一个 GET，30 秒没回就算失败
    pub async fn get(&self, who: &Who, path: &str, headers: Vec<(String, String)>) -> Result<(Head, Bytes)> {
        let id = self.id();
        let (tx, rx) = oneshot::channel();
        self.http.lock().unwrap().insert(id, tx);
        let f = json!({ "k": "get", "id": id, "p": path, "h": headers, "u": who.user, "r": who.role.as_str() }).to_string();
        if self.tx.send(Message::Text(f.into())).await.is_err() {
            self.http.lock().unwrap().remove(&id);
            bail!("电脑断开了");
        }
        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(r)) => Ok(r),
            Ok(Err(_)) => bail!("电脑断开了"),
            Err(_) => {
                self.http.lock().unwrap().remove(&id);
                bail!("电脑没有回应")
            }
        }
    }

    /// 转发一块上传（带请求体）。电脑收齐最后一块时要解压，可能慢一些：等 3 分钟
    pub async fn put(&self, who: &Who, path: &str, body: Bytes) -> Result<(Head, Bytes)> {
        let id = self.id();
        let (tx, rx) = oneshot::channel();
        self.http.lock().unwrap().insert(id, tx);
        let head = json!({ "k": "put", "id": id, "p": path, "u": who.user, "r": who.role.as_str() }).to_string();
        let mut buf = Vec::with_capacity(4 + head.len() + body.len());
        buf.extend_from_slice(&(head.len() as u32).to_be_bytes());
        buf.extend_from_slice(head.as_bytes());
        buf.extend_from_slice(&body);
        if self.tx.send(Message::Binary(buf.into())).await.is_err() {
            self.http.lock().unwrap().remove(&id);
            bail!("电脑断开了");
        }
        match tokio::time::timeout(Duration::from_secs(180), rx).await {
            Ok(Ok(r)) => Ok(r),
            Ok(Err(_)) => bail!("电脑断开了"),
            Err(_) => {
                self.http.lock().unwrap().remove(&id);
                bail!("电脑没有回应")
            }
        }
    }

    /// 浏览器开了一条 `/ws`：返回编号和“电脑发给浏览器”的消息队列
    pub async fn open(&self, who: &Who) -> Result<(u64, mpsc::Receiver<String>)> {
        let id = self.id();
        let (tx, rx) = mpsc::channel(512);
        self.ws.lock().unwrap().insert(id, (who.user.clone(), tx));
        self.send(json!({ "k": "open", "id": id, "u": who.user, "r": who.role.as_str() })).await?;
        Ok((id, rx))
    }

    pub async fn send_msg(&self, id: u64, text: String) -> Result<()> {
        self.send(json!({ "k": "msg", "id": id, "d": text })).await
    }

    pub async fn close(&self, id: u64) {
        if self.ws.lock().unwrap().remove(&id).is_some() {
            let _ = self.send(json!({ "k": "close", "id": id })).await;
        }
    }

    async fn send(&self, v: serde_json::Value) -> Result<()> {
        self.tx.send(Message::Text(v.to_string().into())).await.ok().context("电脑断开了")
    }
}

fn split_response(b: &Bytes) -> Result<(RespHead, Bytes)> {
    if b.len() < 4 {
        bail!("响应太短");
    }
    let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    if b.len() < 4 + n {
        bail!("响应头不完整");
    }
    let head: RespHead = serde_json::from_slice(&b[4..4 + n])?;
    Ok((head, b.slice(4 + n..)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_binary_response() {
        let head = br#"{"id":7,"s":200,"h":[["content-type","text/plain"]]}"#;
        let mut v = (head.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(head);
        v.extend_from_slice(b"hello");
        let (h, body) = split_response(&Bytes::from(v)).unwrap();
        assert_eq!((h.id, h.s), (7, 200));
        assert_eq!(h.h[0].1, "text/plain");
        assert_eq!(&body[..], b"hello");
        assert!(split_response(&Bytes::from_static(b"\0\0\0\x09{}")).is_err());
    }
}
