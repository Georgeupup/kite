//! 定时触发对话（“开窗”）：在设好的时间点，用每个登录了的 Claude 账号自动发一句很短的话，
//! 让订阅的 5 小时额度窗口提前开始计时。
//!
//! 窗口从窗口外的第一条消息开始算，5 小时后重置（按到秒，不取整点，见 `/usage` 的 `resets_at`）。
//! 比如工作时间是 10–12、14–17、20–24 点，在 7、12、17、22 点各开一次窗：
//! 上午用 7–12 的窗口，下午用 12–17 的，晚上 17–22 和 22–3 两个，每段开工时都是新额度。
//!
//! 发之前先跑一次 `/usage`（本地命令，不耗额度）看当前窗口：
//! - 已经重置了或者看不到：马上发；
//! - 还开着（你正在用，或者上一次开的还没到期）：这次不白发，改成在它重置后 30 秒再唤醒一次。
//!   唤醒时间存在 `warmup-wakes.json`，Kite 重启了也记得。唤醒时如果已经有了新窗口
//!   （重置后你自己先发了消息），就不用再发了。
//!
//! 发的那一句：Haiku、不带工具、不加载 MCP / 设置 / 技能、不留对话记录，一次约 600 token。

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

pub const DEFAULT_TIMES: [&str; 4] = ["07:00", "12:00", "17:00", "22:00"];
const MAX_TIMES: usize = 12;
/// 重置后多等一会儿再发，免得发在旧窗口的最后几秒里
const AFTER_RESET: u64 = 30;
/// 唤醒时间过了这么久还没唤醒（电脑关着、Kite 没在跑）：作废，等下一个时间点，免得半夜补发打乱安排
const WAKE_STALE: u64 = 30 * 60;
const WAKES_FILE: &str = "warmup-wakes.json";
const TIMEOUT: Duration = Duration::from_secs(90);

fn default_times() -> Vec<String> {
    DEFAULT_TIMES.iter().map(|s| s.to_string()).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Warmup {
    #[serde(default)]
    pub enabled: bool,
    /// 每天几点发，`HH:MM`，按 `tz_offset` 的时区算
    #[serde(default = "default_times")]
    pub times: Vec<String>,
    /// 你那边比 UTC 早多少分钟（东八区 480）。电脑上的时区不一定是你的，所以由网页带过来
    #[serde(default)]
    pub tz_offset: i32,
}

impl Default for Warmup {
    fn default() -> Self {
        Self { enabled: false, times: default_times(), tz_offset: 0 }
    }
}

impl Warmup {
    pub fn patch(&self, v: &Value) -> Result<Self> {
        let mut w = self.clone();
        if let Some(b) = v.get("enabled") {
            w.enabled = b.as_bool().unwrap_or(false);
        }
        if let Some(t) = v.get("times") {
            w.times = clean_times(t.as_array().ok_or_else(|| anyhow!("时间格式不对"))?)?;
        }
        if let Some(z) = v.get("tz_offset") {
            w.tz_offset = z.as_i64().filter(|z| z.abs() <= 14 * 60).ok_or_else(|| anyhow!("时区不对"))? as i32;
        }
        Ok(w)
    }

    /// 这一刻（本地的第几天、第几分钟）是不是该发了
    pub fn due(&self, minute: u32) -> bool {
        self.enabled && self.times.iter().any(|t| parse_hm(t) == Some(minute))
    }
}

/// `7:05` / `07:05` → 425
pub fn parse_hm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && s.trim().len() <= 5).then_some(h * 60 + m)
}

fn clean_times(v: &[Value]) -> Result<Vec<String>> {
    let mut mins = Vec::new();
    for t in v {
        let m = t.as_str().and_then(parse_hm).ok_or_else(|| anyhow!("时间要写成 07:00 这样"))?;
        if !mins.contains(&m) {
            mins.push(m);
        }
    }
    if mins.len() > MAX_TIMES {
        bail!("最多 {MAX_TIMES} 个时间点");
    }
    mins.sort_unstable();
    Ok(mins.into_iter().map(|m| format!("{:02}:{:02}", m / 60, m % 60)).collect())
}

