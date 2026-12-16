//! 经代理连服务器。很多电脑（公司网络、国内机器）只能经代理上外网：`kitecode login` 用的 HTTP 库会自己读代理设置，
//! 但常驻连接用的 WebSocket 库不会，所以这里自己做：认 `HTTPS_PROXY` / `https_proxy` / `ALL_PROXY` / `all_proxy`
//! （`http://`、`socks5://`、`socks5h://`，可带 `用户名:密码@`），`NO_PROXY` / `no_proxy` 里的主机直连。
//! 连上代理以后：HTTP 代理发 `CONNECT`，SOCKS5 代理按 RFC 1928 握手，之后就是一条通到服务器的 TCP 连接。

use anyhow::{bail, Context, Result};
use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Http,
    Socks5,
}

#[derive(Debug, Clone)]
pub struct Proxy {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub auth: Option<(String, String)>,
}

impl std::fmt::Display for Proxy {
    /// 日志里显示用：不带密码
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let k = if self.kind == Kind::Http { "http" } else { "socks5" };
        write!(f, "{k}://{}:{}", self.host, self.port)
    }
}

fn env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| std::env::var(n).ok()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

pub fn parse(s: &str) -> Result<Proxy> {
    // 没写协议的按 http 算（curl 也是这样）
    let s = if s.contains("://") { s.to_string() } else { format!("http://{s}") };
    let u = url::Url::parse(&s).with_context(|| format!("代理地址不对：{s}"))?;
    let kind = match u.scheme() {
        "http" | "https" => Kind::Http,
        "socks5" | "socks5h" | "socks" => Kind::Socks5,
        other => bail!("不支持这种代理：{other}（只支持 http 和 socks5）"),
    };
    let host = u.host_str().context("代理地址里没有主机")?.trim_matches(|c| c == '[' || c == ']').to_string();
    let port = u.port().unwrap_or(if kind == Kind::Http { 8080 } else { 1080 });
    let dec = |x: &str| pct_decode(x);
    let auth = (!u.username().is_empty()).then(|| (dec(u.username()), dec(u.password().unwrap_or_default())));
    Ok(Proxy { kind, host, port, auth })
}

/// 用户名密码里的 %XX
fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `NO_PROXY` 里有没有这个主机：`*` 表示全部；`example.com` 和 `.example.com` 都匹配它自己和子域名
fn bypass(host: &str, no_proxy: &str) -> bool {
    let host = host.to_ascii_lowercase();
    no_proxy.split(',').map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()).any(|e| {
        if e == "*" {
            return true;
        }
        let e = e.split(':').next().unwrap_or_default().trim_start_matches('.').to_string();
        host == e || host.ends_with(&format!(".{e}"))
    })
}

/// 连这个主机（https）该用哪个代理；没设置或在 NO_PROXY 里就是 None
pub fn for_host(host: &str) -> Result<Option<Proxy>> {
    let Some(p) = env(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]) else { return Ok(None) };
    if env(&["NO_PROXY", "no_proxy"]).is_some_and(|n| bypass(host, &n)) {
        return Ok(None);
    }
    parse(&p).map(Some)
}

/// 经代理开一条到 host:port 的 TCP 连接
pub async fn dial(p: &Proxy, host: &str, port: u16) -> Result<TcpStream> {
    let mut s = TcpStream::connect((p.host.as_str(), p.port)).await.with_context(|| format!("连不上代理 {p}"))?;
    s.set_nodelay(true)?;
    match p.kind {
        Kind::Http => http_connect(&mut s, p, host, port).await?,
        Kind::Socks5 => socks5_connect(&mut s, p, host, port).await?,
    }
    Ok(s)
}

