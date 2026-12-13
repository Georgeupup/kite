//! 会话中枢：所有会话的状态都在这里，网页只是看它、给它发指令。
//!
//! 每个会话最多一个 claude 进程，第一次发消息时启动（新会话用 `--session-id`，旧会话用 `--resume`），
//! 空闲太久就关掉，下次发消息再接上。会话的状态只有三种：
//! - `waiting`：有审批或提问等你答复（claude 的 `can_use_tool` 请求挂着）；
//! - `running`：发出的消息还没等到这一回合的 `result`；
//! - `idle`：其他时候。
//!
//! 所有变化都通过广播发给每个连着的网页：`session`（会话摘要）、`msg`（对话里多了一条）、`rate`（额度状态变了）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::claude::{ClaudeProc, Incoming, SpawnOpts};
use crate::history::{self, Meta};
use crate::slim;
use crate::usage::Usage;

pub struct Config {
    pub claude: PathBuf,
    /// 只允许在这个目录（及子目录）里开会话
    pub root: PathBuf,
    pub projects: PathBuf,
    /// 空闲多久关掉 claude 进程
    pub idle: Duration,
    pub model: Option<String>,
    /// Kite 自己的数据目录（会话改名存在这里）
    pub data: PathBuf,
}

pub struct Hub {
    cfg: Config,
    st: Mutex<Inner>,
    tx: broadcast::Sender<Arc<str>>,
    pub usage: Usage,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Sess>,
    history: Option<(Instant, Vec<Meta>)>,
    next_gen: u64,
    /// claude 提供的可选模型（initialize 的 `models`）
    models: Vec<Value>,
    /// 自动继续定时器的编号：改了选择就作废旧的定时器
    next_timer: u64,
    /// 你给会话改的名字（会话 ID → 名字），存在数据目录的 titles.json
    titles: HashMap<String, String>,
    /// 每个会话选过的模型、权限模式、强度，以及最近一次的选择（新会话默认用它），存在 prefs.json
    saved: SavedPrefs,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Saved {
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct SavedPrefs {
    #[serde(default)]
    sessions: HashMap<String, Saved>,
    #[serde(default)]
    last: Saved,
}

impl Sess {
    fn apply(&mut self, p: &Saved) {
        self.model_choice = p.model.clone();
        if let Some(m) = p.mode.as_deref().and_then(|m| check_mode(m).ok()) {
            self.mode = m;
        }
        self.effort = p.effort.as_deref().and_then(|e| check_effort(e).ok().flatten());
    }
    fn saved(&self) -> Saved {
        Saved { model: self.model_choice.clone(), mode: Some(self.mode.clone()), effort: self.effort.clone() }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Limit {
    /// 恢复时间，Unix 秒
    resets_at: u64,
    /// five_hour / seven_day / …
    kind: String,
    auto: bool,
    timer: u64,
}

/// 新会话或运行中切换的设置；字段为 None 表示不改
#[derive(Default, Debug)]
pub struct Prefs {
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,
}

impl Prefs {
    pub fn from_cmd(cmd: &Value) -> Self {
        let s = |k: &str| cmd[k].as_str().map(String::from);
        Self { model: s("model"), mode: s("mode"), effort: s("effort") }
    }
}

pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// 强度：空字符串或 default 表示恢复模型默认
fn check_effort(e: &str) -> Result<Option<String>> {
    match e {
        "" | "default" => Ok(None),
        e if EFFORTS.contains(&e) => Ok(Some(e.to_string())),
        e => bail!("不支持的思考强度：{e}"),
    }
}

/// 打开会话时先发最后这么多条，往上翻一次再取这么多
pub const PAGE: usize = 200;

/// 额度恢复后自动发的那句话
pub const CONTINUE_TEXT: &str = "额度已经恢复了，请接着刚才没完成的任务继续。";

struct Sess {
    id: String,
    cwd: String,
    title: String,
    preview: String,
    updated: u64,
    /// 对话记录（历史 + 这次运行期间的消息），每条带 `_seq`
    log: Vec<Value>,
    /// 历史记录已经读进 `log`
    loaded: bool,
    /// claude 已经知道这个会话（磁盘上有记录），再启动时用 `--resume`
    started: bool,
    proc: Option<Arc<ClaudeProc>>,
    /// 当前进程的代号，用来忽略旧进程迟到的退出消息
    gen: u64,
    pending: Vec<Value>,
    turn: bool,
    last_active: Instant,
    /// claude 报告的实际模型（如 claude-opus-5-5）
    model: Option<String>,
    /// 你选的模型（别名，如 opus / sonnet；None = claude 默认）
    model_choice: Option<String>,
    /// 权限模式：manual / acceptEdits / plan / auto / bypassPermissions
    mode: String,
    /// 思考强度（None = 模型默认）
    effort: Option<String>,
    /// 额度用完了：什么时候恢复、恢复后要不要自动继续
    limit: Option<Limit>,
    /// 会话记录文件和已经读到的位置：Kite 没在跑它时，接着读别的程序写进来的内容
    file: Option<(PathBuf, u64)>,
    /// 别的程序最后一次往记录里写东西的时间
    ext_last: Option<Instant>,
    ctx_used: Option<u64>,
    ctx_window: Option<u64>,
    error: Option<String>,
}

impl Sess {
    fn new(id: String, cwd: String, title: String, started: bool, loaded: bool) -> Self {
        Self {
            id,
            cwd,
            title,
            preview: String::new(),
            updated: now(),
            log: Vec::new(),
            loaded,
            started,
            proc: None,
            gen: 0,
            pending: Vec::new(),
            turn: false,
            last_active: Instant::now(),
            model: None,
            model_choice: None,
            mode: "manual".into(),
            effort: None,
            limit: None,
            file: None,
            ext_last: None,
            ctx_used: None,
            ctx_window: None,
            error: None,
        }
    }

    fn state(&self) -> &'static str {
        if !self.pending.is_empty() {
            "waiting"
        } else if self.turn || self.external_busy() {
            "running"
        } else {
            "idle"
        }
    }

    /// 别的程序（looklook、终端）是不是还在跑这个会话：看最后一条消息和多久没动静。
    /// - 最后是一句纯文字回答：这一轮结束了；
    /// - 最后是工具调用、还没结果：命令可能要跑很久，30 分钟内都算在干活；
    /// - 最后是工具结果或用户消息：Claude 该接着说了，5 分钟内算在干活。
    fn external_busy(&self) -> bool {
        let (Some(at), None) = (self.ext_last, &self.proc) else { return false };
        let Some(last) = self.log.iter().rev().find(|m| m["type"] == "user" || m["type"] == "assistant") else { return false };
        let content = &last["message"]["content"];
        let has = |t: &str| content.as_array().is_some_and(|a| a.iter().any(|c| c["type"] == t));
        let window = if last["type"] == "assistant" {
            if has("tool_use") { 1800 } else { return false }
        } else {
            300
        };
        at.elapsed() < Duration::from_secs(window)
    }

    fn summary(&self) -> Value {
        json!({
            "id": self.id, "cwd": self.cwd, "title": self.title, "preview": self.preview, "updated": self.updated,
            "state": self.state(), "live": self.proc.is_some(), "model": self.model,
            "model_choice": self.model_choice, "mode": self.mode, "effort": self.effort,
            "limit": self.limit.as_ref().map(|l| json!({ "resets_at": l.resets_at, "kind": l.kind, "auto": l.auto })),
            "ctx": { "used": self.ctx_used, "window": self.ctx_window }, "error": self.error,
            "pending": self.pending.iter().map(|p| { let r = &p["request"]; json!({
                "request_id": p["request_id"], "tool": r["tool_name"], "input": clip_input(&r["input"]),
                "title": r["title"], "description": r["description"], "at": p["_at"] }) }).collect::<Vec<_>>(),
        })
    }

    /// 记一条消息，返回要广播的事件
    fn push(&mut self, mut m: Value) -> Value {
        m["_seq"] = json!(self.log.len() + 1);
        self.log.push(m.clone());
        self.updated = now();
        self.last_active = Instant::now();
        json!({ "t": "msg", "sid": self.id, "m": slim::slim(&m, &self.id) })
    }
}

fn now() -> u64 {
    history::millis(SystemTime::now())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Kite 提供的权限模式。不提供 dontAsk：它会直接拒绝所有没预先允许的操作，在 Kite 里没人能批准。
/// bypassPermissions（全部允许）只在你明确选择时生效：启动参数只是“允许切换”，不会默认开启。
pub const MODES: [&str; 5] = ["manual", "acceptEdits", "plan", "auto", "bypassPermissions"];

fn check_mode(m: &str) -> Result<String> {
    let m = normalize_mode(m);
    if MODES.contains(&m.as_str()) {
        Ok(m)
    } else {
        bail!("不支持的权限模式：{m}")
    }
}

/// 新文件夹的名字：只能是一层，不能带路径分隔符、不能是 . 开头的隐藏目录
fn check_dir_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() {
        bail!("文件夹名不能为空");
    }
    if n.chars().count() > 80 {
        bail!("文件夹名太长了");
    }
    if n.starts_with('.') || n.contains(['/', '\\']) || n.chars().any(|c| c.is_control()) {
        bail!("文件夹名不能以 . 开头，也不能包含 / 或 \\");
    }
    Ok(n.to_string())
}

/// claude 有时把 manual 叫 default
fn normalize_mode(m: &str) -> String {
    if m == "default" { "manual".into() } else { m.into() }
}

/// 运行中切换时用 claude 控制协议里的名字
fn wire_mode(m: &str) -> &str {
    if m == "manual" { "default" } else { m }
}

/// 摘要里的工具参数：长字符串截断，免得一次写大文件把会话列表撑得很大
fn clip_input(v: &Value) -> Value {
    match v {
        Value::String(s) if s.chars().count() > 2000 => json!(s.chars().take(2000).collect::<String>() + "…"),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), clip_input(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(clip_input).collect()),
        _ => v.clone(),
    }
}

/// 待处理请求在列表里显示成什么
pub fn describe(req: &Value) -> String {
    let r = &req["request"];
    let input = &r["input"];
    let tool = r["tool_name"].as_str().unwrap_or("工具");
    match tool {
        "Bash" => format!("想运行 {}", input["command"].as_str().unwrap_or("")),
        "AskUserQuestion" => format!("问你：{}", input["questions"][0]["question"].as_str().unwrap_or("")),
        "ExitPlanMode" => "计划写好了，等你批准".into(),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            format!("想修改 {}", input["file_path"].as_str().or(input["notebook_path"].as_str()).unwrap_or(""))
        }
        _ => format!("想使用 {tool}"),
    }
}

/// 审批的答复。`always`：同意并把 claude 建议的规则加到本会话，同类操作不再询问。
pub fn decision(req: &Value, allow: bool, always: bool, updated_input: Option<Value>, message: Option<String>) -> Value {
    let r = &req["request"];
    if !allow {
        return json!({ "behavior": "deny", "message": message.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| "用户拒绝了这次操作".into()) });
    }
    let mut out = json!({ "behavior": "allow", "updatedInput": updated_input.unwrap_or_else(|| r["input"].clone()) });
    if always {
        if let Some(s) = r["permission_suggestions"].as_array() {
            // 只在本会话生效，不写进项目或用户的设置文件
            let s: Vec<Value> = s
                .iter()
                .filter(|p| p["type"] != "setMode")
                .map(|p| {
                    let mut p = p.clone();
                    p["destination"] = json!("session");
                    p
                })
                .collect();
            out["updatedPermissions"] = json!(s);
        }
    }
    out
}

