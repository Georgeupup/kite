//! 一个 `claude` 子进程：用 stream-json 协议说话（每行一条 JSON，走 stdin / stdout）。
//!
//! - 我们发：用户消息、控制请求（`initialize`、`interrupt`、`get_context_usage`……），控制请求按 `request_id` 配对答复；
//! - claude 发：对话消息（`system`、`assistant`、`user`、`result`、`rate_limit_event`……）和要我们答复的控制请求
//!   （主要是 `can_use_tool` 审批），由上层用 [`ClaudeProc::respond`] 答复。
//!
//! 进程的生死只由这里管：关掉 stdin 让它做完当前回合后退出，[`ClaudeProc::kill`] 立即结束；退出后从
//! 消息通道收到一条 [`Incoming::Exited`]，所有还在等答复的控制请求都会得到错误。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

/// 控制请求等答复的上限（`initialize` 要加载 MCP，慢的机器上要好几秒）
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// 进程退出时保留的 stderr 行数
const STDERR_KEEP: usize = 30;

/// 告诉 Claude 回答会在 Kite 里按 Markdown + KaTeX 显示，不是终端。
/// 要点明两件事，不然压不住：Claude Code 自带的提示说输出在终端里；长会话里前面的回答已经用纯文本写公式，它会照着延续
const DISPLAY_PROMPT: &str = "Display environment: this overrides any earlier statement that your output is shown in a \
terminal, a CLI or a monospace font. Your replies are rendered in Kite, a phone and desktop web UI with full Markdown \
(including tables) and KaTeX math. Write every mathematical expression in LaTeX, including single variables with \
subscripts, Greek letters, fractions, norms and equations: inline as $...$, and standalone equations as $$...$$ on \
their own lines. Never approximate math with Unicode or ASCII such as γ_U, x², ||x||, ‖y‖ or a/(k·N), even if earlier \
replies in this conversation did; switch to LaTeX from now on. Keep code, shell variables and file contents in code \
spans or code blocks, and write a literal dollar sign in prose as \\$.";

pub struct SpawnOpts {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub session_id: String,
    /// true：接着已有的会话（`--resume`）；false：用这个 ID 新建（`--session-id`）
    pub resume: bool,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    /// 思考强度：low / medium / high / xhigh / max
    pub effort: Option<String>,
    /// 用哪个账号：`CLAUDE_CONFIG_DIR`（None = claude 自己的默认目录）
    pub config_dir: Option<PathBuf>,
    /// 另外加的环境变量（Kite 设置里的上下文选项）
    pub env: Vec<(String, String)>,
    /// 共享的成员：以他的 Linux 用户运行，环境变量从空的开始，带上主人给的 Claude 令牌（见 spaces.rs）
    pub run_as: Option<(crate::spaces::RunAs, String)>,
    /// 工作目录之外也允许读写的目录（`--add-dir`）：对话附件目录
    pub add_dirs: Vec<PathBuf>,
}

impl SpawnOpts {
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = [
            "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
            "--permission-prompt-tool", "stdio",
            // 允许之后切到“全部允许”，但不默认开启
            "--allow-dangerously-skip-permissions",
            "--append-system-prompt", DISPLAY_PROMPT,
        ]
        .map(String::from)
        .to_vec();
        a.push(if self.resume { "--resume" } else { "--session-id" }.into());
        a.push(self.session_id.clone());
        if let Some(m) = &self.model {
            a.extend(["--model".into(), m.clone()]);
        }
        if let Some(m) = &self.permission_mode {
            a.extend(["--permission-mode".into(), m.clone()]);
        }
        if let Some(e) = &self.effort {
            a.extend(["--effort".into(), e.clone()]);
        }
        // --add-dir 能跟好几个参数，用 = 连起来，免得把后面的参数也吃进去
        for d in &self.add_dirs {
            a.push(format!("--add-dir={}", d.display()));
        }
        a
    }
}

#[derive(Debug)]
pub enum Incoming {
    /// 对话消息，或者 claude 发来、要我们答复的控制请求（`type == "control_request"`）
    Message(Value),
    Exited { code: Option<i32>, stderr: String },
}