async fn http_connect(s: &mut TcpStream, p: &Proxy, host: &str, port: u16) -> Result<()> {
    let mut req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some((u, pw)) = &p.auth {
        let b = base64::engine::general_purpose::STANDARD.encode(format!("{u}:{pw}"));
        req.push_str(&format!("Proxy-Authorization: Basic {b}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await?;
    // 一个字节一个字节读到空行为止，不多读（后面就是 TLS 了）
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 || s.read(&mut b).await? == 0 {
            bail!("代理 {p} 回应不对");
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head);
    let line = line.lines().next().unwrap_or_default();
    match line.split_whitespace().nth(1) {
        Some("200") => Ok(()),
        Some("407") => bail!("代理 {p} 要用户名密码（或者给的不对）"),
        _ => bail!("代理 {p} 拒绝了：{line}"),
    }
}

async fn socks5_connect(s: &mut TcpStream, p: &Proxy, host: &str, port: u16) -> Result<()> {
    // 打招呼：支持“不用认证”，有用户名密码的话也支持“用户名密码”
    let methods: &[u8] = if p.auth.is_some() { &[0, 2] } else { &[0] };
    let mut hello = vec![5, methods.len() as u8];
    hello.extend_from_slice(methods);
    s.write_all(&hello).await?;
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await?;
    match (r[0], r[1], &p.auth) {
        (5, 0, _) => {}
        (5, 2, Some((u, pw))) => {
            let mut a = vec![1, u.len() as u8];
            a.extend_from_slice(u.as_bytes());
            a.push(pw.len() as u8);
            a.extend_from_slice(pw.as_bytes());
            s.write_all(&a).await?;
            s.read_exact(&mut r).await?;
            if r[1] != 0 {
                bail!("代理 {p} 的用户名密码不对");
            }
        }
        (5, 0xff, _) => bail!("代理 {p} 要认证，可代理地址里没给用户名密码"),
        _ => bail!("代理 {p} 不是 SOCKS5"),
    }
    // 让代理去解析域名（socks5h 的做法，国内 DNS 可能被污染）
    if host.len() > 255 {
        bail!("主机名太长");
    }
    let mut c = vec![5, 1, 0, 3, host.len() as u8];
    c.extend_from_slice(host.as_bytes());
    c.extend_from_slice(&port.to_be_bytes());
    s.write_all(&c).await?;
    let mut h = [0u8; 4];
    s.read_exact(&mut h).await?;
    if h[1] != 0 {
        bail!("代理 {p} 连不上服务器（SOCKS5 错误码 {}）", h[1]);
    }
    // 读掉代理回的绑定地址
    let skip = match h[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut n = [0u8; 1];
            s.read_exact(&mut n).await?;
            n[0] as usize
        }
        _ => bail!("代理 {p} 回应不对"),
    } + 2;
    let mut rest = vec![0u8; skip];
    s.read_exact(&mut rest).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn parses_proxy_urls() {
        let p = parse("http://127.0.0.1:7890").unwrap();
        assert_eq!((p.kind, p.host.as_str(), p.port, p.auth.is_none()), (Kind::Http, "127.0.0.1", 7890, true));
        let p = parse("socks5h://u%40x:p%3Aw@proxy.lan:1080/").unwrap();
        assert_eq!((p.kind, p.port), (Kind::Socks5, 1080));
        assert_eq!(p.auth, Some(("u@x".into(), "p:w".into())));
        assert_eq!(p.to_string(), "socks5://proxy.lan:1080", "日志里不带密码");
        assert_eq!(parse("10.0.0.1:3128").unwrap().kind, Kind::Http);
        assert!(parse("ftp://x:1").is_err());
    }

    #[test]
    fn no_proxy_matching() {
        assert!(bypass("bykite.app", "localhost, bykite.app"));
        assert!(bypass("a.bykite.app", ".bykite.app"));
        assert!(bypass("bykite.app", "*"));
        assert!(!bypass("bykite.app", "kite.app,example.com"));
        assert!(!bypass("notbykite.app", "bykite.app"));
    }

    /// 起一个假的 HTTP 代理：收到 CONNECT 回 200，然后原样回显
    #[tokio::test]
    async fn http_connect_tunnel() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 1024];
            let n = c.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.starts_with("CONNECT bykite.app:443 HTTP/1.1\r\n"));
            assert!(req.contains("Proxy-Authorization: Basic dTpw\r\n"));
            c.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
            let n = c.read(&mut buf).await.unwrap();
            c.write_all(&buf[..n]).await.unwrap();
        });
        let p = parse(&format!("http://u:p@127.0.0.1:{port}")).unwrap();
        let mut s = dial(&p, "bykite.app", 443).await.unwrap();
        s.write_all(b"hi").await.unwrap();
        let mut b = [0u8; 2];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"hi");
    }

    /// 起一个假的 SOCKS5 代理（用户名密码认证）
    #[tokio::test]
    async fn socks5_tunnel() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut b = [0u8; 4];
            c.read_exact(&mut b).await.unwrap();
            assert_eq!(b, [5, 2, 0, 2]);
            c.write_all(&[5, 2]).await.unwrap();
            let mut a = [0u8; 5];
            c.read_exact(&mut a).await.unwrap();
            assert_eq!(a, [1, 1, b'u', 1, b'p']);
            c.write_all(&[1, 0]).await.unwrap();
            let mut h = [0u8; 5];
            c.read_exact(&mut h).await.unwrap();
            assert_eq!(&h[..4], &[5, 1, 0, 3]);
            let mut host = vec![0u8; h[4] as usize + 2];
            c.read_exact(&mut host).await.unwrap();
            assert_eq!(&host[..10], b"bykite.app");
            assert_eq!(&host[10..], &443u16.to_be_bytes());
            c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            c.write_all(b"ok").await.unwrap();
        });
        let p = parse(&format!("socks5://u:p@127.0.0.1:{port}")).unwrap();
        let mut s = dial(&p, "bykite.app", 443).await.unwrap();
        let mut b = [0u8; 2];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ok");
    }
}
