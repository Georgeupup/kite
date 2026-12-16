//! 多个 Claude 账号：一个额度用完，换另一个接着同一段对话。
//!
//! 按官方“多账号登录”的做法，每个账号一个 `CLAUDE_CONFIG_DIR`：
//! - **本机账号**（`default`）：claude 自己的配置目录（`$CLAUDE_CONFIG_DIR` 或 `~/.claude`），启动时什么都不加；
//! - **另外的账号**：`<Kite 数据目录>/accounts/<ID>/`。设置、CLAUDE.md、技能、插件、对话记录等用软链接指回本机账号的目录
//!   （[`SHARED`]），只有登录状态（`.credentials.json`）和 `.claude.json` 是各自的。
//!
//! 对话记录（`projects`）必须共用：换账号就是用另一个配置目录 `--resume` 同一个会话号，记录不在同一处就找不到。
//!
//! 登录交给 claude 自己（`claude auth login`）：它打印登录链接、从标准输入读授权码。Kite 只把链接转给网页、把你贴的码
//! 转回去，不读、不存令牌。授权码单独拿到没用（PKCE 的另一半一直在本机这个 claude 进程里）。
//! 账号状态只看 `claude auth status --json`。

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::watch;

pub const DEFAULT: &str = "default";
const DEFAULT_NAME: &str = "本机账号";
const MAX_ACCOUNTS: usize = 10;
const NAME_MAX: usize = 30;
/// 另外的账号和本机账号共用的东西
const SHARED: &[&str] = &[
    "projects", "settings.json", "CLAUDE.md", "keybindings.json", "agents", "commands", "skills", "plugins", "output-styles", "hooks",
    "file-history", "todos", "plans",
];
/// 本机账号目录里还没有时也先建好再链的
const SHARED_CREATE: &[&str] = &["projects", "file-history"];
const STATUS_TTL: Duration = Duration::from_secs(60);
const LOGIN_TTL: Duration = Duration::from_secs(15 * 60);

/// claude 自己的配置目录
pub fn main_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude"))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
}

/// 一次进行中的 `claude auth login`
struct Login {
    stdin: Option<ChildStdin>,
    /// 它到现在为止的全部输出
    out: Arc<Mutex<String>>,
    /// 退出码（还在跑是 None）
    exited: watch::Receiver<Option<Option<i32>>>,
    kill: Option<tokio::sync::oneshot::Sender<()>>,
    started: Instant,
}