type Waiters = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

pub struct ClaudeProc {
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    waiting: Waiters,
    next: AtomicU64,
    kill: Mutex<Option<oneshot::Sender<()>>>,
    /// 进程退出后变成 true
    done: tokio::sync::watch::Receiver<bool>,
}

fn running_as_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").map(|m| m.uid() == 0).unwrap_or(false)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ClaudeProc {
    pub fn spawn(opts: &SpawnOpts) -> Result<(Arc<Self>, mpsc::Receiver<Incoming>)> {
        Self::spawn_with(opts, &[])
    }

    pub fn spawn_with(opts: &SpawnOpts, extra: &[&str]) -> Result<(Arc<Self>, mpsc::Receiver<Incoming>)> {
        let mut cmd = Command::new(&opts.program);
        if let Some((r, token)) = &opts.run_as {
            cmd.env_clear().envs(crate::spaces::friend_env(r, token)).uid(r.uid).gid(r.gid);
        } else {
            // 容器里以 root 运行时，新版 claude 会拒绝 --allow-dangerously-skip-permissions；
            // IS_SANDBOX=1 是官方给容器/沙箱环境的放行开关（looklook 也是这么做的）
            if running_as_root() {
                cmd.env("IS_SANDBOX", "1");
            }
            if let Some(d) = &opts.config_dir {
                cmd.env("CLAUDE_CONFIG_DIR", d);
            }
        }
        cmd.envs(opts.env.iter().map(|(k, v)| (k, v)));
        let mut child = cmd
            .args(opts.args())
            .args(extra)
            .current_dir(&opts.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("启动 {} 失败", opts.program.display()))?;
        let stdin = child.stdin.take().context("拿不到 stdin")?;
        let stdout = child.stdout.take().context("拿不到 stdout")?;
        let stderr = child.stderr.take().context("拿不到 stderr")?;
        let (tx, rx) = mpsc::channel(256);
        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
        let waiting: Waiters = Arc::default();
        let (done_tx, done) = tokio::sync::watch::channel(false);
        let proc = Arc::new(Self {
            stdin: tokio::sync::Mutex::new(Some(stdin)),
            waiting: waiting.clone(),
            next: AtomicU64::new(1),
            kill: Mutex::new(Some(kill_tx)),
            done,
        });

        let err_task = tokio::spawn(async move {
            let mut keep = VecDeque::new();
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if keep.len() == STDERR_KEEP {
                    keep.pop_front();
                }
                keep.push_back(l);
            }
            Vec::from(keep).join("\n")
        });

        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut killed = false;
            loop {
                tokio::select! {
                    line = lines.next_line() => match line {
                        Ok(Some(l)) => {
                            if let Some(msg) = route_line(&l, &waiting) {
                                if tx.send(Incoming::Message(msg)).await.is_err() {
                                    break;
                                }
                            }
                        }
                        _ => break,
                    },
                    _ = &mut kill_rx, if !killed => {
                        killed = true;
                        let _ = child.start_kill();
                    }
                }
            }
            let code = child.wait().await.ok().and_then(|s| s.code());
            let stderr = err_task.await.unwrap_or_default();
            for (_, w) in lock(&waiting).drain() {
                let _ = w.send(Err("claude 已退出".into()));
            }
            let _ = done_tx.send(true);
            let _ = tx.send(Incoming::Exited { code, stderr }).await;
        });
        Ok((proc, rx))
    }

    async fn write(&self, v: &Value) -> Result<()> {
        let mut guard = self.stdin.lock().await;
        let stdin = guard.as_mut().ok_or_else(|| anyhow!("claude 的输入已关闭"))?;
        let mut line = serde_json::to_vec(v)?;
        line.push(b'\n');
        stdin.write_all(&line).await?;
        stdin.flush().await?;
        Ok(())
    }

    /// 发一条用户消息。`content` 是字符串，或者 Anthropic 消息格式的内容块数组（文字、图片）。
    pub async fn send_user(&self, content: Value) -> Result<()> {
        self.write(&json!({ "type": "user", "message": { "role": "user", "content": content }, "parent_tool_use_id": null }))
            .await
    }

    /// 发控制请求，等 claude 答复（`response.response`）。
    pub async fn request(&self, request: Value) -> Result<Value> {
        let id = format!("kite-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        lock(&self.waiting).insert(id.clone(), tx);
        if let Err(e) = self.write(&json!({ "type": "control_request", "request_id": id, "request": request })).await {
            lock(&self.waiting).remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(anyhow!(e)),
            Ok(Err(_)) => Err(anyhow!("claude 已退出")),
            Err(_) => {
                lock(&self.waiting).remove(&id);
                Err(anyhow!("claude 没有答复"))
            }
        }
    }

    /// 答复 claude 发来的控制请求。
    pub async fn respond(&self, request_id: &str, response: Value) -> Result<()> {
        self.write(&json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request_id, "response": response } }))
            .await
    }

    pub async fn respond_error(&self, request_id: &str, error: &str) -> Result<()> {
        self.write(&json!({ "type": "control_response", "response": { "subtype": "error", "request_id": request_id, "error": error } }))
            .await
    }

    /// 关掉 stdin：claude 做完当前回合后自己退出。
    pub async fn close(&self) {
        self.stdin.lock().await.take();
    }

    pub fn kill(&self) {
        if let Some(k) = lock(&self.kill).take() {
            let _ = k.send(());
        }
    }

    /// 等进程真正退出（换账号时，旧进程停干净了才让新的接着写同一个会话记录）
    pub async fn wait(&self) {
        let mut d = self.done.clone();
        let _ = d.wait_for(|x| *x).await;
    }
}