/// Unix 秒 → 那个时区的（第几天，当天第几分钟）
pub fn local_minute(now_sec: u64, tz_offset: i32) -> (i64, u32) {
    let t = now_sec as i64 + tz_offset as i64 * 60;
    (t.div_euclid(86_400), (t.rem_euclid(86_400) / 60) as u32)
}

/// `2026-12-15T07:49:59.604745+00:00` → Unix 秒
pub fn parse_time(s: &str) -> Option<u64> {
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, mo, da) = (d.next()??, d.next()??, d.next()??);
    let (clock, off) = match rest.find(['+', '-', 'Z']) {
        Some(i) => rest.split_at(i),
        None => (rest, "Z"),
    };
    let mut c = clock.split(':');
    let (h, mi) = (c.next()?.parse::<i64>().ok()?, c.next()?.parse::<i64>().ok()?);
    let sec = c.next().map(|x| x.split('.').next().unwrap_or("0").parse::<i64>().ok()).unwrap_or(Some(0))?;
    let off = if off == "Z" {
        0
    } else {
        let sign = if off.starts_with('-') { -1 } else { 1 };
        let (oh, om) = off[1..].split_once(':').unwrap_or((&off[1..], "0"));
        sign * (oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60)
    };
    // 公历日期 → 从 1970-01-01 起的天数（Howard Hinnant 的算法）
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + sec - off).ok()
}

/// `/usage` 的 `rate_limits` 里 5 小时窗口的重置时间
pub fn session_reset(rate_limits: &Value) -> Option<u64> {
    rate_limits["limits"]
        .as_array()?
        .iter()
        .find(|l| l["kind"] == "session" || l["group"] == "session" || l["kind"] == "five_hour")
        .and_then(|l| l["resets_at"].as_str().and_then(parse_time).or_else(|| l["resets_at"].as_u64()))
}

#[derive(Debug, PartialEq)]
pub enum Plan {
    Now,
    /// 窗口还开着：到这个时间（Unix 秒，重置后 30 秒）再唤醒
    At(u64),
}

pub fn plan(resets_at: Option<u64>, now: u64) -> Plan {
    match resets_at {
        Some(r) if r > now => Plan::At(r + AFTER_RESET),
        _ => Plan::Now,
    }
}

/// 账号 ID → 什么时候再唤醒（Unix 秒）
pub type Wakes = HashMap<String, u64>;

