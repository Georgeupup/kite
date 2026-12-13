//! 发给网页的消息瘦身。内存里的对话记录保持原样，只有发出去的那份变小：
//!
//! - 工具输出、工具参数里的长文字截到 [`TEXT_MAX`] 字（网页最多也只显示这么多）；
//! - base64 图片换成地址 `/img/<epoch>/<会话>/<序号>/<第几张>`，网页用到时再取，浏览器会缓存；
//! - 工具参数网页只用来起标题（第一行）和显示改动（前 40 行），截到 [`INPUT_MAX`] 字；
//! - 思考块只留文字（签名去掉；大多数思考块本来就是空的，有内容的是 Claude 写给你看的进度说明）；
//! - 网页不用的东西去掉：跟 `message` 重复的 `tool_use_result`、`message` 里除了内容以外的字段（用量、模型、编号……）。
//!
//! 一段截了很多屏的对话从几 MB 降到几百 KB，手机隔着海外服务器打开也快。

use std::sync::OnceLock;
use std::time::SystemTime;

use base64::Engine;
use serde_json::{json, Map, Value};

pub const TEXT_MAX: usize = 4000;
pub const INPUT_MAX: usize = 2000;

/// 这次 agent 启动的代号。会话的序号只在一次运行里稳定，网页的缓存和图片地址都带上它
pub fn epoch() -> u64 {
    static E: OnceLock<u64> = OnceLock::new();
    *E.get_or_init(|| crate::history::millis(SystemTime::now()))
}

fn clip(s: &str) -> Value {
    clip_to(s, TEXT_MAX)
}

fn clip_to(s: &str, max: usize) -> Value {
    if s.chars().count() <= max {
        return json!(s);
    }
    let mut t: String = s.chars().take(max).collect();
    t.push_str("\n…");
    json!(t)
}

/// 参数里的长字符串截短（只看第一层，比如 Write 的 content、Edit 的 old_string）
fn clip_input(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), if let Value::String(s) = v { clip_to(s, INPUT_MAX) } else { v.clone() })).collect()),
        other => other.clone(),
    }
}

/// 消息里的图片块，按网页编号的顺序：内容里的图片，和工具结果里的图片，从前到后
pub fn image_blocks(m: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    for c in m["message"]["content"].as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("image") => out.push(c),
            Some("tool_result") => out.extend(c["content"].as_array().into_iter().flatten().filter(|x| x["type"] == "image")),
            _ => {}
        }
    }
    out
}

/// 第 `n` 张图片：(类型, 字节)
pub fn image(m: &Value, n: usize) -> Option<(String, Vec<u8>)> {
    let b = image_blocks(m).into_iter().nth(n)?;
    let data = b["source"]["data"].as_str()?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    Some((b["source"]["media_type"].as_str().unwrap_or("image/png").to_string(), bytes))
}

fn image_ref(b: &Value, sid: &str, seq: u64, n: &mut usize) -> Value {
    let v = if b["source"]["type"] == "base64" {
        json!({ "type": "image", "source": { "type": "url", "url": format!("/img/{}/{sid}/{seq}/{n}", epoch()), "media_type": b["source"]["media_type"] } })
    } else {
        b.clone()
    };
    *n += 1;
    v
}

