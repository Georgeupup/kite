//! 订阅额度：跑一次 `claude -p /usage`，取它附带的结构化 `usage_report.rate_limits`。
//!
//! `/usage` 是本地命令，不调用模型、不消耗额度。我们不读、不碰 claude 的登录令牌，只用官方命令行给出的结果。
//! 结果缓存 2 分钟，避免手机频繁刷新时反复起进程。额度按账号算，每个账号（`CLAUDE_CONFIG_DIR`）分开缓存。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::Mutex;

const TTL: Duration = Duration::from_secs(120);
const TIMEOUT: Duration = Duration::from_secs(40);

type Slot = Arc<Mutex<Option<(Instant, Value)>>>;

pub struct Usage {
    program: PathBuf,
    /// 配置目录（本机账号是空路径）→ 缓存
    cache: std::sync::Mutex<HashMap<PathBuf, Slot>>,
}

impl Usage {
    pub fn new(program: PathBuf) -> Self {
        Self { program, cache: Default::default() }
    }

    /// `rate_limits`：`{limits: [{kind, group, percent, resets_at, scope, severity, is_active}], extra_usage}`。
    /// `config_dir`：哪个账号（None = 本机账号）
    pub async fn get(&self, config_dir: Option<&Path>, force: bool) -> Result<Value> {
        let key = config_dir.map(Path::to_path_buf).unwrap_or_default();
        let slot = self.cache.lock().unwrap_or_else(|e| e.into_inner()).entry(key).or_default().clone();
        let mut cache = slot.lock().await;
        if let Some((at, v)) = cache.as_ref() {
            if !force && at.elapsed() < TTL {
                return Ok(v.clone());
            }
        }
        let v = self.fetch(config_dir).await?;
        *cache = Some((Instant::now(), v.clone()));
        Ok(v)
    }

    async fn fetch(&self, config_dir: Option<&Path>) -> Result<Value> {
        // 在空目录里跑，不加载任何项目的 CLAUDE.md、hooks、MCP
        let dir = std::env::temp_dir().join("kite-usage");
        std::fs::create_dir_all(&dir)?;
        let mut cmd = Command::new(&self.program);
        if let Some(d) = config_dir {
            cmd.env("CLAUDE_CONFIG_DIR", d);
        }
        let out = tokio::time::timeout(
            TIMEOUT,
            cmd.args(["-p", "/usage", "--no-session-persistence", "--strict-mcp-config", "--output-format", "stream-json", "--verbose"])
                .current_dir(&dir)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| anyhow!("claude /usage 超时"))??;
        parse(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| anyhow!("没拿到额度信息（可能不是订阅登录）"))
    }
}

pub fn parse(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| v.get("usage_report").map(|r| r["rate_limits"].clone()))
        .filter(|r| !r.is_null())
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_rate_limits() {
        let out = "{\"type\":\"system\"}\n{\"type\":\"assistant\",\"usage_report\":{\"rate_limits\":{\"limits\":[{\"kind\":\"session\",\"percent\":61}]}}}\n";
        assert_eq!(super::parse(out).unwrap()["limits"][0]["percent"], 61);
        assert!(super::parse("{\"usage_report\":{\"rate_limits\":null}}").is_none());
    }
}
