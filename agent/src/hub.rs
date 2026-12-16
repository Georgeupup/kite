//! 会话中枢：所有会话的状态都在这里，网页只是看它、给它发指令。
//!
//! 每个会话最多一个 claude 进程，第一次发消息时启动（新会话用 `--session-id`，旧会话用 `--resume`），
//! 空闲太久就关掉，下次发消息再接上。会话的状态只有三种：
//! - `waiting`：有审批或提问等你答复（claude 的 `can_use_tool` 请求挂着）；
//! - `running`：发出的消息还没等到这一回合的 `result`；
//! - `idle`：其他时候。
//!
//! 所有变化都通过广播发给连着的网页：`session`（会话摘要）、`msg`（对话里多了一条）、`rate`（额度状态变了）。
//!
//! 电脑共享给朋友时（见 spaces.rs），每个会话属于一个空间，网页只收到自己空间的变化。
//! 广播默认只发给主人：要发给成员的事件带 `_to`（空间名，`*` = 所有人），[`Hub::emit`] 发之前把它拿掉。
//! 这样漏标的事件最多是成员收不到，不会被别人看到。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::accounts::{self, Accounts};
use crate::claude::{ClaudeProc, Incoming, SpawnOpts};
use crate::history::{self, context_tokens, Meta};
use crate::settings::Settings;
use crate::slim;
use crate::spaces::{self, Space, Spaces};
use crate::usage::Usage;
use crate::warmup::{self, Plan};

pub struct Config {
    pub claude: PathBuf,
    /// 主人和共享成员各自的根目录、对话记录目录
    pub spaces: Arc<Spaces>,
    /// 空闲多久关掉 claude 进程
    pub idle: Duration,
    pub model: Option<String>,
    /// Kite 自己的数据目录（会话改名存在这里）
    pub data: PathBuf,
    pub accounts: Arc<Accounts>,
}

pub struct Hub {
    cfg: Config,
    st: Mutex<Inner>,
    tx: broadcast::Sender<Ev>,
    pub usage: Usage,
    /// 给共享的朋友生成 Claude 令牌（`claude setup-token`）
    pub token_flow: crate::token_flow::TokenFlow,
}

/// 广播的一条变化，`to` 是发给哪个空间（`*` = 所有人）
#[derive(Clone)]
pub struct Ev {
    pub to: Arc<str>,
    pub body: Arc<str>,
}

impl Ev {
    pub fn for_space(&self, space: &str) -> bool {
        &*self.to == "*" || &*self.to == space
    }
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Sess>,
    /// 每个空间最近读到的历史会话列表
    history: HashMap<String, (Instant, Vec<Meta>)>,
    next_gen: u64,
    /// claude 提供的可选模型（initialize 的 `models`）
    models: Vec<Value>,
    /// 自动继续定时器的编号：改了选择就作废旧的定时器
    next_timer: u64,
    /// 你给会话改的名字（会话 ID → 名字），存在数据目录的 titles.json
    titles: HashMap<String, String>,
    /// 每个会话选过的模型、权限模式、强度，以及最近一次的选择（新会话默认用它），存在 prefs.json
    saved: SavedPrefs,
    /// 设置页里的选项，存在 settings.json
    settings: Settings,
    /// 定时触发对话：每个账号最近一次的结果（账号 ID → `{at, result, resets_at, error}`），只在内存里
    warmup: HashMap<String, Value>,
    /// 定时触发时窗口还开着：账号 ID → 窗口重置后什么时候再唤醒（存在 warmup-wakes.json）
    warmup_wake: warmup::Wakes,
    /// 上下文上限（存在 ctx-windows.json）
    windows: Windows,
}

/// 上下文上限只有 claude 跑完一轮的 `result` 里才有，对话记录里没有，所以见到就记下来：
/// 按会话记（设置里的上下文长度改过也准），再按模型记一份，给没在 Kite 里跑过的会话估个上限
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Windows {
    #[serde(default)]
    sessions: HashMap<String, u64>,
    #[serde(default)]
    models: HashMap<String, u64>,
}

impl Windows {
    fn get(&self, sid: &str, model: Option<&str>) -> Option<u64> {
        self.sessions.get(sid).or_else(|| model.and_then(|m| self.models.get(m))).copied()
    }

