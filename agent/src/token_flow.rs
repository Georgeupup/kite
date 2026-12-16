//! 在手机上给共享的朋友生成 Claude 令牌：Kite 在后台跑 `claude setup-token`，把授权链接转给网页，
//! 把网页贴回来的授权码交给它，从它的输出里取出令牌，直接存进 `<数据目录>/friend-token`（见 spaces.rs）。
//!
//! `claude setup-token` 没有终端就什么都不输出，所以用 `script` 给它一个伪终端，再把终端设得很宽，
//! 免得长长的令牌被折行。授权链接从终端超链接（OSC 8）里取，取不到再从去掉控制字符的文字里找。
//!
//! 令牌只在这里经过一下：不写日志、不发给网页、出错信息里也不会带上它。授权码单独拿到没用（PKCE 的另一半在这个进程里）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::watch;

/// 开始以后多久没完成就作废
const TTL: Duration = Duration::from_secs(15 * 60);

struct Run {
    stdin: ChildStdin,
    out: Arc<Mutex<String>>,
    exited: watch::Receiver<bool>,
    kill: Option<tokio::sync::oneshot::Sender<()>>,
    started: Instant,
}

impl Drop for Run {
    fn drop(&mut self) {
        if let Some(k) = self.kill.take() {
            let _ = k.send(());
        }
    }
}