/// 一条 assistant 消息占用的上下文（官方 statusline 的算法：输入 + 缓存写入 + 缓存读取）
fn context_tokens(m: &Value) -> Option<u64> {
    let u = &m["message"]["usage"];
    if m["message"]["model"] == "<synthetic>" || u.is_null() {
        return None;
    }
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Some(n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens")).filter(|t| *t > 0)
}

impl Hub {
    pub fn new(cfg: Config) -> Arc<Self> {
        let (tx, _) = broadcast::channel(1024);
        let usage = Usage::new(cfg.claude.clone());
        let titles = std::fs::read_to_string(cfg.data.join("titles.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let saved = std::fs::read_to_string(cfg.data.join("prefs.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let hub = Arc::new(Self { cfg, st: Mutex::new(Inner { titles, saved, ..Default::default() }), tx, usage });
        let h = hub.clone();
        tokio::spawn(async move { h.reap_loop().await });
        let h = hub.clone();
        tokio::spawn(async move { h.watch_loop().await });
        hub
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<str>> {
        self.tx.subscribe()
    }

    fn emit(&self, ev: Value) {
        let _ = self.tx.send(Arc::from(ev.to_string()));
    }

    fn emit_summary(&self, s: &Sess) {
        self.emit(json!({ "t": "session", "session": s.summary() }));
    }

    /// 会话列表：正在托管的 + 最近 7 天的历史，新的在前
    pub fn snapshot(&self) -> Value {
        let mut st = lock(&self.st);
        let fresh = st.history.as_ref().is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(5));
        if !fresh {
            let l = history::list(&self.cfg.projects, Duration::from_secs(7 * 86400), 80);
            st.history = Some((Instant::now(), l));
        }
        let mut out: Vec<Value> = st.sessions.values().map(Sess::summary).collect();
        for m in &st.history.as_ref().unwrap().1 {
            if !st.sessions.contains_key(&m.id) {
                let title = st.titles.get(&m.id).unwrap_or(&m.title);
                out.push(json!({ "id": m.id, "cwd": m.cwd, "title": title, "preview": m.preview, "updated": m.updated,
                                 "state": "idle", "live": false, "ctx": {} }));
            }
        }
        out.sort_by_key(|s| std::cmp::Reverse(s["updated"].as_u64().unwrap_or(0)));
        json!({ "t": "snapshot", "sessions": out, "root": self.cfg.root, "models": st.models, "defaults": st.saved.last })
    }

    /// 打开一个会话：返回到目前为止的全部消息
    /// 打开会话，发回对话记录（瘦身过的）。网页手里已经有同一次运行（`epoch` 相同）的前 `since` 条时，只发后面的；
    /// 否则只发最后 [`PAGE`] 条（`start` = 前面还有几条），更早的往上翻时用 [`Hub::older`] 取
    pub fn open(&self, sid: &str, since: Option<u64>, epoch: Option<u64>) -> Result<Value> {
        let mut st = lock(&self.st);
        self.ensure(&mut st, sid)?;
        let s = st.sessions.get_mut(sid).unwrap();
        if !s.loaded {
            s.loaded = true;
            if let Some(p) = history::find(&self.cfg.projects, sid) {
                let (mut old, pos) = history::read_from(&p, 0);
                if s.proc.is_none() {
                    s.file = Some((p.clone(), pos));
                }
                let live = std::mem::take(&mut s.log);
                old.extend(live);
                for (i, m) in old.iter_mut().enumerate() {
                    m["_seq"] = json!(i + 1);
                }
                s.log = old;
            }
        }
        let len = s.log.len();
        // 网页手里那段接得上、缺得也不多：只补后面的
        let delta = match (since, epoch) {
            (Some(n), Some(e)) if e == slim::epoch() && n > 0 && (n as usize) <= len && len - n as usize <= PAGE => Some(n as usize),
            _ => None,
        };
        let from = delta.unwrap_or(len.saturating_sub(PAGE));
        let msgs: Vec<Value> = s.log[from..].iter().map(|m| slim::slim(m, sid)).collect();
        Ok(json!({ "t": "history", "sid": sid, "msgs": msgs, "since": delta.unwrap_or(0), "start": from, "epoch": slim::epoch(), "session": s.summary() }))
    }

    /// 往上翻：序号 `before` 之前的 [`PAGE`] 条。`epoch` 对不上（agent 重启过）就让网页整段重拿
    pub fn older(&self, sid: &str, before: u64, epoch: u64) -> Result<Value> {
        if epoch != slim::epoch() {
            return self.open(sid, None, None);
        }
        let st = lock(&self.st);
        let s = st.sessions.get(sid).ok_or_else(|| anyhow!("没有这个会话"))?;
        let end = (before.saturating_sub(1) as usize).min(s.log.len());
        let start = end.saturating_sub(PAGE);
        let msgs: Vec<Value> = s.log[start..end].iter().map(|m| slim::slim(m, sid)).collect();
        Ok(json!({ "t": "older", "sid": sid, "msgs": msgs, "start": start, "epoch": slim::epoch() }))
    }

    /// 对话里的一张图片（网页按 `/img/...` 地址来取）
    pub fn image(&self, sid: &str, seq: usize, n: usize) -> Option<(String, Vec<u8>)> {
        let st = lock(&self.st);
        let m = st.sessions.get(sid)?.log.get(seq.checked_sub(1)?)?;
        slim::image(m, n)
    }

    /// 确保内存里有这个会话（从磁盘上的记录建一个）
    fn ensure(&self, st: &mut Inner, sid: &str) -> Result<()> {
        if st.sessions.contains_key(sid) {
            return Ok(());
        }
        let path = history::find(&self.cfg.projects, sid).ok_or_else(|| anyhow!("找不到会话 {sid}"))?;
        let cwd = history::cwd_of(&path).unwrap_or_default();
        let meta = st.history.as_ref().and_then(|(_, l)| l.iter().find(|m| m.id == sid).cloned());
        let title = st.titles.get(sid).cloned().or_else(|| meta.as_ref().map(|m| m.title.clone())).unwrap_or_default();
        let mut s = Sess::new(sid.to_string(), cwd, title, true, false);
        // 这个会话以前选过就用它的，没选过就用最近一次的选择
        let p = st.saved.sessions.get(sid).cloned().unwrap_or_else(|| st.saved.last.clone());
        s.apply(&p);
        if let Some(m) = meta {
            s.preview = m.preview;
            s.updated = m.updated;
        }
        st.sessions.insert(sid.to_string(), s);
        Ok(())
    }

    fn check_cwd(&self, cwd: &str) -> Result<PathBuf> {
        let p = Path::new(cwd).canonicalize().with_context(|| format!("目录不存在：{cwd}"))?;
        let root = self.cfg.root.canonicalize().context("根目录不存在")?;
        if !p.starts_with(&root) || !p.is_dir() {
            bail!("只能在 {} 下面开会话", root.display());
        }
        Ok(p)
    }

    /// 发消息。`sid` 为空时在 `cwd` 新开一个会话。返回会话 ID。
    pub async fn send(self: &Arc<Self>, sid: Option<String>, cwd: Option<String>, text: String, images: Vec<Value>, prefs: Prefs) -> Result<String> {
        let content = if images.is_empty() {
            json!(text)
        } else {
            let mut parts: Vec<Value> = images
                .into_iter()
                .map(|i| json!({ "type": "image", "source": { "type": "base64", "media_type": i["media_type"], "data": i["data"] } }))
                .collect();
            if !text.trim().is_empty() {
                parts.push(json!({ "type": "text", "text": text }));
            }
            json!(parts)
        };
        let (proc, sid) = {
            let mut st = lock(&self.st);
            let sid = match sid {
                Some(id) => {
                    self.ensure(&mut st, &id)?;
                    id
                }
                None => {
                    let dir = self.check_cwd(cwd.as_deref().unwrap_or_default())?;
                    let id = uuid::Uuid::new_v4().to_string();
                    let title = history::clip(&text, 40);
                    let mut s = Sess::new(id.clone(), dir.display().to_string(), title, false, true);
                    let last = st.saved.last.clone();
                    s.apply(&last);
                    if let Some(m) = prefs.model {
                        s.model_choice = Some(m).filter(|m| !m.is_empty() && m != "default");
                    }
                    if let Some(m) = prefs.mode {
                        s.mode = check_mode(&m)?;
                    }
                    if let Some(e) = prefs.effort {
                        s.effort = check_effort(&e)?;
                    }
                    let p = s.saved();
                    st.sessions.insert(id.clone(), s);
                    self.remember(&mut st, &id, p);
                    id
                }
            };
            st.next_gen += 1;
            let gen = st.next_gen;
            let s = st.sessions.get_mut(&sid).unwrap();
            if s.proc.is_none() {
                let opts = SpawnOpts {
                    program: self.cfg.claude.clone(),
                    cwd: PathBuf::from(&s.cwd),
                    session_id: sid.clone(),
                    resume: s.started,
                    model: s.model_choice.clone().or_else(|| self.cfg.model.clone()).filter(|m| m != "default"),
                    permission_mode: Some(s.mode.clone()).filter(|m| m != "manual" && m != "default"),
                    effort: s.effort.clone(),
                };
                let (proc, rx) = ClaudeProc::spawn(&opts)?;
                s.proc = Some(proc.clone());
                s.gen = gen;
                s.started = true;
                s.error = None;
                let hub = self.clone();
                let id = sid.clone();
                tokio::spawn(async move { hub.listen(id, gen, rx).await });
                let p = proc.clone();
                let hub = self.clone();
                tokio::spawn(async move {
                    match p.request(json!({ "subtype": "initialize", "hooks": null })).await {
                        Ok(r) => hub.set_models(&r),
                        Err(e) => tracing::warn!("initialize: {e}"),
                    }
                });
            }
            let ev = s.push(json!({ "type": "user", "message": { "role": "user", "content": content }, "_kite": true }));
            s.turn = true;
            s.limit = None; // 发了新消息，之前的“额度用完”提示就不用了
            self.emit(ev);
            self.emit_summary(s);
            (s.proc.clone().unwrap(), sid)
        };
        if let Err(e) = proc.send_user(content).await {
            let mut st = lock(&self.st);
            if let Some(s) = st.sessions.get_mut(&sid) {
                s.turn = false;
                s.error = Some(format!("发送失败：{e}"));
                self.emit_summary(s);
            }
            return Err(e);
        }
        Ok(sid)
    }

    async fn listen(self: Arc<Self>, sid: String, gen: u64, mut rx: tokio::sync::mpsc::Receiver<Incoming>) {
        while let Some(inc) = rx.recv().await {
            if let Some((proc, rid)) = self.on_incoming(&sid, gen, inc) {
                let _ = proc.respond_error(&rid, "Kite 暂不支持这个请求").await;
            }
        }
    }

    /// 处理 claude 发来的一条。返回值：需要回绝的控制请求。
    fn on_incoming(&self, sid: &str, gen: u64, inc: Incoming) -> Option<(Arc<ClaudeProc>, String)> {
        let mut st = lock(&self.st);
        let s = st.sessions.get_mut(sid)?;
        if s.gen != gen {
            return None;
        }
        match inc {
            Incoming::Exited { code, stderr } => {
                s.proc = None;
                s.turn = false;
                // 之后如果别的程序接着这个会话写，从现在的末尾开始读（前面是我们自己写的，已经在 log 里）
                if let Some(p) = history::find(&self.cfg.projects, sid) {
                    let len = history::file_len(&p);
                    s.file = Some((p, len));
                }
                if !s.pending.is_empty() {
                    s.pending.clear();
                    let ev = s.push(json!({ "type": "kite_note", "text": "claude 进程已退出，没处理的请求已取消" }));
                    self.emit(ev);
                }
                if code != Some(0) {
                    let tail: String = stderr.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                    s.error = Some(if tail.is_empty() { format!("claude 退出了（代码 {code:?}）") } else { tail });
                }
                self.emit_summary(s);
            }
            Incoming::Message(m) => {
                let main = m["parent_tool_use_id"].is_null();
                match m["type"].as_str().unwrap_or_default() {
                    "control_request" => {
                        if m["request"]["subtype"] == "can_use_tool" {
                            s.preview = describe(&m);
                            let mut p = m.clone();
                            p["_at"] = json!(now());
                            s.pending.push(p);
                            let ev = s.push(m);
                            self.emit(ev);
                            self.emit_summary(s);
                        } else {
                            let rid = m["request_id"].as_str().unwrap_or_default().to_string();
                            return s.proc.clone().map(|p| (p, rid));
                        }
                    }
                    "assistant" if main => {
                        let t = history::assistant_text(&m["message"]["content"]);
                        if !t.is_empty() {
                            s.preview = history::clip(&t, 120);
                        }
                        if let Some(n) = context_tokens(&m) {
                            s.ctx_used = Some(n);
                        }
                        if let Some(model) = m["message"]["model"].as_str().filter(|x| !x.starts_with('<')) {
                            s.model = Some(model.to_string());
                        }
                        let ev = s.push(m);
                        self.emit(ev);
                        self.emit_summary(s);
                    }
                    // isSynthetic：claude 自己塞进对话的"用户消息"（技能正文、斜杠命令展开、hook 补充的上下文），不是你发的，不存也不转发
                    "user" if main && m["isSynthetic"] != true && m["isMeta"] != true => {
                        let ev = s.push(m);
                        self.emit(ev);
                    }
                    "result" => {
                        s.turn = false;
                        if let Some(w) = m["modelUsage"].as_object().and_then(|o| o.values().filter_map(|u| u["contextWindow"].as_u64()).max()) {
                            s.ctx_window = Some(w);
                        }
                        let slim = json!({ "type": "result", "subtype": m["subtype"], "is_error": m["is_error"],
                                           "duration_ms": m["duration_ms"], "total_cost_usd": m["total_cost_usd"] });
                        let ev = s.push(slim);
                        self.emit(ev);
                        self.emit_summary(s);
                    }
                    "system" if m["subtype"] == "init" => {
                        if let Some(model) = m["model"].as_str() {
                            s.model = Some(model.to_string());
                        }
                        if let Some(mode) = m["permissionMode"].as_str() {
                            s.mode = normalize_mode(mode);
                        }
                        self.emit_summary(s);
                    }
                    "rate_limit_event" => {
                        let info = &m["rate_limit_info"];
                        if info["status"] == "rejected" {
                            let resets_at = info["resetsAt"].as_u64().unwrap_or(0);
                            let kind = info["rateLimitType"].as_str().unwrap_or_default().to_string();
                            // 已经选过自动继续的话保留选择（同一次用完可能收到好几条）
                            let keep = s.limit.as_ref().filter(|l| l.resets_at == resets_at).cloned();
                            s.limit = Some(keep.unwrap_or(Limit { resets_at, kind, auto: false, timer: 0 }));
                            s.preview = "额度用完了，等恢复".into();
                            self.emit_summary(s);
                        }
                        self.emit(json!({ "t": "rate", "info": info }));
                    }
                    _ => {}
                }
            }
        }
        None
    }

    /// 答复审批或提问
    pub async fn answer(&self, sid: &str, request_id: &str, allow: bool, always: bool, updated_input: Option<Value>, message: Option<String>) -> Result<()> {
        let (proc, resp) = {
            let mut st = lock(&self.st);
            let s = st.sessions.get_mut(sid).ok_or_else(|| anyhow!("没有这个会话"))?;
            let i = s.pending.iter().position(|p| p["request_id"] == request_id).ok_or_else(|| anyhow!("这个请求已经处理过了"))?;
            let proc = s.proc.clone().ok_or_else(|| anyhow!("claude 进程已退出"))?;
            let req = s.pending.remove(i);
            let resp = decision(&req, allow, always, updated_input, message);
            let ev = s.push(json!({ "type": "kite_answer", "request_id": request_id, "behavior": resp["behavior"], "always": always }));
            if s.pending.is_empty() {
                s.preview = if allow { "继续干活…".into() } else { "已拒绝".into() };
            } else {
                s.preview = describe(&s.pending[0]);
            }
            self.emit(ev);
            self.emit_summary(s);
            (proc, resp)
        };
        proc.respond(request_id, resp).await
    }

    fn set_models(&self, init: &Value) {
        let Some(list) = init["models"].as_array() else { return };
        let models: Vec<Value> = list
            .iter()
            .map(|m| json!({ "value": m["value"], "name": m["displayName"], "description": m["description"],
                             "efforts": if m["supportsEffort"] == true { m["supportedEffortLevels"].clone() } else { json!([]) } }))
            .collect();
        let changed = {
            let mut st = lock(&self.st);
            let changed = st.models != models;
            st.models = models.clone();
            changed
        };
        if changed {
            self.emit(json!({ "t": "models", "models": models }));
        }
    }

    /// 启动时问一次 claude 有哪些模型可选（起一个不落盘的进程，只做 initialize）
    pub async fn load_models(self: Arc<Self>) {
        let dir = std::env::temp_dir().join("kite-usage");
        let _ = std::fs::create_dir_all(&dir);
        let opts = SpawnOpts { program: self.cfg.claude.clone(), cwd: dir, session_id: uuid::Uuid::new_v4().to_string(), resume: false, model: None, permission_mode: None, effort: None };
        let Ok((p, _rx)) = ClaudeProc::spawn_with(&opts, &["--no-session-persistence"]) else { return };
        match p.request(json!({ "subtype": "initialize", "hooks": null })).await {
            Ok(r) => self.set_models(&r),
            Err(e) => tracing::warn!("读取模型列表失败：{e}"),
        }
        p.kill();
    }

    /// 换模型或权限模式。进程在跑就立刻生效，不在就等下次启动时带上。
    pub async fn configure(&self, sid: &str, prefs: Prefs) -> Result<()> {
        let Prefs { model, mode, effort } = prefs;
        let mode = mode.map(|m| check_mode(&m)).transpose()?;
        let effort = effort.map(|e| check_effort(&e)).transpose()?;
        let proc = {
            let mut st = lock(&self.st);
            self.ensure(&mut st, sid)?;
            let s = st.sessions.get_mut(sid).unwrap();
            if let Some(m) = &model {
                s.model_choice = Some(m.clone()).filter(|m| !m.is_empty() && m != "default");
            }
            if let Some(m) = &mode {
                s.mode = m.clone();
            }
            if let Some(e) = &effort {
                s.effort = e.clone();
            }
            self.emit_summary(s);
            let (p, proc) = (s.saved(), s.proc.clone());
            self.remember(&mut st, sid, p);
            proc
        };
        if let Some(p) = proc {
            if let Some(m) = model {
                let v = if m.is_empty() || m == "default" { Value::Null } else { json!(m) };
                p.request(json!({ "subtype": "set_model", "model": v })).await?;
            }
            if let Some(m) = mode {
                p.request(json!({ "subtype": "set_permission_mode", "mode": wire_mode(&m) })).await?;
            }
            if let Some(e) = effort {
                // null = 恢复模型默认
                p.request(json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": e } })).await?;
            }
        }
        Ok(())
    }

    /// 记下这个会话的选择，并把它当作“最近一次的选择”（新会话默认用）。
    /// “全部允许”只记在这个会话上，不会变成新会话的默认，免得哪天忘了它还开着。
    fn remember(&self, st: &mut Inner, sid: &str, p: Saved) {
        st.saved.sessions.insert(sid.to_string(), p.clone());
        let mut last = p;
        if last.mode.as_deref() == Some("bypassPermissions") {
            last.mode = st.saved.last.mode.clone();
        }
        let changed = st.saved.last != last;
        st.saved.last = last;
        if let Err(e) = std::fs::create_dir_all(&self.cfg.data)
            .and_then(|_| std::fs::write(self.cfg.data.join("prefs.json"), serde_json::to_vec_pretty(&st.saved).unwrap_or_default()))
        {
            tracing::warn!("保存选择失败：{e}");
        }
        if changed {
            self.emit(json!({ "t": "defaults", "defaults": st.saved.last }));
        }
    }

    /// 额度用完后：选择恢复后是否自动继续。`dismiss` = 不继续，并收起提示。
    pub fn set_limit_auto(self: &Arc<Self>, sid: &str, auto: bool, dismiss: bool) -> Result<()> {
        let mut st = lock(&self.st);
        st.next_timer += 1;
        let timer = st.next_timer;
        let s = st.sessions.get_mut(sid).ok_or_else(|| anyhow!("没有这个会话"))?;
        if dismiss {
            s.limit = None;
            self.emit_summary(s);
            return Ok(());
        }
        let l = s.limit.as_mut().ok_or_else(|| anyhow!("这个会话没有在等额度"))?;
        l.auto = auto;
        l.timer = timer;
        let resets_at = l.resets_at;
        self.emit_summary(s);
        if auto {
            let hub = self.clone();
            let sid = sid.to_string();
            tokio::spawn(async move {
                // 恢复时间再多等 30 秒，免得刚好卡在边上又被拒
                let wait = resets_at.saturating_sub(history::millis(SystemTime::now()) / 1000) + 30;
                tokio::time::sleep(Duration::from_secs(wait)).await;
                hub.auto_continue(&sid, timer).await;
            });
        }
        Ok(())
    }

    async fn auto_continue(self: &Arc<Self>, sid: &str, timer: u64) {
        let go = {
            let mut st = lock(&self.st);
            match st.sessions.get_mut(sid) {
                Some(s) if s.limit.as_ref().is_some_and(|l| l.auto && l.timer == timer) => {
                    s.limit = None;
                    true
                }
                _ => false,
            }
        };
        if go {
            if let Err(e) = self.send(Some(sid.to_string()), None, CONTINUE_TEXT.into(), Vec::new(), Prefs::default()).await {
                tracing::warn!("自动继续失败：{e}");
            }
        }
    }

    fn proc_of(&self, sid: &str) -> Option<Arc<ClaudeProc>> {
        lock(&self.st).sessions.get(sid).and_then(|s| s.proc.clone())
    }

    /// 立即结束这个会话的 claude 进程（会话记录还在，再发消息会接着）
    pub fn stop(&self, sid: &str) -> Result<()> {
        self.proc_of(sid).ok_or_else(|| anyhow!("这个会话没在运行"))?.kill();
        Ok(())
    }

    pub async fn interrupt(&self, sid: &str) -> Result<()> {
        let p = self.proc_of(sid).ok_or_else(|| anyhow!("这个会话没在运行"))?;
        p.request(json!({ "subtype": "interrupt" })).await.map(|_| ())
    }

    /// 上下文用量：进程在就问 claude（和 /context 同一份数据），不在就用最后一次的估算
    pub async fn context(&self, sid: &str) -> Result<Value> {
        if let Some(p) = self.proc_of(sid) {
            if let Ok(v) = p.request(json!({ "subtype": "get_context_usage", "detail": "summary" })).await {
                return Ok(v);
            }
        }
        let st = lock(&self.st);
        let s = st.sessions.get(sid).ok_or_else(|| anyhow!("没有这个会话"))?;
        Ok(json!({ "totalTokens": s.ctx_used, "maxTokens": s.ctx_window, "categories": [], "estimate": true }))
    }

    /// 根目录下可以开会话的子目录，最近改过的在前
    pub fn dirs(&self) -> Value {
        let mut v: Vec<(SystemTime, String, String)> = std::fs::read_dir(&self.cfg.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    return None;
                }
                let m = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                Some((m, name, e.path().display().to_string()))
            })
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        json!({ "t": "dirs", "root": self.cfg.root, "dirs": v.into_iter().map(|(_, n, p)| json!({ "name": n, "path": p })).collect::<Vec<_>>() })
    }

    /// 在根目录下新建一个文件夹，返回新的目录列表（带上 `created`）
    pub fn mkdir(&self, name: &str) -> Result<Value> {
        let name = check_dir_name(name)?;
        let p = self.cfg.root.join(&name);
        if p.exists() {
            bail!("已经有叫“{name}”的文件夹了");
        }
        std::fs::create_dir(&p).with_context(|| format!("新建文件夹失败：{}", p.display()))?;
        let mut v = self.dirs();
        v["created"] = json!(p.display().to_string());
        Ok(v)
    }

    /// 给会话改名。空名字 = 恢复成自动生成的标题。名字存在 Kite 的数据目录，不改 claude 的记录。
    pub fn rename(&self, sid: &str, title: &str) -> Result<()> {
        let t = history::clip(title, 80);
        let mut st = lock(&self.st);
        if t.is_empty() {
            st.titles.remove(sid);
        } else {
            st.titles.insert(sid.to_string(), t.clone());
        }
        std::fs::create_dir_all(&self.cfg.data)?;
        std::fs::write(self.cfg.data.join("titles.json"), serde_json::to_vec_pretty(&st.titles)?)?;
        let fallback = st.history.as_ref().and_then(|(_, l)| l.iter().find(|m| m.id == sid).map(|m| m.title.clone()));
        if let Some(s) = st.sessions.get_mut(sid) {
            if !t.is_empty() {
                s.title = t;
            } else if let Some(f) = fallback {
                s.title = f;
            }
            self.emit_summary(s);
        } else {
            st.history = None; // 下次快照重新读，带上新名字
            drop(st);
            self.emit(self.snapshot());
        }
        Ok(())
    }

    /// 每秒看一眼：Kite 没在跑、但有网页打开过的会话，别的程序有没有往记录里写新东西
    async fn watch_loop(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            let todo: Vec<(String, PathBuf, u64)> = lock(&self.st)
                .sessions
                .values()
                .filter(|s| s.proc.is_none() && s.loaded)
                .filter_map(|s| s.file.as_ref().map(|(p, pos)| (s.id.clone(), p.clone(), *pos)))
                .collect();
            for (sid, path, pos) in todo {
                let (msgs, new_pos) = if history::file_len(&path) > pos { history::read_from(&path, pos) } else { (Vec::new(), pos) };
                let mut st = lock(&self.st);
                let Some(s) = st.sessions.get_mut(&sid) else { continue };
                if s.proc.is_some() || s.file.as_ref().map(|f| f.1) != Some(pos) {
                    continue; // 这期间 Kite 自己接手了
                }
                let before = s.state();
                s.file = Some((path, new_pos));
                if !msgs.is_empty() {
                    s.ext_last = Some(Instant::now());
                    for m in msgs {
                        if m["type"] == "assistant" {
                            let t = history::assistant_text(&m["message"]["content"]);
                            if !t.is_empty() {
                                s.preview = history::clip(&t, 120);
                            }
                            if let Some(n) = context_tokens(&m) {
                                s.ctx_used = Some(n);
                            }
                        }
                        let ev = s.push(m);
                        self.emit(ev);
                    }
                    self.emit_summary(s);
                } else if s.state() != before {
                    self.emit_summary(s);
                }
            }
        }
    }

    async fn reap_loop(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let idle: Vec<Arc<ClaudeProc>> = lock(&self.st)
                .sessions
                .values()
                .filter(|s| s.proc.is_some() && !s.turn && s.pending.is_empty() && s.last_active.elapsed() > self.cfg.idle)
                .filter_map(|s| s.proc.clone())
                .collect();
            for p in idle {
                p.close().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(tool: &str, input: Value) -> Value {
        json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "can_use_tool", "tool_name": tool, "input": input,
            "permission_suggestions": [ { "type": "addRules", "rules": [{ "toolName": tool }], "behavior": "allow", "destination": "localSettings" },
                                        { "type": "setMode", "mode": "acceptEdits", "destination": "session" } ] } })
    }

    #[test]
    fn describes_pending_requests() {
        assert_eq!(describe(&req("Bash", json!({ "command": "cargo build" }))), "想运行 cargo build");
        assert_eq!(describe(&req("AskUserQuestion", json!({ "questions": [{ "question": "放哪？" }] }))), "问你：放哪？");
        assert_eq!(describe(&req("Write", json!({ "file_path": "a.rs" }))), "想修改 a.rs");
        assert_eq!(describe(&req("WebFetch", json!({}))), "想使用 WebFetch");
    }

    #[test]
    fn allow_echoes_input_and_always_scopes_rules_to_session() {
        let r = req("Bash", json!({ "command": "ls" }));
        let d = decision(&r, true, false, None, None);
        assert_eq!(d["behavior"], "allow");
        assert_eq!(d["updatedInput"]["command"], "ls");
        assert!(d.get("updatedPermissions").is_none());
        let d = decision(&r, true, true, None, None);
        let perms = d["updatedPermissions"].as_array().unwrap();
        assert_eq!(perms.len(), 1, "setMode 不跟着带过去");
        assert_eq!(perms[0]["destination"], "session");
    }

    #[test]
    fn deny_always_has_a_message() {
        let r = req("Bash", json!({}));
        assert_eq!(decision(&r, false, false, None, Some("  ".into()))["message"], "用户拒绝了这次操作");
        assert_eq!(decision(&r, false, false, None, Some("换个做法".into()))["message"], "换个做法");
    }

    #[test]
    fn answers_go_back_with_updated_input() {
        let r = req("AskUserQuestion", json!({ "questions": [] }));
        let d = decision(&r, true, false, Some(json!({ "questions": [], "answers": { "放哪？": "Cookie" } })), None);
        assert_eq!(d["updatedInput"]["answers"]["放哪？"], "Cookie");
    }

    #[test]
    fn context_tokens_skip_synthetic() {
        let m = json!({ "message": { "model": "claude-x", "usage": { "input_tokens": 2, "cache_creation_input_tokens": 466, "cache_read_input_tokens": 36073 } } });
        assert_eq!(context_tokens(&m), Some(36541));
        let m = json!({ "message": { "model": "<synthetic>", "usage": { "input_tokens": 0 } } });
        assert_eq!(context_tokens(&m), None);
    }

    #[test]
    fn modes_are_checked() {
        assert_eq!(check_mode("default").unwrap(), "manual");
        assert_eq!(check_mode("acceptEdits").unwrap(), "acceptEdits");
        assert_eq!(check_mode("bypassPermissions").unwrap(), "bypassPermissions");
        assert!(check_mode("dontAsk").is_err());
        assert_eq!(wire_mode("manual"), "default");
        assert_eq!(wire_mode("plan"), "plan");
    }

    #[test]
    fn dir_names_are_checked() {
        assert_eq!(check_dir_name("  新项目 ").unwrap(), "新项目");
        for bad in ["", "  ", "..", ".git", "a/b", "a\\b", "../x", "a\nb"] {
            assert!(check_dir_name(bad).is_err(), "{bad:?} 应该被拒绝");
        }
    }

    #[test]
    fn mkdir_creates_under_root_only() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let hub = Hub::new(Config { claude: "claude".into(), root: root.path().into(), projects: root.path().join("p"), idle: Duration::from_secs(60), model: None, data: root.path().join("data") });
        let v = hub.mkdir("demo").unwrap();
        assert!(root.path().join("demo").is_dir());
        assert!(v["created"].as_str().unwrap().ends_with("/demo"));
        assert_eq!(v["dirs"][0]["name"], "demo");
        assert!(hub.mkdir("demo").is_err(), "同名不能重复建");
        assert!(hub.mkdir("../escape").is_err());
    }

    #[test]
    fn efforts_are_checked() {
        assert_eq!(check_effort("xhigh").unwrap().as_deref(), Some("xhigh"));
        assert_eq!(check_effort("default").unwrap(), None);
        assert!(check_effort("bogus").is_err());
    }

    #[test]
    fn rejected_rate_limit_marks_the_session() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let hub = Hub::new(Config { claude: "claude".into(), root: root.path().into(), projects: root.path().join("p"), idle: Duration::from_secs(60), model: None, data: root.path().join("data") });
        lock(&hub.st).sessions.insert("s".into(), Sess::new("s".into(), "/w".into(), "t".into(), true, true));
        let ev = |status: &str| Incoming::Message(json!({ "type": "rate_limit_event", "rate_limit_info": { "status": status, "resetsAt": 1800000000u64, "rateLimitType": "five_hour" } }));
        hub.on_incoming("s", 0, ev("allowed"));
        assert!(lock(&hub.st).sessions["s"].limit.is_none());
        hub.on_incoming("s", 0, ev("rejected"));
        let sum = lock(&hub.st).sessions["s"].summary();
        assert_eq!(sum["limit"]["resets_at"], 1800000000u64);
        assert_eq!(sum["limit"]["auto"], false);
        hub.set_limit_auto("s", true, false).unwrap();
        assert_eq!(lock(&hub.st).sessions["s"].summary()["limit"]["auto"], true);
        // 同一次用完又来一条：不丢掉“自动继续”的选择
        hub.on_incoming("s", 0, ev("rejected"));
        assert_eq!(lock(&hub.st).sessions["s"].summary()["limit"]["auto"], true);
        hub.set_limit_auto("s", false, true).unwrap();
        assert!(lock(&hub.st).sessions["s"].limit.is_none());
    }

    #[test]
    fn rename_persists_and_external_activity_counts_as_running() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let cfg = || Config { claude: "claude".into(), root: root.path().into(), projects: root.path().join("p"), idle: Duration::from_secs(60), model: None, data: root.path().join("data") };
        let hub = Hub::new(cfg());
        lock(&hub.st).sessions.insert("s".into(), Sess::new("s".into(), "/w".into(), "旧名字".into(), true, true));
        hub.rename("s", "  新名字 ").unwrap();
        assert_eq!(lock(&hub.st).sessions["s"].title, "新名字");
        let again = Hub::new(cfg());
        assert_eq!(lock(&again.st).titles["s"], "新名字", "重启后还在");

        let mut s = Sess::new("e".into(), "/w".into(), "t".into(), true, true);
        s.log.push(json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use" }] } }));
        assert_eq!(s.state(), "idle", "没动静过不算");
        s.ext_last = Some(Instant::now());
        assert_eq!(s.state(), "running", "工具还没结果");
        s.log.push(json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "好了" }] } }));
        assert_eq!(s.state(), "idle", "最后是回答");
    }

    #[test]
    fn choices_are_remembered_per_session_and_as_default() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let cfg = || Config { claude: "claude".into(), root: root.path().into(), projects: root.path().join("p"), idle: Duration::from_secs(60), model: None, data: root.path().join("data") };
        let hub = Hub::new(cfg());
        lock(&hub.st).sessions.insert("a".into(), Sess::new("a".into(), "/w".into(), "t".into(), true, true));
        rt.block_on(hub.configure("a", Prefs { model: Some("opus".into()), mode: Some("acceptEdits".into()), effort: Some("high".into()) })).unwrap();
        rt.block_on(hub.configure("a", Prefs { mode: Some("bypassPermissions".into()), ..Default::default() })).unwrap();
        let again = Hub::new(cfg());
        let st = lock(&again.st);
        let a = &st.saved.sessions["a"];
        assert_eq!((a.model.as_deref(), a.mode.as_deref(), a.effort.as_deref()), (Some("opus"), Some("bypassPermissions"), Some("high")));
        assert_eq!(st.saved.last.mode.as_deref(), Some("acceptEdits"), "全部允许不当默认");
        assert_eq!(st.saved.last.model.as_deref(), Some("opus"));
        let mut s = Sess::new("b".into(), "/w".into(), "t".into(), true, true);
        s.apply(&st.saved.last);
        assert_eq!((s.model_choice.as_deref(), s.mode.as_str(), s.effort.as_deref()), (Some("opus"), "acceptEdits", Some("high")));
    }

    #[test]
    fn open_sends_the_last_page_and_older_pages_on_demand() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let hub = Hub::new(Config { claude: "claude".into(), root: dir.path().into(), projects: dir.path().join("p"), idle: Duration::from_secs(60), model: None, data: dir.path().join("d") });
        {
            let mut st = lock(&hub.st);
            let mut s = Sess::new("s1".into(), "/w".into(), String::new(), false, true);
            for i in 0..(PAGE + 50) {
                s.push(json!({ "type": "user", "message": { "role": "user", "content": format!("第 {i} 条") } }));
            }
            st.sessions.insert("s1".into(), s);
        }
        let h = hub.open("s1", None, None).unwrap();
        assert_eq!(h["start"], 50);
        assert_eq!(h["msgs"].as_array().unwrap().len(), PAGE);
        assert_eq!(h["msgs"][0]["_seq"], 51);
        // 往上翻：拿到前面剩下的 50 条
        let o = hub.older("s1", 51, slim::epoch()).unwrap();
        assert_eq!(o["start"], 0);
        assert_eq!(o["msgs"].as_array().unwrap().len(), 50);
        assert_eq!(o["msgs"][49]["_seq"], 50);
        // 手里已经有到 240 条：只补后面 10 条
        let d = hub.open("s1", Some(240), Some(slim::epoch())).unwrap();
        assert_eq!(d["since"], 240);
        assert_eq!(d["msgs"].as_array().unwrap().len(), 10);
        // agent 重启过（epoch 不同）：从最后一页重来
        let r = hub.open("s1", Some(240), Some(1)).unwrap();
        assert_eq!(r["since"], 0);
        assert_eq!(r["start"], 50);
    }

    #[test]
    fn state_priority() {
        let mut s = Sess::new("a".into(), "/".into(), "t".into(), false, true);
        assert_eq!(s.state(), "idle");
        s.turn = true;
        assert_eq!(s.state(), "running");
        s.pending.push(json!({}));
        assert_eq!(s.state(), "waiting");
        let ev = s.push(json!({ "type": "user" }));
        assert_eq!(ev["m"]["_seq"], 1);
    }
}
