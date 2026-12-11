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
    /// 最后修改时间，Unix 毫秒
    pub updated: u64,
}

pub fn projects_dir() -> PathBuf {
    let base = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".claude"));
    base.join("projects")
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
    files.into_iter().take(limit).filter_map(|(m, p)| meta(&p, millis(m))).collect()
}

fn meta(path: &Path, updated: u64) -> Option<Meta> {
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
    for v in lines(&tail) {
        if v["type"] == "ai-title" {
            if let Some(t) = v["aiTitle"].as_str() {
                title = t.to_string();
            }
        }
        if is_main(&v) && v["type"] == "assistant" {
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
    Some(Meta { id, cwd, title, preview: clip(&preview, 120), updated })
}

/// 按 ID 找会话文件。
pub fn find(dir: &Path, id: &str) -> Option<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    let name = format!("{id}.jsonl");
    std::fs::read_dir(dir).ok()?.flatten().map(|p| p.path().join(&name)).find(|p| p.is_file())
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