pub struct TokenFlow {
    claude: PathBuf,
    run: tokio::sync::Mutex<Option<Run>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 单引号包起来给 shell 用
fn quote(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', r"'\''"))
}

/// 去掉终端控制序列：OSC（`ESC ] … BEL` 或 `ESC ] … ESC \`）、CSI（`ESC [ … 字母`）和其他 `ESC x`
pub fn strip(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            if c != '\r' && (!c.is_control() || c == '\n') {
                out.push(c);
            }
            continue;
        }
        match it.next() {
            Some(']') => {
                while let Some(x) = it.next() {
                    if x == '\x07' || (x == '\x1b' && it.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            Some('[') => {
                for x in it.by_ref() {
                    if ('@'..='~').contains(&x) {
                        break;
                    }
                }
            }
            // 选字符集：`ESC ( B` 这类，后面还跟一个字符
            Some('(' | ')' | '*' | '+') => {
                it.next();
            }
            _ => {}
        }
    }
    out
}

/// 授权链接：先找终端超链接（`ESC ] 8 ; 参数 ; 链接 BEL`）的目标，再在文字里找
pub fn find_url(raw: &str) -> Option<String> {
    let osc = raw.split("\x1b]8;").skip(1).find_map(|t| {
        let end = t.find(['\x07', '\x1b'])?;
        let (_, u) = t[..end].split_once(';')?;
        u.starts_with("https://").then(|| u.to_string())
    });
    osc.or_else(|| strip(raw).split_whitespace().find(|w| w.starts_with("https://") && w.contains("oauth")).map(String::from))
        .filter(|u| u.contains("oauth"))
}

/// 把文字里像令牌的部分打码
pub fn redact(s: &str) -> String {
    s.split(' ').map(|w| if w.contains("sk-ant-") { "[令牌已隐藏]" } else { w }).collect::<Vec<_>>().join(" ")
}

/// 输出里的长期令牌（`sk-ant-oat…`）
pub fn find_token(raw: &str) -> Option<String> {
    let text = strip(raw);
    let i = text.find("sk-ant-oat")?;
    let t: String = text[i..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    (t.len() >= 60).then_some(t)
}

impl TokenFlow {
    pub fn new(claude: PathBuf) -> Self {
        Self { claude, run: tokio::sync::Mutex::default() }
    }

    /// 开始：起 `claude setup-token`，返回授权链接
    pub async fn start(&self) -> Result<String> {
        self.cancel().await;
        let cmd = format!("stty cols 2000 rows 50 2>/dev/null; exec {} setup-token", quote(&self.claude));
        let mut child = Command::new("script")
            .args(["-qfec", &cmd, "/dev/null"])
            // 不让它去开浏览器（这台电脑上开了你也看不到）
            .env("BROWSER", "/bin/false")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            // 自己一个进程组：结束时连 script 带它起的 claude 一起杀掉（只杀 script 的话 claude 会留下来）
            .process_group(0)
            .spawn()
            .context("启动 script 失败（要装 util-linux）")?;
        let pgid = child.id();
        let stdin = child.stdin.take().context("拿不到 stdin")?;
        let out = Arc::new(Mutex::new(String::new()));
        for r in [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as _)]
            .into_iter()
            .flatten()
        {
            let out = out.clone();
            tokio::spawn(async move {
                let mut r = r;
                let mut buf = [0u8; 4096];
                while let Ok(n) = r.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    lock(&out).push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            });
        }
        let (tx, exited) = watch::channel(false);
        let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let killed = tokio::select! {
                _ = child.wait() => false,
                _ = kill_rx => true,
                _ = tokio::time::sleep(TTL) => true,
            };
            if killed {
                if let Some(g) = pgid {
                    let _ = Command::new("kill").args(["-KILL", "--", &format!("-{g}")]).status().await;
                }
                let _ = child.kill().await;
            }
            let _ = tx.send(true);
        });
        let mut run = Run { stdin, out: out.clone(), exited, kill: Some(kill_tx), started: Instant::now() };
        let deadline = Instant::now() + Duration::from_secs(20);
        let url = loop {
            if let Some(u) = find_url(&lock(&out)) {
                break u;
            }
            if *run.exited.borrow() || Instant::now() > deadline {
                let text = strip(&lock(&out)).trim().to_string();
                drop(run);
                bail!("没拿到授权链接{}", if text.is_empty() { String::new() } else { format!("：{}", crate::history::clip(&text, 200)) });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        lock(&out).clear(); // 之后只看贴了授权码以后的输出
        run.started = Instant::now();
        *self.run.lock().await = Some(run);
        Ok(url)
    }

    /// 把授权码交给它，等它打印出令牌。码不对时它多半会接着等，可以再贴一次
    pub async fn code(&self, code: &str) -> Result<String> {
        let code = code.trim();
        if code.is_empty() {
            bail!("先把授权码贴进来");
        }
        let (out, mut exited) = {
            let mut g = self.run.lock().await;
            let r = g.as_mut().ok_or_else(|| anyhow!("已经结束了，重新点一次“生成”"))?;
            if *r.exited.borrow() || r.started.elapsed() > TTL {
                *g = None;
                bail!("已经超时了，重新点一次“生成”");
            }
            lock(&r.out).clear();
            // 码和回车分两次发：一起发的话，长的码会被当成一次粘贴，回车算在粘贴里，不会提交（2.1.346 实测）
            r.stdin.write_all(code.as_bytes()).await?;
            r.stdin.flush().await?;
            tokio::time::sleep(Duration::from_millis(500)).await;
            // 终端里回车是 \r
            r.stdin.write_all(b"\r").await?;
            r.stdin.flush().await?;
            (r.out.clone(), r.exited.clone())
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut quiet: Option<(usize, Instant)> = None;
        loop {
            let token = find_token(&lock(&out));
            if let Some(t) = token {
                *self.run.lock().await = None; // 拿到了，结束它
                return Ok(t);
            }
            let done = *exited.borrow_and_update();
            // 终端会把贴进去的码回显一遍，那不算它的回应
            let raw = lock(&out).clone();
            // 输入框里贴进去的码会显示成 `Y*****Dk0`，也不算
            let said = strip(&raw).lines().map(str::trim).filter(|l| !l.is_empty() && !l.contains(code) && !l.contains("*****")).collect::<Vec<_>>().join(" ");
            // 说了话、却 4 秒都没再变也没给令牌：多半是码不对，它在等下一次
            let stuck = match &quiet {
                Some((l, at)) if *l == said.len() => !said.is_empty() && at.elapsed() > Duration::from_secs(4),
                _ => {
                    quiet = Some((said.len(), Instant::now()));
                    false
                }
            };
            if done || stuck || Instant::now() > deadline {
                // 万一令牌打出来了却没认出：报错里也不带它
                let text = redact(&said);
                if done {
                    *self.run.lock().await = None;
                }
                bail!("{}", if text.is_empty() { "claude 没有回应，再试一次".to_string() } else { crate::history::clip(&text, 200) });
            }
            let _ = tokio::time::timeout(Duration::from_millis(200), exited.changed()).await;
        }
    }

    pub async fn cancel(&self) {
        *self.run.lock().await = None;
    }

    #[cfg(test)]
    pub async fn running(&self) -> bool {
        self.run.lock().await.as_ref().is_some_and(|r| !*r.exited.borrow() && r.started.elapsed() < TTL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "sk-ant-oat01-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789";

    #[test]
    fn parsing() {
        let raw = "\x1b[2K\x1b[1mOpening browser\x1b[0m\r\n\x1b]8;;https://claude.ai/oauth/authorize?a=1&b=2\x1b\\https://claude.ai/oauth/auth\x1b]8;;\x1b\\\r\nPaste code";
        assert_eq!(find_url(raw).as_deref(), Some("https://claude.ai/oauth/authorize?a=1&b=2"));
        // 2.1.346 实际的样子：超链接带 id 参数、BEL 结尾，链接是短格式，字之间用光标移动代替空格
        let real = "Use the URL\x1b[35Gbelow\n\x1b]8;id=1a2b;https://claude.ai/oauth/authorize?Ab12_-\x07https://claude.ai/oauth/authorize?Ab12_-\x1b]8;;\x07\n\x1b[2GPaste\x1b[8Gcode";
        assert_eq!(find_url(real).as_deref(), Some("https://claude.ai/oauth/authorize?Ab12_-"));
        assert_eq!(strip("\x1b]0;title\x07a\x1b[31mb\x1b[0m\r\n"), "ab\n");
        assert_eq!(strip("\x1b(BY****k0"), "Y****k0");
        assert_eq!(find_token(&format!("\x1b[32m✓ Your token: \x1b[1m{TOKEN}\x1b[0m\r\nStore it")).as_deref(), Some(TOKEN));
        assert!(find_token("sk-ant-oat01-short").is_none());
        assert!(find_url("no link here").is_none());
        assert_eq!(redact("Token: sk-ant-oat01-xyz done"), "Token: [令牌已隐藏] done");
    }

    /// 用一个假的 claude 走一遍：伪终端、授权码送进去、令牌取出来
    #[tokio::test]
    async fn fake_claude_roundtrip() {
        if Command::new("script").arg("--version").output().await.is_err() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let fake = d.path().join("claude");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/bash\n[ \"$1\" = setup-token ] || exit 2\n[ -t 0 ] || exit 3\n\
                 printf '\\e]8;;https://claude.ai/oauth/authorize?x=1\\e\\\\link\\e]8;;\\e\\\\\\nPaste code here if prompted > '\n\
                 while read -r c; do\n  if [ \"$c\" = good ]; then echo; echo \"Your OAuth token: {TOKEN}\"; exit 0; fi\n  echo \"Invalid code\"; printf '> '\ndone\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let f = TokenFlow::new(fake);
        assert!(f.code("x").await.is_err(), "还没开始");
        assert_eq!(f.start().await.unwrap(), "https://claude.ai/oauth/authorize?x=1");
        assert!(f.running().await);
        let e = f.code("bad").await.unwrap_err().to_string();
        assert!(e.contains("Invalid"), "{e}");
        assert!(!e.contains("sk-ant"));
        assert_eq!(f.code("good").await.unwrap(), TOKEN);
        assert!(!f.running().await);
    }

    /// 真的 claude：只看能不能拿到授权链接，拿到就取消。`cargo test -p kitecode real_start -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn real_start() {
        let f = TokenFlow::new("claude".into());
        let u = f.start().await.unwrap();
        assert!(u.starts_with("https://claude.ai/oauth/authorize?"), "{u}");
        assert!(u.len() > 50 && !u.contains(char::is_whitespace));
        f.cancel().await;
        assert!(!f.running().await);
    }

    /// 真的 claude，贴一个和真的一样长的假授权码：要能提交上去（claude 说码不对），而不是卡在输入框里。
    /// `cargo test -p kitecode real_bad_code -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn real_bad_code() {
        let f = TokenFlow::new("claude".into());
        f.start().await.unwrap();
        let fake = format!("{}#{}", "Ab1".repeat(16), "Zy9_-".repeat(11));
        let e = f.code(&fake).await.unwrap_err().to_string();
        f.cancel().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let left = std::process::Command::new("pgrep").args(["-f", "^claude setup-token"]).output().unwrap();
        let before: usize = std::env::var("KITE_TEST_ORPHANS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        assert!(String::from_utf8_lossy(&left.stdout).lines().count() <= before, "取消后不能留下 claude 进程");
        assert!(e.contains("wasn't accepted") || e.contains("OAuth error"), "{e}");
        assert!(!e.contains("*****"), "{e}");
    }
}