/// 一行输出：控制请求的答复交给等它的人，其余原样往上交。解析不了的行丢掉。
fn route_line(line: &str, waiting: &Waiters) -> Option<Value> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v["type"] == "control_response" {
        let r = &v["response"];
        let id = r["request_id"].as_str().unwrap_or_default();
        if let Some(w) = lock(waiting).remove(id) {
            let res = if r["subtype"] == "success" {
                Ok(r["response"].clone())
            } else {
                Err(r["error"].as_str().unwrap_or("claude 返回了错误").to_string())
            };
            let _ = w.send(res);
        }
        return None;
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_new_vs_resume() {
        let mut o = SpawnOpts {
            program: "claude".into(),
            cwd: "/tmp".into(),
            session_id: "abc".into(),
            resume: false,
            model: Some("haiku".into()),
            permission_mode: None,
            effort: Some("high".into()),
            config_dir: None,
            env: Vec::new(),
            run_as: None,
            add_dirs: vec!["/x/attach".into()],
        };
        let a = o.args();
        assert!(a.contains(&"--add-dir=/x/attach".to_string()));
        assert!(a.windows(2).any(|w| w == ["--session-id", "abc"]));
        assert!(a.windows(2).any(|w| w == ["--permission-prompt-tool", "stdio"]));
        assert!(a.iter().any(|x| x == "--allow-dangerously-skip-permissions"));
        assert!(!a.iter().any(|x| x == "--dangerously-skip-permissions"), "只允许切换，不默认开启");
        assert!(a.windows(2).any(|w| w == ["--model", "haiku"]));
        assert!(a.windows(2).any(|w| w == ["--effort", "high"]));
        assert!(a.windows(2).any(|w| w[0] == "--append-system-prompt" && w[1].contains("KaTeX")));
        o.resume = true;
        assert!(o.args().windows(2).any(|w| w == ["--resume", "abc"]));
    }

    #[test]
    fn control_responses_go_to_waiters() {
        let waiting: Waiters = Arc::default();
        let (tx, mut rx) = oneshot::channel();
        lock(&waiting).insert("kite-1".into(), tx);
        let line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"kite-1","response":{"percentage":4}}}"#;
        assert!(route_line(line, &waiting).is_none());
        assert_eq!(rx.try_recv().unwrap().unwrap()["percentage"], 4);
        assert!(route_line(r#"{"type":"assistant"}"#, &waiting).is_some());
        assert!(route_line("not json", &waiting).is_none());
    }
}