/// 发给网页的那份
pub fn slim(m: &Value, sid: &str) -> Value {
    let (Some(obj), Some(content)) = (m.as_object(), m["message"]["content"].as_array()) else { return m.clone() };
    let seq = m["_seq"].as_u64().unwrap_or(0);
    let mut n = 0;
    let content: Vec<Value> = content
        .iter()
        .map(|c| match c["type"].as_str() {
            Some("image") => image_ref(c, sid, seq, &mut n),
            Some("tool_result") => {
                let mut r = c.clone();
                r["content"] = match &c["content"] {
                    Value::String(s) => clip(s),
                    Value::Array(a) => Value::Array(
                        a.iter()
                            .map(|x| match x["type"].as_str() {
                                Some("image") => image_ref(x, sid, seq, &mut n),
                                Some("text") => json!({ "type": "text", "text": clip(x["text"].as_str().unwrap_or_default()) }),
                                _ => x.clone(),
                            })
                            .collect(),
                    ),
                    other => other.clone(),
                };
                r
            }
            Some("tool_use") => {
                let mut r = c.clone();
                r["input"] = clip_input(&c["input"]);
                r
            }
            Some("thinking") => match c["thinking"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                Some(t) => json!({ "type": "thinking", "thinking": clip(t) }),
                None => json!({ "type": "thinking" }),
            },
            Some("redacted_thinking") => json!({ "type": "thinking" }),
            _ => c.clone(),
        })
        .collect();
    let mut out: Map<String, Value> = obj.iter().filter(|(k, _)| !matches!(k.as_str(), "tool_use_result" | "toolUseResult" | "message")).map(|(k, v)| (k.clone(), v.clone())).collect();
    out.insert("message".into(), json!({ "role": m["message"]["role"], "content": content }));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(data: &str) -> Value {
        json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": data } })
    }

    #[test]
    fn long_outputs_are_clipped_and_images_become_links() {
        let long = "字".repeat(TEXT_MAX + 50);
        let m = json!({ "type": "user", "_seq": 7, "tool_use_result": { "stdout": long },
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "text", "text": long }, png("aGk=")] },
                png("eW8="),
            ] } });
        let s = slim(&m, "abc");
        assert!(s.get("tool_use_result").is_none());
        let inner = &s["message"]["content"][0]["content"];
        assert_eq!(inner[0]["text"].as_str().unwrap().chars().count(), TEXT_MAX + 2);
        assert_eq!(inner[1]["source"]["url"], format!("/img/{}/abc/7/0", epoch()));
        assert_eq!(s["message"]["content"][1]["source"]["url"], format!("/img/{}/abc/7/1", epoch()));
        assert!(!s.to_string().contains("eW8="));
        // 编号和取图一致
        assert_eq!(image(&m, 0).unwrap().1, b"hi");
        assert_eq!(image(&m, 1).unwrap().1, b"yo");
        assert!(image(&m, 2).is_none());
    }

    #[test]
    fn assistant_keeps_text_tools_and_thinking_text_but_not_signatures() {
        let m = json!({ "type": "assistant", "_seq": 1, "message": { "role": "assistant", "model": "claude-x", "usage": { "input_tokens": 1 }, "content": [
            { "type": "thinking", "thinking": "想了很久", "signature": "x".repeat(500) },
            { "type": "text", "text": "好的" },
            { "type": "tool_use", "id": "t", "name": "Write", "input": { "file_path": "/a", "content": "a".repeat(TEXT_MAX * 3) } },
        ] } });
        let s = slim(&m, "abc");
        assert!(s["message"].get("usage").is_none() && s["message"].get("model").is_none());
        assert_eq!(s["message"]["role"], "assistant");
        assert_eq!(s["message"]["content"][0], json!({ "type": "thinking", "thinking": "想了很久" }));
        let empty = json!({ "type": "assistant", "message": { "role": "assistant", "content": [{ "type": "thinking", "thinking": "", "signature": "x" }] } });
        assert_eq!(slim(&empty, "abc")["message"]["content"][0], json!({ "type": "thinking" }));
        assert_eq!(s["message"]["content"][1]["text"], "好的");
        assert_eq!(s["message"]["content"][2]["input"]["file_path"], "/a");
        assert_eq!(s["message"]["content"][2]["input"]["content"].as_str().unwrap().chars().count(), INPUT_MAX + 2);
    }

    #[test]
    fn other_messages_pass_through() {
        let m = json!({ "type": "kite_note", "text": "x", "_seq": 3 });
        assert_eq!(slim(&m, "abc"), m);
    }
}
