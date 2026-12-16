//! 读 Claude Code 自己存的会话记录（`~/.claude/projects/<目录>/<会话 ID>.jsonl`）。
//!
//! 官方说这个格式是内部的、会随版本变化，所以这里只取很少几样东西，而且处处容错：
//! 列表只看文件开头（工作目录、第一句话）和结尾（AI 生成的标题、最后一句回复）；
//! 打开一个会话时只留下主线上的 `user` / `assistant` 消息，形状和 stream-json 输出的一样，界面可以共用一套解析。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};

const HEAD_BYTES: u64 = 256 * 1024;
const TAIL_BYTES: u64 = 128 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Meta {
    pub id: String,
    pub cwd: String,
    pub title: String,
    pub preview: String,
    /// 最后一次聊天（主线上最后一条 user / assistant 消息）的时间，Unix 毫秒；
    /// 找不到时退回文件修改时间。不能直接用修改时间：claude 会往不活跃的旧会话末尾补 `cost-state` 之类的行
    pub updated: u64,
    /// 上下文已用多少 token（主线上最后一条回复的用量；读不到就是 None）
    pub ctx: Option<u64>,
    /// 最后回复用的模型（如 claude-opus-5-5）
    pub model: Option<String>,
}

/// 对话记录目录。所有账号共用这一个（见 accounts.rs）
pub fn projects_dir() -> PathBuf {
    crate::accounts::main_dir().join("projects")
}