pub fn load_wakes(data: &Path) -> Wakes {
    std::fs::read_to_string(data.join(WAKES_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_wakes(data: &Path, w: &Wakes) {
    let r = std::fs::create_dir_all(data).and_then(|_| std::fs::write(data.join(WAKES_FILE), serde_json::to_vec_pretty(w).unwrap_or_default()));
    if let Err(e) = r {
        tracing::warn!("保存定时唤醒失败：{e}");
    }
}

/// 取出到点的唤醒（从表里删掉）；过时太久的直接作废、不返回
pub fn take_due(w: &mut Wakes, now: u64) -> Vec<String> {
    let due: Vec<(String, u64)> = w.iter().filter(|(_, at)| **at <= now).map(|(k, at)| (k.clone(), *at)).collect();
    due.into_iter()
        .filter_map(|(id, at)| {
            w.remove(&id);
            (now - at <= WAKE_STALE).then_some(id)
        })
        .collect()
}

/// 用这个账号发一句很短的话
pub async fn ping(program: &Path, config_dir: Option<&Path>) -> Result<()> {
    // 和 /usage 一样在空目录里跑，不加载任何项目的东西
    let dir = std::env::temp_dir().join("kite-usage");
    std::fs::create_dir_all(&dir)?;
    let mut cmd = Command::new(program);
    if let Some(d) = config_dir {
        cmd.env("CLAUDE_CONFIG_DIR", d);
    }
    #[rustfmt::skip]
    let args = [
        "-p", "ok", "--model", "haiku", "--tools", "", "--disable-slash-commands", "--strict-mcp-config",
        "--setting-sources", "", "--system-prompt", "Reply with just: ok", "--no-session-persistence", "--output-format", "json",
    ];
    let out = tokio::time::timeout(TIMEOUT, cmd.args(args).current_dir(&dir).stdin(std::process::Stdio::null()).kill_on_drop(true).output())
        .await
        .map_err(|_| anyhow!("超时没回"))??;
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    if v["type"] == "result" && v["is_error"] == false {
        return Ok(());
    }
    let why = v["result"].as_str().map(String::from).unwrap_or_else(|| String::from_utf8_lossy(&out.stderr).trim().chars().take(200).collect());
    bail!("{}", if why.is_empty() { "claude 没有正常回复".into() } else { why })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn times_are_cleaned() {
        let w = Warmup::default().patch(&json!({ "times": ["22:00", "7:00", "07:00", "12:30"] })).unwrap();
        assert_eq!(w.times, ["07:00", "12:30", "22:00"]);
        assert!(Warmup::default().patch(&json!({ "times": ["24:00"] })).is_err());
        assert!(Warmup::default().patch(&json!({ "times": ["7"] })).is_err());
        assert!(Warmup::default().patch(&json!({ "tz_offset": 2000 })).is_err());
    }

    #[test]
    fn due_follows_the_users_time_zone() {
        let w = Warmup { enabled: true, times: vec!["07:00".into()], tz_offset: 480 };
        // 2026-12-14 23:00 UTC = 东八区 12-15 07:00
        let now = parse_time("2026-12-14T23:00:20Z").unwrap();
        let (day, min) = local_minute(now, w.tz_offset);
        assert!(w.due(min));
        assert_eq!(local_minute(now + 86_400, 480).0, day + 1);
        assert!(!Warmup { enabled: false, ..w.clone() }.due(min));
        assert!(!w.due(local_minute(now, 0).1), "按 UTC 算就不是 7 点");
    }

    #[test]
    fn parses_usage_times() {
        assert_eq!(parse_time("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(parse_time("2026-12-15T07:49:59.604745+00:00"), parse_time("2026-12-15T15:49:59+08:00"));
        assert_eq!(parse_time("2000-03-01T00:00:00+00:00"), Some(951_868_800));
        let limits = json!({ "limits": [
            { "kind": "weekly_all", "group": "weekly", "resets_at": "2026-12-19T19:59:59+00:00" },
            { "kind": "session", "group": "session", "resets_at": "2026-12-15T07:49:59.6+00:00" },
        ] });
        assert_eq!(session_reset(&limits), parse_time("2026-12-15T07:49:59Z"));
        assert_eq!(session_reset(&json!({ "limits": [] })), None);
    }

    #[test]
    fn plans_around_the_open_window() {
        assert_eq!(plan(None, 1000), Plan::Now);
        assert_eq!(plan(Some(900), 1000), Plan::Now, "已经重置了");
        assert_eq!(plan(Some(1060), 1000), Plan::At(1090), "快重置了：重置后 30 秒唤醒");
        assert_eq!(plan(Some(1000 + 3 * 3600), 1000), Plan::At(1000 + 3 * 3600 + 30), "离重置还远也不跳过，挪到重置后");
    }

    #[test]
    fn wakes_fire_once_and_stale_ones_are_dropped() {
        let t = 100_000;
        let mut w: Wakes = [("a".to_string(), t), ("b".to_string(), t + 5000), ("c".to_string(), t - WAKE_STALE - 10)].into();
        assert_eq!(take_due(&mut w, t + 10), vec!["a".to_string()], "c 过时太久，作废");
        assert_eq!(w.keys().collect::<Vec<_>>(), vec!["b"]);
        assert!(take_due(&mut w, t + 10).is_empty(), "到点的只取一次");
        let dir = tempfile::tempdir().unwrap();
        save_wakes(dir.path(), &w);
        assert_eq!(load_wakes(dir.path()), w);
    }
}