    /// 记一次，返回有没有变（变了才要写盘）
    fn record(&mut self, sid: &str, model: Option<&str>, w: u64) -> bool {
        let mut changed = self.sessions.insert(sid.to_string(), w) != Some(w);
        if let Some(m) = model {
            changed |= self.models.insert(m.to_string(), w) != Some(w);
        }
        changed
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Saved {
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,
    /// 用哪个 Claude 账号（见 accounts.rs）
    #[serde(default)]
    pub account: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct SavedPrefs {
    #[serde(default)]
    sessions: HashMap<String, Saved>,
    #[serde(default)]
    last: Saved,
    /// 共享成员各自最近一次的选择（主人的是 `last`）
    #[serde(default)]
    last_by: HashMap<String, Saved>,
}

impl SavedPrefs {
    fn last_of(&self, space: &str) -> Saved {
        if space == spaces::OWNER { self.last.clone() } else { self.last_by.get(space).cloned().unwrap_or_default() }
    }
}

impl Sess {
    fn apply(&mut self, p: &Saved) {
        self.model_choice = p.model.clone();
        if let Some(m) = p.mode.as_deref().and_then(|m| check_mode(m).ok()) {
            self.mode = m;
        }
        self.effort = p.effort.as_deref().and_then(|e| check_effort(e).ok().flatten());
        self.account = p.account.clone().unwrap_or_else(|| accounts::DEFAULT.into());
    }
    fn saved(&self) -> Saved {
        Saved { model: self.model_choice.clone(), mode: Some(self.mode.clone()), effort: self.effort.clone(), account: Some(self.account.clone()) }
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
    /// 只在新建会话时用；已有的会话换账号走 [`Hub::switch_account`]
    pub account: Option<String>,
}

impl Prefs {
    pub fn from_cmd(cmd: &Value) -> Self {
        let s = |k: &str| cmd[k].as_str().map(String::from);
        Self { model: s("model"), mode: s("mode"), effort: s("effort"), account: s("account") }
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
/// 额度用完、换了账号之后自动发的那句话
pub const SWITCHED_TEXT: &str = "刚才的账号额度用完了，现在换了一个账号。请接着刚才没完成的任务继续。";

struct Sess {
    /// 属于谁（主人或某个共享成员）
    space: Arc<Space>,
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
    /// 这一轮从什么时候开始干活（毫秒），网页据此显示“已经干了多久”
    turn_at: u64,
    last_active: Instant,
    /// claude 报告的实际模型（如 claude-opus-5-5）
    model: Option<String>,
    /// 你选的模型（别名，如 opus / sonnet；None = claude 默认）
    model_choice: Option<String>,
    /// 权限模式：manual / acceptEdits / plan / auto / bypassPermissions
    mode: String,
    /// 思考强度（None = 模型默认）
    effort: Option<String>,
    /// 用哪个 Claude 账号
    account: String,
    /// 正在换账号：旧进程还没停干净，先别起新的
    switching: bool,
    /// 额度用完了：什么时候恢复、恢复后要不要自动继续
    limit: Option<Limit>,
    /// 会话记录文件和已经读到的位置：Kite 没在跑它时，接着读别的程序写进来的内容
    file: Option<(PathBuf, u64)>,
    /// 别的程序最后一次往记录里写东西的时间
    ext_last: Option<Instant>,
    ctx_used: Option<u64>,
    ctx_window: Option<u64>,
    error: Option<String>,
    /// 预测的下一句（设置里开了预测回复才有）
    suggestion: Option<String>,
}

impl Sess {
    fn new(space: Arc<Space>, id: String, cwd: String, title: String, started: bool, loaded: bool) -> Self {
        Self {
            space,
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
            turn_at: 0,
            last_active: Instant::now(),
            model: None,
            model_choice: None,
            mode: "manual".into(),
            effort: None,
            account: accounts::DEFAULT.into(),
            switching: false,
            limit: None,
            file: None,
            ext_last: None,
            ctx_used: None,
            ctx_window: None,
            error: None,
            suggestion: None,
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
            "turn_at": self.turn.then_some(self.turn_at),
            "model_choice": self.model_choice, "mode": self.mode, "effort": self.effort, "account": self.account,
            "limit": self.limit.as_ref().map(|l| json!({ "resets_at": l.resets_at, "kind": l.kind, "auto": l.auto })),
            "ctx": { "used": self.ctx_used, "window": self.ctx_window }, "error": self.error, "suggestion": self.suggestion,
            "pending": self.pending.iter().map(|p| { let r = &p["request"]; json!({
                "request_id": p["request_id"], "tool": r["tool_name"], "input": clip_input(&r["input"]),
                "title": r["title"], "description": r["description"], "at": p["_at"] }) }).collect::<Vec<_>>(),
        })
    }

    /// 记一条消息，返回要广播的事件
    fn push(&mut self, mut m: Value) -> Value {
        m["_seq"] = json!(self.log.len() + 1);
        // 只有真正的对话算“最后一次聊天”；提示、批准、结果这些不算
        if m["type"] == "user" || m["type"] == "assistant" {
            self.updated = history::ts_millis(&m).unwrap_or_else(now);
        }
        self.log.push(m.clone());
        self.last_active = Instant::now();
        json!({ "t": "msg", "sid": self.id, "m": slim::slim(&m, &self.id), "_to": self.space.name })
    }

    fn mine(&self, sp: &Space) -> bool {
        self.space.name == sp.name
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
impl Hub {
    pub fn new(cfg: Config) -> Arc<Self> {
        let (tx, _) = broadcast::channel(1024);
        let usage = Usage::new(cfg.claude.clone());
        let token_flow = crate::token_flow::TokenFlow::new(cfg.claude.clone());
        let titles = std::fs::read_to_string(cfg.data.join("titles.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let saved = std::fs::read_to_string(cfg.data.join("prefs.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let windows = std::fs::read_to_string(cfg.data.join("ctx-windows.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let settings = Settings::load(&cfg.data);
        let warmup_wake = warmup::load_wakes(&cfg.data);
        // 重启前约好的唤醒：网页上照样显示“等窗口重置后就发”
        let warmup = warmup_wake.iter().map(|(id, at)| (id.clone(), json!({ "at": now(), "result": "waiting", "resets_at": at.saturating_sub(30) }))).collect();
        let inner = Inner { titles, saved, settings, warmup, warmup_wake, windows, ..Default::default() };
        let hub = Arc::new(Self { cfg, st: Mutex::new(inner), tx, usage, token_flow });
        let h = hub.clone();
        tokio::spawn(async move { h.reap_loop().await });
        let h = hub.clone();
        tokio::spawn(async move { h.watch_loop().await });
        let h = hub.clone();
        tokio::spawn(async move { h.warmup_loop().await });
        hub
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Ev> {
        self.tx.subscribe()
    }

    pub fn spaces(&self) -> &Arc<Spaces> {
        &self.cfg.spaces
    }

    /// 广播。带 `_to` 的发给那个空间，没带的只发给主人
    fn emit(&self, mut ev: Value) {
        let to = ev.as_object_mut().and_then(|o| o.remove("_to")).and_then(|v| v.as_str().map(Arc::from)).unwrap_or_else(|| Arc::from(spaces::OWNER));
        let _ = self.tx.send(Ev { to, body: Arc::from(ev.to_string()) });
    }

    fn emit_summary(&self, s: &Sess) {
        self.emit(json!({ "t": "session", "session": s.summary(), "_to": s.space.name }));
    }

    /// 这个空间的会话（别人的会话当作不存在）
    fn sess<'a>(st: &'a mut Inner, sp: &Space, sid: &str) -> Result<&'a mut Sess> {
        st.sessions.get_mut(sid).filter(|s| s.mine(sp)).ok_or_else(|| anyhow!("没有这个会话"))
    }

    fn emit_snapshot(&self, sp: &Space) {
        let mut v = self.snapshot(sp);
        v["_to"] = json!(sp.name);
        self.emit(v);
    }

    /// 会话列表：这个空间里正在托管的 + 最近 7 天的历史，新的在前
    pub fn snapshot(&self, sp: &Space) -> Value {
        let mut st = lock(&self.st);
        let fresh = st.history.get(&sp.name).is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(5));
        if !fresh {
            let l = history::list(&sp.projects, Duration::from_secs(7 * 86400), 80);
            st.history.insert(sp.name.clone(), (Instant::now(), l));
        }
        let mut out: Vec<Value> = st.sessions.values().filter(|s| s.mine(sp)).map(Sess::summary).collect();
        for m in &st.history[&sp.name].1 {
            if !st.sessions.contains_key(&m.id) {
                let title = st.titles.get(&m.id).unwrap_or(&m.title);
                out.push(json!({ "id": m.id, "cwd": m.cwd, "title": title, "preview": m.preview, "updated": m.updated,
                                 "state": "idle", "live": false, "model": m.model,
                                 "ctx": { "used": m.ctx, "window": m.ctx.and(st.windows.get(&m.id, m.model.as_deref())) } }));
            }
        }
        out.sort_by_key(|s| std::cmp::Reverse(s["updated"].as_u64().unwrap_or(0)));
        let mut v = json!({ "t": "snapshot", "sessions": out, "root": sp.root, "models": st.models, "defaults": st.saved.last_of(&sp.name), "settings": st.settings,
                            "role": if sp.is_owner() { "owner" } else { "member" } });
        if sp.is_owner() {
            v["warmup"] = json!(st.warmup);
            v["friends"] = json!({ "dir": self.cfg.spaces.base(), "token": self.cfg.spaces.token().is_some() });
        }
        v
    }

    /// 打开一个会话：返回到目前为止的全部消息
    /// 打开会话，发回对话记录（瘦身过的）。网页手里已经有同一次运行（`epoch` 相同）的前 `since` 条时，只发后面的；
    /// 否则只发最后 [`PAGE`] 条（`start` = 前面还有几条），更早的往上翻时用 [`Hub::older`] 取
    pub fn open(&self, sp: &Arc<Space>, sid: &str, since: Option<u64>, epoch: Option<u64>) -> Result<Value> {
        let mut guard = lock(&self.st);
        self.ensure(&mut guard, sp, sid)?;
        let st = &mut *guard;
        let s = st.sessions.get_mut(sid).unwrap();
        if !s.loaded {
            s.loaded = true;
            if let Some(p) = history::find(&sp.projects, sid) {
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
                // 这次运行里还没见过它的回复：上下文用量从记录里补
                if s.ctx_used.is_none() {
                    let (used, model) = history::last_usage(&s.log);
                    s.ctx_used = used;
                    s.model = s.model.take().or(model);
                }
                if s.ctx_window.is_none() {
                    s.ctx_window = st.windows.get(sid, s.model.as_deref());
                }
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
    pub fn older(&self, sp: &Arc<Space>, sid: &str, before: u64, epoch: u64) -> Result<Value> {
        if epoch != slim::epoch() {
            return self.open(sp, sid, None, None);
        }
        let mut st = lock(&self.st);
        let s = Self::sess(&mut st, sp, sid)?;
        let end = (before.saturating_sub(1) as usize).min(s.log.len());
        let start = end.saturating_sub(PAGE);
        let msgs: Vec<Value> = s.log[start..end].iter().map(|m| slim::slim(m, sid)).collect();
        Ok(json!({ "t": "older", "sid": sid, "msgs": msgs, "start": start, "epoch": slim::epoch() }))
    }

    /// 对话里的一张图片（网页按 `/img/...` 地址来取）
    pub fn image(&self, sp: &Space, sid: &str, seq: usize, n: usize) -> Option<(String, Vec<u8>)> {
        let st = lock(&self.st);
        let m = st.sessions.get(sid).filter(|s| s.mine(sp))?.log.get(seq.checked_sub(1)?)?;
        slim::image(m, n)
    }

    /// 确保内存里有这个会话（从这个空间磁盘上的记录建一个）。别的空间的会话当作找不到
    fn ensure(&self, st: &mut Inner, sp: &Arc<Space>, sid: &str) -> Result<()> {
        if let Some(s) = st.sessions.get(sid) {
            return if s.mine(sp) { Ok(()) } else { Err(anyhow!("找不到会话 {sid}")) };
        }
        let path = history::find(&sp.projects, sid).ok_or_else(|| anyhow!("找不到会话 {sid}"))?;
        let cwd = history::cwd_of(&path).unwrap_or_default();
        let meta = st.history.get(&sp.name).and_then(|(_, l)| l.iter().find(|m| m.id == sid).cloned()).or_else(|| history::read_meta(&path));
        let title = st.titles.get(sid).cloned().or_else(|| meta.as_ref().map(|m| m.title.clone())).unwrap_or_default();
        let mut s = Sess::new(sp.clone(), sid.to_string(), cwd, title, true, false);
        // 这个会话以前选过就用它的，没选过就用最近一次的选择
        let p = st.saved.sessions.get(sid).cloned().unwrap_or_else(|| st.saved.last_of(&sp.name));
        s.apply(&p);
        if let Some(m) = meta {
            s.preview = m.preview;
            s.updated = m.updated;
            s.ctx_used = m.ctx;
            s.model = m.model;
        }
        s.ctx_window = st.windows.get(sid, s.model.as_deref());
        st.sessions.insert(sid.to_string(), s);
        Ok(())
    }

    /// 对话附件放哪：主人在 Kite 数据目录里，共享的成员在他家目录的 `.kite-attachments`（不在任何项目文件夹里）
    pub fn attach_dir(&self, sp: &Space) -> PathBuf {
        if sp.is_owner() {
            self.cfg.data.join("attachments")
        } else {
            sp.root.join(".kite-attachments")
        }
    }

    pub fn check_cwd(&self, sp: &Space, cwd: &str) -> Result<PathBuf> {
        let p = Path::new(cwd).canonicalize().with_context(|| format!("目录不存在：{cwd}"))?;
        let root = sp.root.canonicalize().context("根目录不存在")?;
        if !p.starts_with(&root) || !p.is_dir() {
            bail!("只能在 {} 下面开会话", root.display());
        }
        Ok(p)
    }

    /// 发消息。`sid` 为空时在 `cwd` 新开一个会话。返回会话 ID。
    pub async fn send(self: &Arc<Self>, sp: &Arc<Space>, sid: Option<String>, cwd: Option<String>, text: String, images: Vec<Value>, prefs: Prefs) -> Result<String> {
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
        // 新起的进程：先等 initialize 答复再发消息（消息先到的话 claude 会用默认设置初始化，预测回复就开不了）
        let mut init: Option<bool> = None;
        let (proc, sid) = {
            let mut st = lock(&self.st);
            let sid = match sid {
                Some(id) => {
                    self.ensure(&mut st, sp, &id)?;
                    id
                }
                None => {
                    let dir = self.check_cwd(sp, cwd.as_deref().unwrap_or_default())?;
                    let id = uuid::Uuid::new_v4().to_string();
                    let title = history::clip(&text, 40);
                    let mut s = Sess::new(sp.clone(), id.clone(), dir.display().to_string(), title, false, true);
                    let last = st.saved.last_of(&sp.name);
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
                    // 网页记着的账号后来删掉了：就用之前的默认。共享的成员只能用主人给的令牌
                    if let Some(a) = prefs.account.filter(|a| sp.is_owner() && self.cfg.accounts.exists(a)) {
                        s.account = a;
                    }
                    let p = s.saved();
                    st.sessions.insert(id.clone(), s);
                    self.remember(&mut st, &id, p);
                    id
                }
            };
            st.next_gen += 1;
            let gen = st.next_gen;
            let (env, suggest) = (st.settings.env(), st.settings.prompt_suggestions);
            let s = st.sessions.get_mut(&sid).unwrap();
            if s.switching {
                bail!("正在换账号，稍等一下再发");
            }
            if s.proc.is_none() {
                // 选过的账号后来删掉了：回到本机账号
                if !self.cfg.accounts.exists(&s.account) || !s.space.is_owner() {
                    s.account = accounts::DEFAULT.into();
                }
                let run_as = match &s.space.run_as {
                    Some(r) => {
                        let token = self.cfg.spaces.token().ok_or_else(|| anyhow!("电脑的主人还没在设置里填共享用的 Claude 令牌，暂时用不了"))?;
                        Some((r.clone(), token))
                    }
                    None => {
                        self.cfg.accounts.prepare(&s.account)?;
                        None
                    }
                };
                // 对话附件目录：先建好，claude 才能用 --add-dir 读它
                let attach = self.attach_dir(&s.space);
                let add_dirs = match crate::upload::ensure_dir(s.space.run_as.clone(), attach.clone()) {
                    Ok(()) => vec![attach],
                    Err(e) => {
                        tracing::warn!("附件目录 {} 建不了：{e:#}", attach.display());
                        Vec::new()
                    }
                };
                let opts = SpawnOpts {
                    add_dirs,
                    program: self.cfg.claude.clone(),
                    cwd: PathBuf::from(&s.cwd),
                    session_id: sid.clone(),
                    resume: s.started,
                    model: s.model_choice.clone().or_else(|| self.cfg.model.clone()).filter(|m| m != "default"),
                    permission_mode: Some(s.mode.clone()).filter(|m| m != "manual" && m != "default"),
                    effort: s.effort.clone(),
                    config_dir: if run_as.is_some() { None } else { self.cfg.accounts.dir(&s.account) },
                    env,
                    run_as,
                };
                // 预测回复要两处都开：设置里的 promptSuggestionEnabled，加上 initialize 的 promptSuggestions
                let extra: &[&str] = if suggest { &["--settings", r#"{"promptSuggestionEnabled":true}"#] } else { &[] };
                let (proc, rx) = ClaudeProc::spawn_with(&opts, extra)?;
                s.proc = Some(proc.clone());
                s.gen = gen;
                s.started = true;
                s.error = None;
                let hub = self.clone();
                let id = sid.clone();
                tokio::spawn(async move { hub.listen(id, gen, rx).await });
                init = Some(suggest);
            }
            let ev = s.push(json!({ "type": "user", "message": { "role": "user", "content": content }, "_kite": true }));
            if !s.turn {
                s.turn_at = now();
            }
            s.turn = true;
            s.suggestion = None;
            s.limit = None; // 发了新消息，之前的“额度用完”提示就不用了
            self.emit(ev);
            self.emit_summary(s);
            (s.proc.clone().unwrap(), sid)
        };
        if let Some(suggest) = init {
            match proc.request(json!({ "subtype": "initialize", "hooks": null, "promptSuggestions": suggest })).await {
                Ok(r) => self.set_models(&r),
                Err(e) => tracing::warn!("initialize: {e}"),
            }
        }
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
        let mut guard = lock(&self.st);
        let st = &mut *guard;
        let suggest_on = st.settings.prompt_suggestions;
        let s = st.sessions.get_mut(sid)?;
        if s.gen != gen {
            return None;
        }
        match inc {
            Incoming::Exited { code, stderr } => {
                s.proc = None;
                s.turn = false;
                // 之后如果别的程序接着这个会话写，从现在的末尾开始读（前面是我们自己写的，已经在 log 里）
                if let Some(p) = history::find(&s.space.projects, sid) {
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
                        // 共享的朋友用的是主人给的令牌：认证失败多半是令牌没填对或者被吊销了，给他一句看得懂的
                        let auth_failed = !s.space.is_owner() && t.contains("Failed to authenticate");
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
                        if auth_failed {
                            let ev = s.push(json!({ "type": "kite_note", "text": "电脑主人给的 Claude 令牌无效或者过期了，请让主人在 Kite 设置的“共享给朋友”里重新生成" }));
                            self.emit(ev);
                        }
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
                            if st.windows.record(sid, s.model.as_deref(), w) {
                                self.save_windows(&st.windows);
                            }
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
                    // 预测回复：claude 猜的下一句，网页显示在输入框上方
                    "prompt_suggestion" if suggest_on => {
                        let t = m["suggestion"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(|t| history::clip(t, 500));
                        if s.suggestion != t {
                            s.suggestion = t;
                            self.emit_summary(s);
                        }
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
                        self.emit(json!({ "t": "rate", "info": info, "account": s.account, "_to": s.space.name }));
                    }
                    _ => {}
                }
            }
        }
        None
    }

    /// 答复审批或提问
    #[allow(clippy::too_many_arguments)]
    pub async fn answer(&self, sp: &Space, sid: &str, request_id: &str, allow: bool, always: bool, updated_input: Option<Value>, message: Option<String>) -> Result<()> {
        let (proc, resp) = {
            let mut st = lock(&self.st);
            let s = Self::sess(&mut st, sp, sid)?;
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
            self.emit(json!({ "t": "models", "models": models, "_to": "*" }));
        }
    }

    /// 启动时问一次 claude 有哪些模型可选（起一个不落盘的进程，只做 initialize）
    pub async fn load_models(self: Arc<Self>) {
        let dir = std::env::temp_dir().join("kite-usage");
        let _ = std::fs::create_dir_all(&dir);
        let opts = SpawnOpts { program: self.cfg.claude.clone(), cwd: dir, session_id: uuid::Uuid::new_v4().to_string(), resume: false, model: None, permission_mode: None, effort: None, config_dir: None, env: Vec::new(), run_as: None, add_dirs: Vec::new() };
        let Ok((p, _rx)) = ClaudeProc::spawn_with(&opts, &["--no-session-persistence"]) else { return };
        match p.request(json!({ "subtype": "initialize", "hooks": null })).await {
            Ok(r) => self.set_models(&r),
            Err(e) => tracing::warn!("读取模型列表失败：{e}"),
        }
        p.kill();
    }

    /// 换模型或权限模式。进程在跑就立刻生效，不在就等下次启动时带上。
    pub async fn configure(&self, sp: &Arc<Space>, sid: &str, prefs: Prefs) -> Result<()> {
        let Prefs { model, mode, effort, .. } = prefs;
        let mode = mode.map(|m| check_mode(&m)).transpose()?;
        let effort = effort.map(|e| check_effort(&e)).transpose()?;
        let proc = {
            let mut st = lock(&self.st);
            self.ensure(&mut st, sp, sid)?;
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
        let space = st.sessions.get(sid).map(|s| s.space.name.clone()).unwrap_or_default();
        st.saved.sessions.insert(sid.to_string(), p.clone());
        let mut last = p;
        let prev = st.saved.last_of(&space);
        if last.mode.as_deref() == Some("bypassPermissions") {
            last.mode = prev.mode.clone();
        }
        let changed = prev != last;
        if space == spaces::OWNER {
            st.saved.last = last.clone();
        } else {
            st.saved.last_by.insert(space.clone(), last.clone());
        }
        if let Err(e) = std::fs::create_dir_all(&self.cfg.data)
            .and_then(|_| std::fs::write(self.cfg.data.join("prefs.json"), serde_json::to_vec_pretty(&st.saved).unwrap_or_default()))
        {
            tracing::warn!("保存选择失败：{e}");
        }
        if changed {
            self.emit(json!({ "t": "defaults", "defaults": last, "_to": space }));
        }
    }

    /// 额度用完后：选择恢复后是否自动继续。`dismiss` = 不继续，并收起提示。
    pub fn set_limit_auto(self: &Arc<Self>, sp: &Space, sid: &str, auto: bool, dismiss: bool) -> Result<()> {
        let mut st = lock(&self.st);
        st.next_timer += 1;
        let timer = st.next_timer;
        let s = Self::sess(&mut st, sp, sid)?;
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
                // 还没到恢复时间：到点后再多等 30 秒，免得刚好卡在边上又被拒；已经过了就马上继续
                let now = history::millis(SystemTime::now()) / 1000;
                if resets_at > now {
                    tokio::time::sleep(Duration::from_secs(resets_at - now + 30)).await;
                }
                hub.auto_continue(&sid, timer).await;
            });
        }
        Ok(())
    }

    /// 到点自动继续。旧的 claude 进程先停掉再 `--resume` 接上：
    /// 卡在额度上的进程可能还挂着没结束的一轮，往里面发消息不会动。
    async fn auto_continue(self: &Arc<Self>, sid: &str, timer: u64) {
        let old = {
            let mut st = lock(&self.st);
            st.next_gen += 1;
            let gen = st.next_gen;
            match st.sessions.get_mut(sid) {
                Some(s) if s.limit.as_ref().is_some_and(|l| l.auto && l.timer == timer) && !s.switching => {
                    let sp = s.space.clone();
                    s.limit = None;
                    let old = if s.pending.is_empty() { s.proc.take() } else { None };
                    if old.is_some() {
                        s.gen = gen; // 旧进程迟到的消息、退出通知都不要了
                        s.turn = false;
                        s.switching = true;
                    }
                    self.emit_summary(s);
                    Some((old, sp))
                }
                _ => None,
            }
        };
        let Some((old, sp)) = old else { return };
        self.retire(sid, old).await;
        if let Err(e) = self.send(&sp, Some(sid.to_string()), None, CONTINUE_TEXT.into(), Vec::new(), Prefs::default()).await {
            tracing::warn!("自动继续失败：{e}");
            let mut st = lock(&self.st);
            if let Some(s) = st.sessions.get_mut(sid) {
                s.error = Some(format!("额度恢复后自动继续失败：{e}"));
                self.emit_summary(s);
            }
        }
    }

    /// 停掉换下来的旧进程，等它退干净；之后别的程序接着写记录的话从文件末尾读
    async fn retire(&self, sid: &str, old: Option<Arc<ClaudeProc>>) {
        if let Some(p) = old {
            p.kill();
            if tokio::time::timeout(Duration::from_secs(10), p.wait()).await.is_err() {
                tracing::warn!("旧的 claude 进程 10 秒内没退出");
            }
        }
        let mut st = lock(&self.st);
        if let Some(s) = st.sessions.get_mut(sid) {
            s.switching = false;
            if s.proc.is_none() {
                if let Some(p) = history::find(&s.space.projects, sid) {
                    let len = history::file_len(&p);
                    s.file = Some((p, len));
                }
            }
            self.emit_summary(s);
        }
    }

    /// 额度到点恢复了、又没选自动继续：收起“要不要继续”的提示，在对话里记一笔
    fn expire_limits(&self, now_sec: u64) {
        let mut st = lock(&self.st);
        for s in st.sessions.values_mut() {
            let Some(l) = &s.limit else { continue };
            if l.auto || l.resets_at == 0 || now_sec < l.resets_at {
                continue;
            }
            s.limit = None;
            s.preview = "额度已恢复，可以接着干了".into();
            let ev = s.push(json!({ "type": "kite_note", "text": "额度已经恢复了。上次没做完的任务，发一句“继续”就能接着干" }));
            self.emit(ev);
            self.emit_summary(s);
        }
    }

    /// 改设置。影响启动参数的改动：空闲的 claude 进程马上关掉，下次发消息用新设置接上；正在干活的等它下次重新接上
    pub async fn set_settings(&self, patch: &Value) -> Result<Value> {
        let (procs, v) = {
            let mut st = lock(&self.st);
            let new = st.settings.patch(patch)?;
            new.save(&self.cfg.data)?;
            let restart = new.needs_restart(&st.settings);
            let suggest_off = !new.prompt_suggestions;
            st.settings = new;
            let mut procs = Vec::new();
            for s in st.sessions.values_mut() {
                if suggest_off && s.suggestion.take().is_some() {
                    self.emit_summary(s);
                }
                if restart && !s.turn && s.pending.is_empty() && !s.switching {
                    procs.extend(s.proc.clone());
                }
            }
            let v = serde_json::to_value(&st.settings)?;
            self.emit(json!({ "t": "settings", "settings": v }));
            (procs, v)
        };
        for p in procs {
            p.close().await;
        }
        Ok(v)
    }

    pub fn accounts(&self) -> &Accounts {
        &self.cfg.accounts
    }

    /// 账号列表或登录状态变了：发给每个网页
    pub async fn emit_accounts(&self) {
        let v = self.cfg.accounts.overview(false).await;
        self.emit(json!({ "t": "accounts", "accounts": v }));
    }

    /// 某个账号的订阅额度
    pub async fn usage_of(&self, account: &str, force: bool) -> Result<Value> {
        if !self.cfg.accounts.exists(account) {
            bail!("没有这个账号");
        }
        self.usage.get(self.cfg.accounts.dir(account).as_deref(), force).await
    }

    /// 有没有正在跑的会话用着这个账号（删账号前看一眼）
    pub fn account_in_use(&self, account: &str) -> bool {
        lock(&self.st).sessions.values().any(|s| s.account == account && (s.proc.is_some() || s.switching))
    }

    /// 让这个会话换一个账号接着聊：停掉现在的 claude 进程，下次用新账号的配置目录 `--resume` 同一个会话号，
    /// 对话记录是同一份。卡在额度用完上时，换完马上发一句“继续”。
    pub async fn switch_account(self: &Arc<Self>, sp: &Arc<Space>, sid: &str, account: &str) -> Result<()> {
        if !self.cfg.accounts.exists(account) || !sp.is_owner() {
            bail!("没有这个账号");
        }
        let (old, go_on) = {
            let mut st = lock(&self.st);
            self.ensure(&mut st, sp, sid)?;
            st.next_gen += 1;
            let gen = st.next_gen;
            let s = st.sessions.get_mut(sid).unwrap();
            if s.account == account {
                return Ok(());
            }
            if s.switching {
                bail!("正在换账号，稍等");
            }
            let stuck = s.limit.is_some();
            if s.turn && !stuck {
                bail!("正在干活，等这一轮做完再换账号（或者先停下）");
            }
            if !s.pending.is_empty() {
                bail!("有请求在等你答复，处理完再换账号");
            }
            s.account = account.to_string();
            let old = s.proc.take();
            s.switching = old.is_some();
            // 旧进程迟到的消息、退出通知都不要了
            s.gen = gen;
            s.turn = false;
            s.limit = None;
            let ev = s.push(json!({ "type": "kite_note", "text": format!("换到账号“{}”", self.cfg.accounts.name(account)) }));
            self.emit(ev);
            self.emit_summary(s);
            let p = s.saved();
            self.remember(&mut st, sid, p);
            (old, stuck)
        };
        self.retire(sid, old).await;
        if go_on {
            self.send(sp, Some(sid.to_string()), None, SWITCHED_TEXT.into(), Vec::new(), Prefs::default()).await?;
        }
        Ok(())
    }

    fn proc_of(&self, sp: &Space, sid: &str) -> Option<Arc<ClaudeProc>> {
        lock(&self.st).sessions.get(sid).filter(|s| s.mine(sp)).and_then(|s| s.proc.clone())
    }

    /// 立即结束这个会话的 claude 进程（会话记录还在，再发消息会接着）
    pub fn stop(&self, sp: &Space, sid: &str) -> Result<()> {
        self.proc_of(sp, sid).ok_or_else(|| anyhow!("这个会话没在运行"))?.kill();
        Ok(())
    }

    pub async fn interrupt(&self, sp: &Space, sid: &str) -> Result<()> {
        let p = self.proc_of(sp, sid).ok_or_else(|| anyhow!("这个会话没在运行"))?;
        p.request(json!({ "subtype": "interrupt" })).await.map(|_| ())
    }

    /// 上下文用量：进程在就问 claude（和 /context 同一份数据），不在就用最后一次的估算
    pub async fn context(&self, sp: &Space, sid: &str) -> Result<Value> {
        if let Some(p) = self.proc_of(sp, sid) {
            if let Ok(v) = p.request(json!({ "subtype": "get_context_usage", "detail": "summary" })).await {
                return Ok(v);
            }
        }
        let mut st = lock(&self.st);
        let s = Self::sess(&mut st, sp, sid)?;
        Ok(json!({ "totalTokens": s.ctx_used, "maxTokens": s.ctx_window, "categories": [], "estimate": true }))
    }

    /// 根目录下可以开会话的子目录，最近改过的在前
    pub fn dirs(&self, sp: &Space) -> Value {
        let mut v: Vec<(SystemTime, String, String)> = std::fs::read_dir(&sp.root)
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
        json!({ "t": "dirs", "root": sp.root, "dirs": v.into_iter().map(|(_, n, p)| json!({ "name": n, "path": p })).collect::<Vec<_>>() })
    }

    /// 在根目录下新建一个文件夹，返回新的目录列表（带上 `created`）。成员建的文件夹归他自己
    pub fn mkdir(&self, sp: &Space, name: &str) -> Result<Value> {
        let name = check_dir_name(name)?;
        let p = sp.root.join(&name);
        if p.exists() {
            bail!("已经有叫“{name}”的文件夹了");
        }
        std::fs::create_dir(&p).with_context(|| format!("新建文件夹失败：{}", p.display()))?;
        if let Some(r) = &sp.run_as {
            std::os::unix::fs::chown(&p, Some(r.uid), Some(r.gid))?;
        }
        let mut v = self.dirs(sp);
        v["created"] = json!(p.display().to_string());
        Ok(v)
    }

    /// 给会话改名。空名字 = 恢复成自动生成的标题。名字存在 Kite 的数据目录，不改 claude 的记录。
    pub fn rename(&self, sp: &Space, sid: &str, title: &str) -> Result<()> {
        let t = history::clip(title, 80);
        let mut st = lock(&self.st);
        // 只能改自己空间里的：内存里的看归属，没打开过的看是不是在自己的对话记录里
        let known = match st.sessions.get(sid) {
            Some(s) => s.mine(sp),
            None => history::find(&sp.projects, sid).is_some(),
        };
        if !known {
            bail!("没有这个会话");
        }
        if t.is_empty() {
            st.titles.remove(sid);
        } else {
            st.titles.insert(sid.to_string(), t.clone());
        }
        std::fs::create_dir_all(&self.cfg.data)?;
        std::fs::write(self.cfg.data.join("titles.json"), serde_json::to_vec_pretty(&st.titles)?)?;
        let fallback = st.history.get(&sp.name).and_then(|(_, l)| l.iter().find(|m| m.id == sid).map(|m| m.title.clone()));
        if let Some(s) = st.sessions.get_mut(sid) {
            if !t.is_empty() {
                s.title = t;
            } else if let Some(f) = fallback {
                s.title = f;
            }
            self.emit_summary(s);
        } else {
            st.history.remove(&sp.name); // 下次快照重新读，带上新名字
            drop(st);
            self.emit_snapshot(sp);
        }
        Ok(())
    }

    /// 删掉一个会话（对话记录从电脑上删掉，不能恢复）。返回删了几个
    pub async fn delete_session(&self, sp: &Space, sid: &str) -> Result<usize> {
        let path = history::find(&sp.projects, sid);
        let in_mem = lock(&self.st).sessions.get(sid).map(|s| s.mine(sp));
        if in_mem == Some(false) || (path.is_none() && in_mem.is_none()) {
            bail!("找不到这个会话");
        }
        self.delete(sp, vec![(sid.to_string(), path)]).await
    }

    /// 删掉一个项目（工作目录）下的全部会话，包括列表里没显示的更早的。项目文件夹本身不动
    pub async fn delete_project(&self, sp: &Space, cwd: &str) -> Result<usize> {
        if cwd.is_empty() {
            bail!("没说删哪个项目");
        }
        let mut todo: Vec<(String, Option<PathBuf>)> = history::sessions_in(&sp.projects, cwd).into_iter().map(|(id, p)| (id, Some(p))).collect();
        for s in lock(&self.st).sessions.values() {
            if s.mine(sp) && s.cwd == cwd && !todo.iter().any(|(id, _)| *id == s.id) {
                todo.push((s.id.clone(), history::find(&sp.projects, &s.id)));
            }
        }
        if todo.is_empty() {
            bail!("这个项目下没有会话");
        }
        self.delete(sp, todo).await
    }

    /// 先全部检查一遍，有一个在用就都不删：
    /// Kite 里正在干活、等你处理、正在换账号的；或者 Kite 没在跑它、记录却在 2 分钟内被改过的（终端里开着的 claude 还在写）。
    /// 闲着的 claude 进程先停干净再删，免得它退出前又把记录写回来。
    async fn delete(&self, sp: &Space, todo: Vec<(String, Option<PathBuf>)>) -> Result<usize> {
        let procs: Vec<Arc<ClaudeProc>> = {
            let mut st = lock(&self.st);
            for (sid, path) in &todo {
                let s = st.sessions.get(sid);
                let name = || {
                    let listed = st.history.get(&sp.name).and_then(|(_, l)| l.iter().find(|m| m.id == *sid)).map(|m| m.title.clone());
                    [s.map(|s| s.title.clone()), st.titles.get(sid).cloned(), listed]
                        .into_iter()
                        .flatten()
                        .find(|t| !t.is_empty())
                        .unwrap_or_else(|| sid.chars().take(8).collect())
                };
                if s.is_some_and(|s| s.state() != "idle" || s.switching) {
                    bail!("“{}”正在用，先让它停下再删", name());
                }
                if s.is_none_or(|s| s.proc.is_none()) && path.as_deref().is_some_and(|p| history::quiet_for(p) < Duration::from_secs(120)) {
                    bail!("“{}”刚刚还在被别的程序写（可能是终端里开着的 claude），关掉它两分钟后再删", name());
                }
            }
            let mut procs = Vec::new();
            for (sid, _) in &todo {
                if let Some(s) = st.sessions.remove(sid) {
                    procs.extend(s.proc);
                }
                st.titles.remove(sid);
                st.saved.sessions.remove(sid);
                st.windows.sessions.remove(sid);
            }
            st.history.remove(&sp.name);
            self.persist(&st);
            self.save_windows(&st.windows);
            procs
        };
        for p in procs {
            p.close().await;
            if tokio::time::timeout(Duration::from_secs(10), p.wait()).await.is_err() {
                p.kill();
                let _ = tokio::time::timeout(Duration::from_secs(5), p.wait()).await;
            }
        }
        let mut n = 0;
        let mut failed = Vec::new();
        for (sid, path) in &todo {
            match path {
                Some(p) => match history::remove(p, sid) {
                    Ok(()) => n += 1,
                    Err(e) => failed.push(format!("{}：{e}", p.display())),
                },
                None => n += 1, // 还没写到磁盘的新会话，从内存拿掉就算删了
            }
        }
        let sids: Vec<&String> = todo.iter().map(|(id, _)| id).collect();
        self.emit(json!({ "t": "removed", "sids": sids, "_to": sp.name }));
        self.emit_snapshot(sp);
        if !failed.is_empty() {
            bail!("有 {} 个没删掉：{}", failed.len(), failed.join("；"));
        }
        Ok(n)
    }

    /// 把改名和每个会话的选择写回数据目录
    fn persist(&self, st: &Inner) {
        let write = |name: &str, v: Vec<u8>| std::fs::create_dir_all(&self.cfg.data).and_then(|_| std::fs::write(self.cfg.data.join(name), v));
        if let Err(e) = write("titles.json", serde_json::to_vec_pretty(&st.titles).unwrap_or_default())
            .and_then(|_| write("prefs.json", serde_json::to_vec_pretty(&st.saved).unwrap_or_default()))
        {
            tracing::warn!("保存失败：{e}");
        }
    }

    fn save_windows(&self, w: &Windows) {
        let r = std::fs::create_dir_all(&self.cfg.data).and_then(|_| std::fs::write(self.cfg.data.join("ctx-windows.json"), serde_json::to_vec_pretty(w).unwrap_or_default()));
        if let Err(e) = r {
            tracing::warn!("保存上下文上限失败：{e}");
        }
    }

    /// 每秒看一眼：Kite 没在跑、但有网页打开过的会话，别的程序有没有往记录里写新东西
    async fn watch_loop(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            self.expire_limits(history::millis(SystemTime::now()) / 1000);
            let todo: Vec<(String, PathBuf, u64)> = lock(&self.st)
                .sessions
                .values()
                .filter(|s| s.proc.is_none() && s.loaded)
                .filter_map(|s| s.file.as_ref().map(|(p, pos)| (s.id.clone(), p.clone(), *pos)))
                .collect();
            for (sid, path, pos) in todo {
                let (msgs, new_pos) = if history::file_len(&path) > pos { history::read_from(&path, pos) } else { (Vec::new(), pos) };
                let mut guard = lock(&self.st);
                let st = &mut *guard;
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
                            if let Some(model) = history::real_model(&m) {
                                s.model = Some(model);
                            }
                        }
                        let ev = s.push(m);
                        self.emit(ev);
                    }
                    // 别的程序跑的会话拿不到 result，上限按记下的来
                    if s.ctx_window.is_none() {
                        s.ctx_window = st.windows.get(&sid, s.model.as_deref());
                    }
                    self.emit_summary(s);
                } else if s.state() != before {
                    self.emit_summary(s);
                }
            }
        }
    }

    /// 定时触发对话：到了设好的时间点（按网页那边的时区），每个登录了的账号发一句。见 warmup.rs
    async fn warmup_loop(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        let mut fired = None;
        loop {
            tick.tick().await;
            let w = lock(&self.st).settings.warmup.clone();
            let (day, minute) = warmup::local_minute(now() / 1000, w.tz_offset);
            if w.due(minute) && fired != Some((day, minute)) {
                fired = Some((day, minute));
                self.clone().warmup_now();
            }
            // 之前到点时窗口还开着、约在重置后的唤醒。关掉了定时开窗就全部作废
            let due = {
                let mut st = lock(&self.st);
                let st = &mut *st;
                let due = if w.enabled {
                    warmup::take_due(&mut st.warmup_wake, now() / 1000)
                } else if !st.warmup_wake.is_empty() {
                    for id in std::mem::take(&mut st.warmup_wake).into_keys() {
                        if st.warmup.get(&id).is_some_and(|v| v["result"] == "waiting") {
                            st.warmup.remove(&id);
                        }
                    }
                    self.emit(json!({ "t": "warmup", "warmup": st.warmup }));
                    warmup::save_wakes(&self.cfg.data, &st.warmup_wake);
                    Vec::new()
                } else {
                    Vec::new()
                };
                if !due.is_empty() {
                    warmup::save_wakes(&self.cfg.data, &st.warmup_wake);
                }
                due
            };
            for id in due {
                tokio::spawn(self.clone().warmup_one(id, true));
            }
        }
    }

    /// 马上给每个登录了的账号开一次窗（窗口还开着的约在重置后再发）
    pub fn warmup_now(self: Arc<Self>) {
        tokio::spawn(async move {
            let ids: Vec<String> = self.cfg.accounts.list().into_iter().map(|a| a.id).collect();
            let st = futures_util::future::join_all(ids.iter().map(|id| self.cfg.accounts.status(id, false))).await;
            let todo = ids.into_iter().zip(st).filter(|(_, s)| s["logged_in"] == true).map(|(id, _)| self.clone().warmup_one(id, false));
            futures_util::future::join_all(todo).await;
        });
    }

    fn warmup_record(&self, id: &str, result: &str, resets_at: Option<u64>, error: Option<String>) {
        let mut st = lock(&self.st);
        st.warmup.insert(id.to_string(), json!({ "at": now(), "result": result, "resets_at": resets_at, "error": error }));
        self.emit(json!({ "t": "warmup", "warmup": st.warmup }));
    }

    /// `woken`：这是窗口重置后约好的那次唤醒（不是时间点到了）
    async fn warmup_one(self: Arc<Self>, id: String, woken: bool) {
        {
            let st = lock(&self.st);
            if st.warmup.get(&id).is_some_and(|v| v["result"] == "sending") || (!woken && st.warmup_wake.contains_key(&id)) {
                return; // 上一次还没完，或者已经约好了重置后发
            }
        }
        let dir = self.cfg.accounts.dir(&id);
        let reset = |v: Result<Value>| v.ok().as_ref().and_then(warmup::session_reset);
        let before = reset(self.usage.get(dir.as_deref(), true).await);
        let sec = now() / 1000;
        match warmup::plan(before, sec) {
            // 重置后又有了新窗口（你自己先发了消息）：目的已经达到，不用再发
            Plan::At(_) if woken => return self.warmup_record(&id, "skipped", before, None),
            Plan::At(at) => {
                {
                    let mut st = lock(&self.st);
                    st.warmup_wake.insert(id.clone(), at);
                    warmup::save_wakes(&self.cfg.data, &st.warmup_wake);
                }
                return self.warmup_record(&id, "waiting", before, None);
            }
            Plan::Now => {}
        }
        self.warmup_record(&id, "sending", None, None);
        if let Err(e) = self.cfg.accounts.prepare(&id) {
            return self.warmup_record(&id, "failed", None, Some(e.to_string()));
        }
        match warmup::ping(&self.cfg.claude, dir.as_deref()).await {
            Ok(()) => {
                let after = reset(self.usage.get(dir.as_deref(), true).await);
                self.warmup_record(&id, "sent", after, None);
            }
            Err(e) => {
                tracing::warn!("定时触发对话失败（{id}）：{e}");
                self.warmup_record(&id, "failed", None, Some(e.to_string()));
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

    /// 主人的空间（测试里会话只看名字归属）
    fn osp() -> Arc<Space> {
        Arc::new(Space::owner("/w".into(), "/p".into()))
    }

    fn own(hub: &Hub) -> Arc<Space> {
        hub.spaces().get(spaces::OWNER).unwrap()
    }

    fn test_cfg(root: PathBuf, projects: PathBuf, data: PathBuf) -> Config {
        let accounts = Arc::new(Accounts::new("claude".into(), data.join("claude-main"), data.clone()));
        let spaces = Arc::new(Spaces::new(Space::owner(root.clone(), projects), root.join("friends"), data.clone(), vec![]));
        Config { claude: "claude".into(), spaces, idle: Duration::from_secs(60), model: None, data, accounts }
    }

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
        let hub = Hub::new(test_cfg(root.path().into(), root.path().join("p"), root.path().join("data")));
        let v = hub.mkdir(&own(&hub), "demo").unwrap();
        assert!(root.path().join("demo").is_dir());
        assert!(v["created"].as_str().unwrap().ends_with("/demo"));
        assert_eq!(v["dirs"][0]["name"], "demo");
        assert!(hub.mkdir(&own(&hub), "demo").is_err(), "同名不能重复建");
        assert!(hub.mkdir(&own(&hub), "../escape").is_err());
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
        let hub = Hub::new(test_cfg(root.path().into(), root.path().join("p"), root.path().join("data")));
        lock(&hub.st).sessions.insert("s".into(), Sess::new(osp(), "s".into(), "/w".into(), "t".into(), true, true));
        let ev = |status: &str| Incoming::Message(json!({ "type": "rate_limit_event", "rate_limit_info": { "status": status, "resetsAt": 1800000000u64, "rateLimitType": "five_hour" } }));
        hub.on_incoming("s", 0, ev("allowed"));
        assert!(lock(&hub.st).sessions["s"].limit.is_none());
        hub.on_incoming("s", 0, ev("rejected"));
        let sum = lock(&hub.st).sessions["s"].summary();
        assert_eq!(sum["limit"]["resets_at"], 1800000000u64);
        assert_eq!(sum["limit"]["auto"], false);
        hub.set_limit_auto(&own(&hub), "s", true, false).unwrap();
        assert_eq!(lock(&hub.st).sessions["s"].summary()["limit"]["auto"], true);
        // 同一次用完又来一条：不丢掉“自动继续”的选择
        hub.on_incoming("s", 0, ev("rejected"));
        assert_eq!(lock(&hub.st).sessions["s"].summary()["limit"]["auto"], true);
        hub.set_limit_auto(&own(&hub), "s", false, true).unwrap();
        assert!(lock(&hub.st).sessions["s"].limit.is_none());
    }

    #[test]
    fn limit_prompt_goes_away_once_reset_passes() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let hub = Hub::new(test_cfg(root.path().into(), root.path().join("p"), root.path().join("data")));
        let lim = |auto| Some(Limit { resets_at: 1000, kind: "five_hour".into(), auto, timer: 0 });
        {
            let mut st = lock(&hub.st);
            for (id, auto) in [("ask", false), ("auto", true)] {
                let mut s = Sess::new(osp(), id.into(), "/w".into(), "t".into(), true, true);
                s.limit = lim(auto);
                st.sessions.insert(id.into(), s);
            }
        }
        hub.expire_limits(999);
        assert!(lock(&hub.st).sessions["ask"].limit.is_some(), "还没到点");
        hub.expire_limits(1000);
        let st = lock(&hub.st);
        assert!(st.sessions["ask"].limit.is_none(), "到点了，收起“要不要继续”");
        assert_eq!(st.sessions["ask"].log.last().unwrap()["type"], "kite_note");
        assert!(st.sessions["auto"].limit.is_some(), "选了自动继续的交给定时器");
    }

    #[test]
    fn summary_reports_when_the_turn_started() {
        let mut s = Sess::new(osp(), "a".into(), "/".into(), "t".into(), false, true);
        s.turn_at = 123;
        assert!(s.summary()["turn_at"].is_null(), "空闲时不报");
        s.turn = true;
        assert_eq!(s.summary()["turn_at"], 123);
    }

    #[test]
    fn rename_persists_and_external_activity_counts_as_running() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let cfg = || test_cfg(root.path().into(), root.path().join("p"), root.path().join("data"));
        let hub = Hub::new(cfg());
        lock(&hub.st).sessions.insert("s".into(), Sess::new(osp(), "s".into(), "/w".into(), "旧名字".into(), true, true));
        hub.rename(&own(&hub), "s", "  新名字 ").unwrap();
        assert_eq!(lock(&hub.st).sessions["s"].title, "新名字");
        let again = Hub::new(cfg());
        assert_eq!(lock(&again.st).titles["s"], "新名字", "重启后还在");

        let mut s = Sess::new(osp(), "e".into(), "/w".into(), "t".into(), true, true);
        s.log.push(json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use" }] } }));
        assert_eq!(s.state(), "idle", "没动静过不算");
        s.ext_last = Some(Instant::now());
        assert_eq!(s.state(), "running", "工具还没结果");
        s.log.push(json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "好了" }] } }));
        assert_eq!(s.state(), "idle", "最后是回答");
    }

    #[test]
    fn spaces_do_not_see_each_other() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let projects = root.path().join("p");
        let hub = Hub::new(test_cfg(root.path().into(), projects.clone(), root.path().join("data")));
        let amy_root = root.path().join("friends").join("amy");
        std::fs::create_dir_all(&amy_root).unwrap();
        let amy = Arc::new(Space { name: "amy".into(), root: amy_root.clone(), projects: amy_root.join(".claude/projects"), run_as: None });
        let me = own(&hub);
        // 主人磁盘上有一段对话记录：成员按 ID 也打不开
        let d = projects.join("-w-x");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("disk.jsonl"), format!("{}\n", json!({ "type": "user", "cwd": "/w/x", "message": { "content": "秘密" } }))).unwrap();
        {
            let mut st = lock(&hub.st);
            let mut a = Sess::new(osp(), "mine".into(), "/w".into(), "主人的".into(), true, true);
            a.push(json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }] } }));
            st.sessions.insert("mine".into(), a);
            st.sessions.insert("hers".into(), Sess::new(amy.clone(), "hers".into(), amy_root.display().to_string(), "成员的".into(), true, true));
        }
        let ids = |v: Value| v["sessions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let mut mine = ids(hub.snapshot(&me));
        mine.sort();
        assert_eq!(mine, ["disk", "mine"]);
        assert_eq!(ids(hub.snapshot(&amy)), ["hers"]);
        assert_eq!(hub.snapshot(&amy)["role"], "member");
        assert!(hub.snapshot(&amy).get("warmup").is_none(), "定时开窗只给主人看");
        for sid in ["mine", "disk"] {
            assert!(hub.open(&amy, sid, None, None).is_err(), "{sid}");
            assert!(hub.rename(&amy, sid, "改").is_err(), "{sid}");
            assert!(rt.block_on(hub.delete_session(&amy, sid)).is_err(), "{sid}");
            assert!(rt.block_on(hub.send(&amy, Some(sid.into()), None, "hi".into(), vec![], Prefs::default())).is_err(), "{sid}");
        }
        assert!(hub.older(&amy, "mine", 5, slim::epoch()).is_err());
        assert!(hub.set_limit_auto(&amy, "mine", true, false).is_err());
        assert!(rt.block_on(hub.context(&amy, "mine")).is_err());
        assert!(rt.block_on(hub.answer(&amy, "mine", "r", true, false, None, None)).is_err());
        assert!(hub.image(&amy, "mine", 1, 0).is_none());
        assert!(hub.image(&me, "mine", 1, 0).is_some());
        assert!(rt.block_on(hub.delete_project(&amy, "/w/x")).is_err());
        // 新会话只能开在自己的目录下
        assert!(hub.check_cwd(&amy, root.path().to_str().unwrap()).is_err());
        assert!(hub.check_cwd(&amy, amy_root.to_str().unwrap()).is_ok());
        assert_eq!(hub.dirs(&amy)["root"], json!(amy_root));
        // 广播：成员的会话只发给成员，主人的只发给主人，没标的只发给主人
        let mut rx = hub.subscribe();
        {
            let st = lock(&hub.st);
            hub.emit_summary(&st.sessions["hers"]);
            hub.emit_summary(&st.sessions["mine"]);
        }
        hub.emit(json!({ "t": "settings" }));
        hub.emit(json!({ "t": "models", "_to": "*" }));
        let got: Vec<(String, bool, bool)> = (0..4)
            .map(|_| {
                let e = rx.try_recv().unwrap();
                assert!(!e.body.contains("_to"));
                (e.to.to_string(), e.for_space("amy"), e.for_space(""))
            })
            .collect();
        assert_eq!(got, [("amy".into(), true, false), ("".into(), false, true), ("".into(), false, true), ("*".into(), true, true)]);
        // 各自最近一次的选择分开记
        rt.block_on(hub.configure(&amy, "hers", Prefs { mode: Some("acceptEdits".into()), ..Default::default() })).unwrap();
        assert_eq!(hub.snapshot(&amy)["defaults"]["mode"], "acceptEdits");
        assert_ne!(hub.snapshot(&me)["defaults"]["mode"], "acceptEdits");
    }

    #[test]
    fn delete_guards_busy_sessions_and_forgets_the_rest() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let projects = root.path().join("p");
        let hub = Hub::new(test_cfg(root.path().into(), projects.clone(), root.path().join("data")));
        let write = |id: &str, cwd: &str, age: u64| {
            let d = projects.join(cwd.replace('/', "-"));
            std::fs::create_dir_all(&d).unwrap();
            let p = d.join(format!("{id}.jsonl"));
            std::fs::write(&p, format!("{}\n", json!({ "type": "user", "cwd": cwd, "message": { "content": "hi" } }))).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
            p
        };
        let a = write("aaaa", "/w/blog", 600);
        let b = write("bbbb", "/w/blog", 600);
        let fresh = write("cccc", "/w/term", 5);
        hub.rename(&own(&hub), "aaaa", "要删的").unwrap();

        lock(&hub.st).sessions.insert("bbbb".into(), Sess::new(osp(), "bbbb".into(), "/w/blog".into(), "在干活".into(), true, true));
        lock(&hub.st).sessions.get_mut("bbbb").unwrap().turn = true;
        let e = rt.block_on(hub.delete_project(&own(&hub), "/w/blog")).unwrap_err();
        assert!(e.to_string().contains("在干活"), "{e}");
        assert!(a.exists() && b.exists(), "有一个在用就都不删");

        let e = rt.block_on(hub.delete_session(&own(&hub), "cccc")).unwrap_err();
        assert!(e.to_string().contains("别的程序"), "{e}");
        assert!(fresh.exists());

        lock(&hub.st).sessions.get_mut("bbbb").unwrap().turn = false;
        assert_eq!(rt.block_on(hub.delete_project(&own(&hub), "/w/blog")).unwrap(), 2);
        assert!(!a.exists() && !b.exists());
        {
            let st = lock(&hub.st);
            assert!(!st.sessions.contains_key("bbbb") && !st.titles.contains_key("aaaa"));
        }
        assert!(rt.block_on(hub.delete_session(&own(&hub), "aaaa")).is_err(), "删过了就找不到");
    }

    #[test]
    fn choices_are_remembered_per_session_and_as_default() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let cfg = || test_cfg(root.path().into(), root.path().join("p"), root.path().join("data"));
        let hub = Hub::new(cfg());
        lock(&hub.st).sessions.insert("a".into(), Sess::new(osp(), "a".into(), "/w".into(), "t".into(), true, true));
        rt.block_on(hub.configure(&own(&hub), "a", Prefs { model: Some("opus".into()), mode: Some("acceptEdits".into()), effort: Some("high".into()), account: None })).unwrap();
        rt.block_on(hub.configure(&own(&hub), "a", Prefs { mode: Some("bypassPermissions".into()), ..Default::default() })).unwrap();
        let again = Hub::new(cfg());
        let st = lock(&again.st);
        let a = &st.saved.sessions["a"];
        assert_eq!((a.model.as_deref(), a.mode.as_deref(), a.effort.as_deref()), (Some("opus"), Some("bypassPermissions"), Some("high")));
        assert_eq!(st.saved.last.mode.as_deref(), Some("acceptEdits"), "全部允许不当默认");
        assert_eq!(st.saved.last.model.as_deref(), Some("opus"));
        let mut s = Sess::new(osp(), "b".into(), "/w".into(), "t".into(), true, true);
        s.apply(&st.saved.last);
        assert_eq!((s.model_choice.as_deref(), s.mode.as_str(), s.effort.as_deref()), (Some("opus"), "acceptEdits", Some("high")));
    }

    #[test]
    fn open_sends_the_last_page_and_older_pages_on_demand() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let hub = Hub::new(test_cfg(dir.path().into(), dir.path().join("p"), dir.path().join("d")));
        {
            let mut st = lock(&hub.st);
            let mut s = Sess::new(osp(), "s1".into(), "/w".into(), String::new(), false, true);
            for i in 0..(PAGE + 50) {
                s.push(json!({ "type": "user", "message": { "role": "user", "content": format!("第 {i} 条") } }));
            }
            st.sessions.insert("s1".into(), s);
        }
        let h = hub.open(&own(&hub), "s1", None, None).unwrap();
        assert_eq!(h["start"], 50);
        assert_eq!(h["msgs"].as_array().unwrap().len(), PAGE);
        assert_eq!(h["msgs"][0]["_seq"], 51);
        // 往上翻：拿到前面剩下的 50 条
        let o = hub.older(&own(&hub), "s1", 51, slim::epoch()).unwrap();
        assert_eq!(o["start"], 0);
        assert_eq!(o["msgs"].as_array().unwrap().len(), 50);
        assert_eq!(o["msgs"][49]["_seq"], 50);
        // 手里已经有到 240 条：只补后面 10 条
        let d = hub.open(&own(&hub), "s1", Some(240), Some(slim::epoch())).unwrap();
        assert_eq!(d["since"], 240);
        assert_eq!(d["msgs"].as_array().unwrap().len(), 10);
        // agent 重启过（epoch 不同）：从最后一页重来
        let r = hub.open(&own(&hub), "s1", Some(240), Some(1)).unwrap();
        assert_eq!(r["since"], 0);
        assert_eq!(r["start"], 50);
    }

    #[test]
    fn context_usage_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let sid = "aaaa1111-0000";
        let proj = dir.path().join("p").join("-w");
        std::fs::create_dir_all(&proj).unwrap();
        let lines = [
            json!({"type":"user","cwd":"/w","message":{"role":"user","content":"你好"}}),
            json!({"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"text","text":"在"}],"usage":{"input_tokens":3,"cache_read_input_tokens":40000}}}),
        ];
        std::fs::write(proj.join(format!("{sid}.jsonl")), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        let cfg = || test_cfg(dir.path().into(), dir.path().join("p"), dir.path().join("d"));

        // 第一次运行：跑完一轮，result 里有上限，记到盘上
        let hub = Hub::new(cfg());
        hub.open(&own(&hub), sid, None, None).unwrap();
        lock(&hub.st).sessions.get_mut(sid).unwrap().gen = 7;
        hub.on_incoming(sid, 7, Incoming::Message(json!({ "type": "result", "subtype": "success", "modelUsage": { "claude-opus-5-5": { "contextWindow": 1000000 } } })));
        drop(hub);

        // 重启以后：列表里和打开时都有用量和上限
        let hub = Hub::new(cfg());
        let snap = hub.snapshot(&own(&hub));
        let row = snap["sessions"].as_array().unwrap().iter().find(|s| s["id"] == sid).unwrap().clone();
        assert_eq!(row["ctx"], json!({ "used": 40003, "window": 1000000 }));
        let h = hub.open(&own(&hub), sid, None, None).unwrap();
        assert_eq!(h["session"]["ctx"], json!({ "used": 40003, "window": 1000000 }));

        // 没在 Kite 里跑过的会话：按同一个模型记下的上限
        let mut w = Windows::default();
        w.record("x", Some("claude-opus-5-5"), 1000000);
        assert_eq!(w.get("y", Some("claude-opus-5-5")), Some(1000000));
        assert_eq!(w.get("y", Some("claude-haiku-5-5")), None);
    }

    #[test]
    fn switching_account_is_remembered_and_guarded() {
        let root = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _g = rt.enter();
        let hub = Hub::new(test_cfg(root.path().into(), root.path().join("p"), root.path().join("data")));
        let b = hub.accounts().add("备用").unwrap();
        lock(&hub.st).sessions.insert("s".into(), Sess::new(osp(), "s".into(), "/w".into(), "t".into(), true, true));
        assert!(rt.block_on(hub.switch_account(&own(&hub), "s", "nope")).is_err(), "没有的账号");
        lock(&hub.st).sessions.get_mut("s").unwrap().turn = true;
        assert!(rt.block_on(hub.switch_account(&own(&hub), "s", &b.id)).is_err(), "正在干活时不换");
        {
            let mut st = lock(&hub.st);
            let s = st.sessions.get_mut("s").unwrap();
            s.turn = false;
            s.pending.push(json!({}));
        }
        assert!(rt.block_on(hub.switch_account(&own(&hub), "s", &b.id)).is_err(), "有审批挂着时不换");
        lock(&hub.st).sessions.get_mut("s").unwrap().pending.clear();
        rt.block_on(hub.switch_account(&own(&hub), "s", &b.id)).unwrap();
        {
            let st = lock(&hub.st);
            let s = &st.sessions["s"];
            assert_eq!(s.summary()["account"], b.id.as_str());
            assert_eq!(s.log.last().unwrap()["type"], "kite_note");
            assert_eq!(st.saved.last.account.as_deref(), Some(b.id.as_str()), "新会话默认用刚选的账号");
        }
        // 重启后这个会话还记得用哪个账号
        let again = Hub::new(test_cfg(root.path().into(), root.path().join("p"), root.path().join("data")));
        assert_eq!(lock(&again.st).saved.sessions["s"].account.as_deref(), Some(b.id.as_str()));
    }

    #[test]
    fn state_priority() {
        let mut s = Sess::new(osp(), "a".into(), "/".into(), "t".into(), false, true);
        assert_eq!(s.state(), "idle");
        s.turn = true;
        assert_eq!(s.state(), "running");
        s.pending.push(json!({}));
        assert_eq!(s.state(), "waiting");
        let ev = s.push(json!({ "type": "user" }));
        assert_eq!(ev["m"]["_seq"], 1);
    }
}