pub fn millis(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// 最近 `max_age` 内改过的会话，新的在前，最多 `limit` 个。
pub fn list(dir: &Path, max_age: Duration, limit: usize) -> Vec<Meta> {
    let cutoff = SystemTime::now().checked_sub(max_age).unwrap_or(UNIX_EPOCH);
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    for proj in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(proj.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if p.extension().is_some_and(|e| e == "jsonl") {
                if let Ok(m) = f.metadata().and_then(|m| m.modified()) {
                    if m >= cutoff {
                        files.push((m, p));
                    }
                }
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<Meta> = files.into_iter().take(limit).filter_map(|(m, p)| meta(&p, millis(m))).collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    out
}

/// 单个会话的列表信息（不在最近列表里的旧会话被打开时用）
pub fn read_meta(path: &Path) -> Option<Meta> {
    let m = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    meta(path, millis(m))
}

fn meta(path: &Path, mtime: u64) -> Option<Meta> {
    let id = path.file_stem()?.to_str()?.to_string();
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let head = read_range(&mut f, 0, HEAD_BYTES.min(len))?;
    let tail = if len > HEAD_BYTES { read_range(&mut f, len.saturating_sub(TAIL_BYTES), len)? } else { head.clone() };

    let mut cwd = String::new();
    let mut first = String::new();
    for v in lines(&head) {
        if cwd.is_empty() {
            if let Some(c) = v["cwd"].as_str() {
                cwd = c.to_string();
            }
        }
        if first.is_empty() && is_main(&v) && v["type"] == "user" {
            first = user_text(&v["message"]["content"]);
        }
        if !cwd.is_empty() && !first.is_empty() {
            break;
        }
    }
    let mut title = String::new();
    let mut preview = String::new();
    let mut last_at = None;
    let mut ctx = None;
    let mut model = None;
    for v in lines(&tail) {
        if v["type"] == "system" && v["subtype"] == "compact_boundary" {
            ctx = None; // 压缩过了，前面的用量不算数
        }
        if is_main(&v) && (v["type"] == "user" || v["type"] == "assistant") && v["isMeta"] != true {
            last_at = ts_millis(&v).or(last_at);
        }
        if v["type"] == "ai-title" {
            if let Some(t) = v["aiTitle"].as_str() {
                title = t.to_string();
            }
        }
        if is_main(&v) && v["type"] == "assistant" {
            if let Some(n) = context_tokens(&v) {
                ctx = Some(n);
            }
            if let Some(m) = real_model(&v) {
                model = Some(m);
            }
            let t = assistant_text(&v["message"]["content"]);
            if !t.is_empty() {
                preview = t;
            }
        }
    }
    if first.is_empty() && preview.is_empty() {
        return None; // 空会话、只有命令的会话
    }
    if title.is_empty() {
        title = clip(&first, 40);
    }
    Some(Meta { id, cwd, title, preview: clip(&preview, 120), updated: last_at.unwrap_or(mtime), ctx, model })
}

/// 一条回复发出时上下文有多长：输入 + 缓存写入 + 缓存读取。claude 自己补的 `<synthetic>` 消息不算
pub fn context_tokens(m: &Value) -> Option<u64> {
    let u = &m["message"]["usage"];
    if m["message"]["model"] == "<synthetic>" || u.is_null() {
        return None;
    }
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Some(n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens")).filter(|t| *t > 0)
}

/// 回复用的实际模型（`<synthetic>` 这类不算）
pub fn real_model(m: &Value) -> Option<String> {
    m["message"]["model"].as_str().filter(|x| !x.is_empty() && !x.starts_with('<')).map(String::from)
}

/// 一段消息里最后的上下文用量和模型
pub fn last_usage(msgs: &[Value]) -> (Option<u64>, Option<String>) {
    let last = msgs.iter().rev().filter(|m| m["type"] == "assistant").find(|m| context_tokens(m).is_some());
    (last.and_then(context_tokens), last.and_then(real_model))
}

/// 记录里一行的 `timestamp`（如 `2026-12-16T07:48:23.123Z`）换成 Unix 毫秒。只认 UTC（claude 写的都是 Z 结尾）
pub fn ts_millis(v: &Value) -> Option<u64> {
    let t = v["timestamp"].as_str()?.strip_suffix('Z')?;
    let (date, time) = t.split_once('T')?;
    let mut d = date.splitn(3, '-').map(|x| x.parse::<i64>().ok());
    let (y, mo, day) = (d.next()??, d.next()??, d.next()??);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut h = hms.splitn(3, ':').map(|x| x.parse::<i64>().ok());
    let (hh, mi, ss) = (h.next()??, h.next()??, h.next()??);
    let ms: i64 = format!("{frac:0<3}")[..3].parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&day) || hh > 23 || mi > 59 || ss > 60 {
        return None;
    }
    // 公历日期 → 距 1970-01-01 的天数（Howard Hinnant 的 days_from_civil）
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((mo + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(((days * 24 + hh) * 60 + mi) * 60 * 1000 + ss * 1000 + ms).ok()
}

/// 按 ID 找会话文件。
pub fn find(dir: &Path, id: &str) -> Option<PathBuf> {
    if !valid_id(id) {
        return None;
    }
    let name = format!("{id}.jsonl");
    std::fs::read_dir(dir).ok()?.flatten().map(|p| p.path().join(&name)).find(|p| p.is_file())
}

/// 工作目录是 `cwd` 的全部会话（不限时间）：(会话 ID, 记录文件)。
/// 按记录里的 cwd 认，不按目录名猜（目录名把非字母数字都换成了 `-`，不同路径可能撞在一起）。
pub fn sessions_in(dir: &Path, cwd: &str) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for proj in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(proj.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if p.extension().is_some_and(|e| e == "jsonl") && cwd_of(&p).as_deref() == Some(cwd) {
                if let Some(id) = p.file_stem().and_then(|s| s.to_str()) {
                    out.push((id.to_string(), p.clone()));
                }
            }
        }
    }
    out
}

/// 删掉一个会话：记录文件，以及 claude 给它存的附属文件（同名目录里的 subagent / 工具输出、
/// `file-history`、`session-env`）。项目目录里的其他东西（比如 `memory/`）不动。
pub fn remove(path: &Path, id: &str) -> std::io::Result<()> {
    if !valid_id(id) || path.file_stem().and_then(|s| s.to_str()) != Some(id) {
        return Err(std::io::Error::other(format!("会话 ID 不对：{id}")));
    }
    std::fs::remove_file(path)?;
    let mut extra = vec![path.with_extension("")];
    // projects 的上一级就是 ~/.claude
    if let Some(home) = path.parent().and_then(Path::parent).and_then(Path::parent) {
        extra.push(home.join("file-history").join(id));
        extra.push(home.join("session-env").join(id));
    }
    for d in extra {
        if d.is_dir() {
            if let Err(e) = std::fs::remove_dir_all(&d) {
                tracing::warn!("删 {} 失败：{e}", d.display());
            }
        }
    }
    Ok(())
}

/// 记录文件多久没改了（拿不到就当很久）
pub fn quiet_for(path: &Path) -> Duration {
    std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).unwrap_or(Duration::MAX)
}

/// 会话 ID 只能是 UUID 那样的十六进制和 `-`（拿它拼路径，不能有 `/`、`..`）
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// 一个会话里主线上的 user / assistant 消息，形状和 stream-json 输出一致。
pub fn load(path: &Path) -> Vec<Value> {
    read_from(path, 0).0
}

/// 记录里的一行要不要显示：只要主线上的 user / assistant，去掉 meta
fn to_msg(v: Value) -> Option<Value> {
    (is_main(&v) && (v["type"] == "user" || v["type"] == "assistant") && v["isMeta"] != true)
        .then(|| json!({ "type": v["type"], "message": v["message"], "uuid": v["uuid"], "timestamp": v["timestamp"] }))
}

/// 从第 `pos` 个字节接着读：只处理完整的行（最后半行留到下次），返回新消息和读到的位置。
/// 别的程序（looklook、终端里的 claude）还在往这个会话写时，靠它把新内容接上。
pub fn read_from(path: &Path, pos: u64) -> (Vec<Value>, u64) {
    let Ok(mut f) = File::open(path) else { return (Vec::new(), pos) };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len <= pos {
        return (Vec::new(), len.min(pos));
    }
    let Some(chunk) = read_range(&mut f, pos, len) else { return (Vec::new(), pos) };
    let Some(end) = chunk.rfind('\n') else { return (Vec::new(), pos) };
    let whole = &chunk[..=end];
    let msgs = whole.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter_map(to_msg).collect();
    (msgs, pos + whole.len() as u64)
}

pub fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// 会话的工作目录（从文件开头读）。
pub fn cwd_of(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let head = read_range(&mut f, 0, HEAD_BYTES.min(len))?;
    let cwd = lines(&head).find_map(|v| v["cwd"].as_str().map(String::from));
    cwd
}

fn read_range(f: &mut File, from: u64, to: u64) -> Option<String> {
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = vec![0; (to - from) as usize];
    f.read_exact(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// 逐行解析；读一段时首尾可能是半行，解析失败的直接跳过。
fn lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok())
}

fn is_main(v: &Value) -> bool {
    v["isSidechain"] != true
}

/// 用户真正打的字：跳过工具结果、命令回显这类系统插入的内容。
pub fn user_text(content: &Value) -> String {
    let raw = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    let t = raw.trim();
    if t.starts_with('<') || t.starts_with("Caveat:") {
        return String::new();
    }
    t.to_string()
}

pub fn assistant_text(content: &Value) -> String {
    content
        .as_array()
        .map(|parts| {
            parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(" ")
        })
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub fn clip(s: &str, n: usize) -> String {
    let one_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= n {
        one_line
    } else {
        one_line.chars().take(n).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_session(dir: &Path, proj: &str, id: &str, lines: &[Value]) -> PathBuf {
        let d = dir.join(proj);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(format!("{id}.jsonl"));
        let mut f = File::create(&p).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        p
    }

    fn sample() -> Vec<Value> {
        vec![
            json!({"type":"queue-operation"}),
            json!({"type":"user","cwd":"/workspace/blog","isSidechain":false,"message":{"role":"user","content":"<command-name>/clear</command-name>"}}),
            json!({"type":"user","cwd":"/workspace/blog","isSidechain":false,"message":{"role":"user","content":"首页   改成暗色"}}),
            json!({"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent 的话"}]}}),
            json!({"type":"assistant","isSidechain":false,"message":{"content":[{"type":"tool_use","name":"Read"},{"type":"text","text":"改好了"}]}}),
            json!({"type":"user","isSidechain":false,"isMeta":true,"message":{"role":"user","content":"meta"}}),
            json!({"type":"ai-title","aiTitle":"暗色主题"}),
        ]
    }

    #[test]
    fn lists_with_title_preview_and_cwd() {
        let dir = tempfile::tempdir().unwrap();
        write_session(dir.path(), "-workspace-blog", "11111111-aaaa", &sample());
        write_session(dir.path(), "-workspace-x", "22222222-bbbb", &[json!({"type":"queue-operation"})]);
        let l = list(dir.path(), Duration::from_secs(3600), 10);
        assert_eq!(l.len(), 1, "空会话不列出");
        assert_eq!(l[0].id, "11111111-aaaa");
        assert_eq!(l[0].cwd, "/workspace/blog");
        assert_eq!(l[0].title, "暗色主题");
        assert_eq!(l[0].preview, "改好了");
    }

    #[test]
    fn meta_has_the_last_context_usage_on_the_main_line() {
        let dir = tempfile::tempdir().unwrap();
        let reply = |side: bool, model: &str, n: u64| json!({"type":"assistant","isSidechain":side,"message":{"model":model,"content":[{"type":"text","text":"好"}],
            "usage":{"input_tokens":1,"cache_creation_input_tokens":n,"cache_read_input_tokens":100}}});
        let mut s = sample();
        s.push(reply(false, "claude-opus-5-5", 1000));
        s.push(reply(true, "claude-haiku-5-5", 5)); // subagent 的不算
        s.push(reply(false, "<synthetic>", 0)); // claude 自己补的不算
        write_session(dir.path(), "-w", "22222222-bbbb", &s);
        let m = &list(dir.path(), Duration::from_secs(3600), 10)[0];
        assert_eq!(m.ctx, Some(1101));
        assert_eq!(m.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(last_usage(&load(&dir.path().join("-w/22222222-bbbb.jsonl"))), (Some(1101), Some("claude-opus-5-5".into())));
        // 压缩以后还没回复过：不知道现在多长
        s.push(json!({"type":"system","subtype":"compact_boundary"}));
        write_session(dir.path(), "-w", "22222222-bbbb", &s);
        assert_eq!(list(dir.path(), Duration::from_secs(3600), 10)[0].ctx, None);
    }

    #[test]
    fn parses_timestamps() {
        assert_eq!(ts_millis(&json!({"timestamp":"1970-01-01T00:00:00.000Z"})), Some(0));
        assert_eq!(ts_millis(&json!({"timestamp":"2026-12-16T07:48:23.123Z"})), Some(1797407303123));
        assert_eq!(ts_millis(&json!({"timestamp":"2024-02-29T12:00:00Z"})), Some(1709208000000));
        assert_eq!(ts_millis(&json!({"timestamp":"2026-12-16 07:48"})), None);
        assert_eq!(ts_millis(&json!({})), None);
    }

    #[test]
    fn sorts_by_last_message_not_file_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let msg = |at: &str| json!({"type":"user","cwd":"/w","isSidechain":false,"timestamp":at,"message":{"role":"user","content":"hi"}});
        write_session(dir.path(), "-w", "aaaa", &[msg("2026-12-15T09:00:00.000Z")]);
        std::thread::sleep(Duration::from_millis(20));
        // 旧会话后写，文件更新，但末尾补的只是 cost-state
        write_session(dir.path(), "-w", "bbbb", &[msg("2026-12-01T09:00:00.000Z"), json!({"type":"cost-state"})]);
        let l = list(dir.path(), Duration::from_secs(3600), 10);
        assert_eq!(l.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["aaaa", "bbbb"]);
        assert_eq!(l[1].updated, ts_millis(&json!({"timestamp":"2026-12-01T09:00:00.000Z"})).unwrap());
    }

    #[test]
    fn title_falls_back_to_first_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = sample();
        s.pop();
        write_session(dir.path(), "-p", "33333333", &s);
        assert_eq!(list(dir.path(), Duration::from_secs(3600), 10)[0].title, "首页 改成暗色");
    }

    #[test]
    fn load_keeps_main_thread_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_session(dir.path(), "-p", "44444444", &sample());
        let msgs = load(&p);
        assert_eq!(msgs.len(), 3, "两条 user（含命令回显）+ 一条主线 assistant，去掉 subagent 和 meta");
        assert!(msgs.iter().all(|m| m["type"] == "user" || m["type"] == "assistant"));
        assert_eq!(find(dir.path(), "44444444").unwrap(), p);
        assert!(find(dir.path(), "../etc").is_none());
        assert_eq!(cwd_of(&p).as_deref(), Some("/workspace/blog"));
    }

    #[test]
    fn remove_takes_the_session_and_its_extras_only() {
        let home = tempfile::tempdir().unwrap();
        let projects = home.path().join("projects");
        let p = write_session(&projects, "-workspace-blog", "aaaa-1111", &sample());
        let other = write_session(&projects, "-workspace-blog", "bbbb-2222", &sample());
        write_session(&projects, "-workspace-x", "cccc-3333", &[json!({"type":"user","cwd":"/workspace/x"})]);
        for d in [projects.join("-workspace-blog/aaaa-1111/subagents"), home.path().join("file-history/aaaa-1111"), projects.join("-workspace-blog/memory")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut ids: Vec<String> = sessions_in(&projects, "/workspace/blog").into_iter().map(|(id, _)| id).collect();
        ids.sort();
        assert_eq!(ids, ["aaaa-1111", "bbbb-2222"]);

        remove(&p, "aaaa-1111").unwrap();
        assert!(!p.exists());
        assert!(!projects.join("-workspace-blog/aaaa-1111").exists());
        assert!(!home.path().join("file-history/aaaa-1111").exists());
        assert!(other.exists() && projects.join("-workspace-blog/memory").is_dir(), "别的会话和 memory 不动");
        assert!(remove(&other, "..").is_err(), "ID 和文件名对不上不删");
        assert!(other.exists());
    }

    #[test]
    fn reads_only_new_complete_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_session(dir.path(), "-p", "55555555", &sample()[..3]);
        let (first, pos) = read_from(&p, 0);
        assert_eq!(first.len(), 2);
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        writeln!(f, "{}", json!({"type":"assistant","isSidechain":false,"message":{"content":[{"type":"text","text":"新的"}]}})).unwrap();
        write!(f, "{{\"type\":\"user\",\"mess").unwrap(); // 写到一半
        let (more, pos2) = read_from(&p, pos);
        assert_eq!(more.len(), 1, "半行先不读");
        assert_eq!(more[0]["message"]["content"][0]["text"], "新的");
        assert_eq!(read_from(&p, pos2).0.len(), 0);
        assert!(pos2 < file_len(&p));
    }

    #[test]
    fn clip_counts_chars() {
        assert_eq!(clip("一二三四五", 3), "一二三…");
        assert_eq!(clip("a\n b", 10), "a b");
    }
}