pub struct Accounts {
    claude: PathBuf,
    main: PathBuf,
    data: PathBuf,
    list: Mutex<Vec<Account>>,
    status: Mutex<HashMap<String, (Instant, Value)>>,
    logins: tokio::sync::Mutex<HashMap<String, Login>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn clean_name(s: &str) -> Result<String> {
    let n: String = s.trim().chars().filter(|c| !c.is_control()).take(NAME_MAX).collect();
    if n.is_empty() {
        bail!("给账号起个名字");
    }
    Ok(n)
}

/// `auth status --json` 里网页要用的几项
fn brief(v: &Value) -> Value {
    json!({
        "logged_in": v["loggedIn"] == true,
        "email": v["email"],
        "plan": v["planTier"].as_str().or(v["subscriptionType"].as_str()),
        "method": v["authMethod"],
    })
}

/// 登录输出里的授权链接
fn find_url(out: &str) -> Option<String> {
    out.split_whitespace().find(|w| w.starts_with("https://") && w.contains("oauth")).map(String::from)
}

impl Accounts {
    pub fn new(claude: PathBuf, main: PathBuf, data: PathBuf) -> Self {
        let list = std::fs::read_to_string(data.join("accounts.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { claude, main, data, list: Mutex::new(list), status: Mutex::default(), logins: tokio::sync::Mutex::default() }
    }

    /// 本机账号在最前
    pub fn list(&self) -> Vec<Account> {
        let mut v = vec![Account { id: DEFAULT.into(), name: DEFAULT_NAME.into() }];
        v.extend(lock(&self.list).iter().cloned());
        v
    }

    pub fn exists(&self, id: &str) -> bool {
        id == DEFAULT || lock(&self.list).iter().any(|a| a.id == id)
    }

    pub fn name(&self, id: &str) -> String {
        self.list().into_iter().find(|a| a.id == id).map(|a| a.name).unwrap_or_else(|| id.to_string())
    }

    /// 启动 claude 时的 `CLAUDE_CONFIG_DIR`；本机账号是 None（不加）
    pub fn dir(&self, id: &str) -> Option<PathBuf> {
        (id != DEFAULT).then(|| self.data.join("accounts").join(id))
    }

    fn save(&self, list: &[Account]) -> Result<()> {
        std::fs::create_dir_all(&self.data)?;
        std::fs::write(self.data.join("accounts.json"), serde_json::to_vec_pretty(list)?)?;
        Ok(())
    }

    pub fn add(&self, name: &str) -> Result<Account> {
        let name = clean_name(name)?;
        let mut list = lock(&self.list);
        if list.len() + 1 >= MAX_ACCOUNTS {
            bail!("最多 {MAX_ACCOUNTS} 个账号");
        }
        if name == DEFAULT_NAME || list.iter().any(|a| a.name == name) {
            bail!("已经有叫“{name}”的账号了");
        }
        let id: String = rand::random::<[u8; 4]>().iter().map(|b| format!("{b:02x}")).collect();
        let a = Account { id: format!("a{id}"), name };
        self.prepare(&a.id)?;
        list.push(a.clone());
        self.save(&list)?;
        Ok(a)
    }

    /// 删掉账号：先让 claude 退出登录，再删目录（软链接只删链接本身，不碰本机账号里的东西）
    pub async fn remove(&self, id: &str) -> Result<()> {
        if id == DEFAULT {
            bail!("本机账号不能删");
        }
        if !self.exists(id) {
            bail!("没有这个账号");
        }
        self.login_cancel(id).await;
        if let Some(dir) = self.dir(id) {
            let mut cmd = self.command(id);
            cmd.args(["auth", "logout"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let _ = tokio::time::timeout(Duration::from_secs(15), cmd.status()).await;
            for name in SHARED {
                let p = dir.join(name);
                if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                    std::fs::remove_file(&p)?;
                }
            }
            if dir.exists() {
                std::fs::remove_dir_all(&dir).with_context(|| format!("删除 {} 失败", dir.display()))?;
            }
        }
        let mut list = lock(&self.list);
        list.retain(|a| a.id != id);
        self.save(&list)?;
        lock(&self.status).remove(id);
        Ok(())
    }

    /// 准备账号目录：缺的共用项补上软链接。每次启动 claude 前都调一次（本机账号后来才有的技能目录等也能链上）
    pub fn prepare(&self, id: &str) -> Result<()> {
        let Some(dir) = self.dir(id) else { return Ok(()) };
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        for name in SHARED {
            let link = dir.join(name);
            if std::fs::symlink_metadata(&link).is_ok() {
                continue;
            }
            let target = self.main.join(name);
            if !target.exists() {
                if !SHARED_CREATE.contains(name) {
                    continue;
                }
                std::fs::create_dir_all(&target)?;
            }
            std::os::unix::fs::symlink(&target, &link).with_context(|| format!("链接 {} 失败", link.display()))?;
        }
        // 跳过首次启动的引导；别的（账号信息、信任过的目录）让 claude 自己写
        let state = dir.join(".claude.json");
        if !state.exists() {
            std::fs::write(&state, b"{\n  \"hasCompletedOnboarding\": true\n}\n")?;
        }
        Ok(())
    }

    /// 用这个账号跑 claude 的命令
    fn command(&self, id: &str) -> Command {
        let mut c = Command::new(&self.claude);
        if let Some(d) = self.dir(id) {
            c.env("CLAUDE_CONFIG_DIR", d);
        }
        c.kill_on_drop(true);
        c
    }

    /// 登录状态：`{logged_in, email, plan, method}`，缓存一分钟
    pub async fn status(&self, id: &str, force: bool) -> Value {
        if let Some((at, v)) = lock(&self.status).get(id) {
            if !force && at.elapsed() < STATUS_TTL {
                return v.clone();
            }
        }
        let mut cmd = self.command(id);
        cmd.args(["auth", "status", "--json"]).stdin(Stdio::null());
        let v = match tokio::time::timeout(Duration::from_secs(20), cmd.output()).await {
            Ok(Ok(o)) => serde_json::from_slice::<Value>(&o.stdout).map(|v| brief(&v)).unwrap_or_else(|_| json!({ "logged_in": false })),
            _ => return json!({ "logged_in": null, "error": "读取登录状态超时" }),
        };
        lock(&self.status).insert(id.to_string(), (Instant::now(), v.clone()));
        v
    }

    /// 全部账号和登录状态
    pub async fn overview(&self, force: bool) -> Value {
        let list = self.list();
        let st = futures_util::future::join_all(list.iter().map(|a| self.status(&a.id, force))).await;
        let logging: Vec<String> = self.logins.lock().await.keys().cloned().collect();
        let v: Vec<Value> = list
            .into_iter()
            .zip(st)
            .map(|(a, s)| json!({ "id": a.id, "name": a.name, "status": s, "logging_in": logging.contains(&a.id) }))
            .collect();
        json!(v)
    }

    /// 开始登录：起 `claude auth login`，返回要在浏览器里打开的链接
    pub async fn login_start(&self, id: &str) -> Result<String> {
        if !self.exists(id) {
            bail!("没有这个账号");
        }
        self.prepare(id)?;
        self.login_cancel(id).await;
        let mut cmd = self.command(id);
        // 不让它去开浏览器（这台电脑上开了你也看不到），只打印链接
        cmd.args(["auth", "login"]).env("BROWSER", "/bin/false").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().with_context(|| format!("启动 {} 失败", self.claude.display()))?;
        let stdin = child.stdin.take();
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
        let (tx, exited) = watch::channel(None);
        let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let code = tokio::select! {
                s = child.wait() => s.ok().and_then(|s| s.code()),
                _ = kill_rx => { let _ = child.kill().await; None }
                _ = tokio::time::sleep(LOGIN_TTL) => { let _ = child.kill().await; None }
            };
            let _ = tx.send(Some(code));
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        let url = loop {
            if let Some(u) = find_url(&lock(&out)) {
                break u;
            }
            if exited.borrow().is_some() || Instant::now() > deadline {
                let _ = kill_tx.send(());
                let text = lock(&out).trim().to_string();
                bail!("没拿到登录链接{}", if text.is_empty() { String::new() } else { format!("：{}", crate::history::clip(&text, 200)) });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        self.logins.lock().await.insert(id.to_string(), Login { stdin, out, exited, kill: Some(kill_tx), started: Instant::now() });
        Ok(url)
    }

    /// 把浏览器里拿到的授权码交给 claude，等它登录完。码不对时它会接着等，可以再贴一次
    pub async fn login_code(&self, id: &str, code: &str) -> Result<Value> {
        let code = code.trim();
        if code.is_empty() {
            bail!("先把授权码贴进来");
        }
        let (out, mut exited, mark) = {
            let mut logins = self.logins.lock().await;
            let l = logins.get_mut(id).ok_or_else(|| anyhow!("登录已经结束了，重新开始一次"))?;
            if l.exited.borrow().is_some() || l.started.elapsed() > LOGIN_TTL {
                logins.remove(id);
                bail!("登录已经超时了，重新开始一次");
            }
            let mark = lock(&l.out).len();
            let stdin = l.stdin.as_mut().ok_or_else(|| anyhow!("登录进程的输入已关闭"))?;
            stdin.write_all(format!("{code}\n").as_bytes()).await?;
            stdin.flush().await?;
            (l.out.clone(), l.exited.clone(), mark)
        };
        // 等它退出（登录成功）；有新输出但 2 秒内没退出，多半是码不对、它在等下一次
        let deadline = Instant::now() + Duration::from_secs(40);
        let mut quiet_since: Option<(usize, Instant)> = None;
        let result = loop {
            if let Some(code) = *exited.borrow_and_update() {
                break Some(code);
            }
            let len = lock(&out).len();
            let fresh = lock(&out).get(mark..).map(|s| s.trim().to_string()).unwrap_or_default();
            if !fresh.is_empty() {
                match quiet_since {
                    Some((l, at)) if l == len && at.elapsed() > Duration::from_secs(2) => break None,
                    Some((l, _)) if l == len => {}
                    _ => quiet_since = Some((len, Instant::now())),
                }
            }
            if Instant::now() > deadline {
                break None;
            }
            let _ = tokio::time::timeout(Duration::from_millis(200), exited.changed()).await;
        };
        lock(&self.status).remove(id);
        match result {
            Some(code) => {
                self.logins.lock().await.remove(id);
                let st = self.status(id, true).await;
                if st["logged_in"] == true {
                    Ok(st)
                } else {
                    let text = lock(&out).get(mark..).unwrap_or_default().trim().to_string();
                    bail!("登录没成功（代码 {code:?}）{}", if text.is_empty() { String::new() } else { format!("：{}", crate::history::clip(&text, 200)) })
                }
            }
            None => {
                let text = lock(&out).get(mark..).unwrap_or_default().trim().to_string();
                let text = text.rsplit("Paste code here if prompted >").next().unwrap_or(&text).trim().to_string();
                bail!("{}", if text.is_empty() { "claude 没有回应，再试一次".to_string() } else { crate::history::clip(&text, 200) })
            }
        }
    }

    pub async fn login_cancel(&self, id: &str) {
        if let Some(mut l) = self.logins.lock().await.remove(id) {
            if let Some(k) = l.kill.take() {
                let _ = k.send(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Accounts) {
        let t = tempfile::tempdir().unwrap();
        let main = t.path().join("main");
        std::fs::create_dir_all(main.join("skills")).unwrap();
        std::fs::write(main.join("settings.json"), "{}").unwrap();
        std::fs::write(main.join(".credentials.json"), "secret").unwrap();
        let a = Accounts::new("claude".into(), main, t.path().join("data"));
        (t, a)
    }

    #[test]
    fn new_account_shares_everything_but_login() {
        let (t, accts) = setup();
        let a = accts.add("  备用 ").unwrap();
        assert_eq!(a.name, "备用");
        let dir = accts.dir(&a.id).unwrap();
        let main = t.path().join("main");
        assert_eq!(std::fs::read_link(dir.join("projects")).unwrap(), main.join("projects"));
        assert!(main.join("projects").is_dir(), "对话记录目录不存在时先建好");
        assert_eq!(std::fs::read_link(dir.join("skills")).unwrap(), main.join("skills"));
        assert!(std::fs::read_link(dir.join("settings.json")).is_ok());
        assert!(!dir.join(".credentials.json").exists(), "登录状态各自的");
        assert!(std::fs::symlink_metadata(dir.join("agents")).is_err(), "本机没有的就不链");
        assert!(std::fs::read_to_string(dir.join(".claude.json")).unwrap().contains("hasCompletedOnboarding"));
        assert_eq!(accts.dir(DEFAULT), None);
        assert!(accts.add("备用").is_err(), "不能重名");
        assert!(accts.add("  ").is_err());
        // 重启后还在
        let again = Accounts::new("claude".into(), main.clone(), t.path().join("data"));
        assert_eq!(again.list().len(), 2);
        assert_eq!(again.list()[0].id, DEFAULT);
    }

    #[tokio::test]
    async fn remove_keeps_shared_files() {
        let (t, accts) = setup();
        let a = accts.add("备用").unwrap();
        let dir = accts.dir(&a.id).unwrap();
        std::fs::write(dir.join(".credentials.json"), "b").unwrap();
        accts.remove(&a.id).await.unwrap();
        assert!(!dir.exists());
        let main = t.path().join("main");
        assert!(main.join("skills").is_dir() && main.join("settings.json").is_file() && main.join("projects").is_dir());
        assert_eq!(std::fs::read_to_string(main.join(".credentials.json")).unwrap(), "secret");
        assert!(!accts.exists(&a.id));
        assert!(accts.remove(DEFAULT).await.is_err());
    }

    #[test]
    fn finds_login_url() {
        let out = "Opening browser to sign in…\nIf the browser didn't open, visit:\nhttps://claude.ai/oauth/authorize?code=true&x=1\nPaste code here if prompted > ";
        assert_eq!(find_url(out).as_deref(), Some("https://claude.ai/oauth/authorize?code=true&x=1"));
        assert_eq!(find_url("Opening browser"), None);
    }

    #[test]
    fn status_brief() {
        let v = json!({ "loggedIn": true, "email": "a@b.c", "planTier": "max", "authMethod": "claude.ai", "orgId": "x" });
        let b = brief(&v);
        assert_eq!(b["logged_in"], true);
        assert_eq!(b["plan"], "max");
        assert!(b.get("orgId").is_none());
    }
}
