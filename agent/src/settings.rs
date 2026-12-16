//! Kite 自己的设置（网页“设置”页），存在数据目录的 `settings.json`，对之后启动的 claude 进程生效。
//!
//! - **预测回复**：启动时 `--settings '{"promptSuggestionEnabled":true}'`，`initialize` 里再带 `promptSuggestions: true`
//!   （只开后者 claude 不发），每轮结束 claude 会多发一条 `prompt_suggestion`（和终端里输入框的灰字一样）。
//!   每次都要多调用一次模型，所以默认关。
//! - **上下文长度**：`CLAUDE_CODE_AUTO_COMPACT_WINDOW`，对话到这么长就自动压缩（10 万到 100 万，
//!   claude 再按模型自己的上限封顶）。不填 = claude 按模型的默认。
//! - **自动压缩**：关掉 = `DISABLE_AUTO_COMPACT=1`，上下文满了要自己压缩。
//! - **定时触发对话**：见 [`crate::warmup`]，不影响 claude 进程。

use std::path::Path;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::warmup::Warmup;

pub const COMPACT_MIN: u64 = 100_000;
pub const COMPACT_MAX: u64 = 1_000_000;

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub prompt_suggestions: bool,
    /// 上下文到多少 token 时自动压缩；None = 按模型默认
    #[serde(default)]
    pub compact_window: Option<u64>,
    #[serde(default = "yes")]
    pub auto_compact: bool,
    #[serde(default)]
    pub warmup: Warmup,
}

impl Default for Settings {
    fn default() -> Self {
        Self { prompt_suggestions: false, compact_window: None, auto_compact: true, warmup: Warmup::default() }
    }
}

impl Settings {
    pub fn load(data: &Path) -> Self {
        std::fs::read_to_string(data.join("settings.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, data: &Path) -> Result<()> {
        std::fs::create_dir_all(data)?;
        std::fs::write(data.join("settings.json"), serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// 网页发来的改动：只改带了的字段。`compact_window` 为 null 或 0 = 恢复默认
    pub fn patch(&self, v: &Value) -> Result<Self> {
        let mut s = self.clone();
        if let Some(b) = v.get("prompt_suggestions") {
            s.prompt_suggestions = b.as_bool().unwrap_or(false);
        }
        if let Some(b) = v.get("auto_compact") {
            s.auto_compact = b.as_bool().unwrap_or(true);
        }
        if let Some(w) = v.get("warmup") {
            s.warmup = s.warmup.patch(w)?;
        }
        if let Some(w) = v.get("compact_window") {
            s.compact_window = match w.as_u64().filter(|n| *n > 0) {
                None if w.is_null() || w.as_u64() == Some(0) => None,
                Some(n) if (COMPACT_MIN..=COMPACT_MAX).contains(&n) => Some(n),
                _ => bail!("上下文长度要在 10 万到 100 万之间"),
            };
        }
        Ok(s)
    }

    /// 启动 claude 时要加的环境变量
    pub fn env(&self) -> Vec<(String, String)> {
        let mut v = Vec::new();
        if !self.auto_compact {
            v.push(("DISABLE_AUTO_COMPACT".into(), "1".into()));
        } else if let Some(n) = self.compact_window {
            v.push(("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), n.to_string()));
        }
        v
    }

    /// 改了这些就要重启进程才生效（预测回复关掉不用：不显示就行）
    pub fn needs_restart(&self, old: &Settings) -> bool {
        self.env() != old.env() || (self.prompt_suggestions && !old.prompt_suggestions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn patch_and_env() {
        let s = Settings::default();
        assert!(s.env().is_empty());
        let s = s.patch(&json!({ "compact_window": 200000 })).unwrap();
        assert_eq!(s.env(), vec![("CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(), "200000".to_string())]);
        assert!(s.patch(&json!({ "compact_window": 5000 })).is_err());
        assert!(s.patch(&json!({ "compact_window": 2000000 })).is_err());
        assert_eq!(s.patch(&json!({ "compact_window": null })).unwrap().compact_window, None);
        let off = s.patch(&json!({ "auto_compact": false })).unwrap();
        assert_eq!(off.env(), vec![("DISABLE_AUTO_COMPACT".to_string(), "1".to_string())], "关了自动压缩就不设窗口");
        assert!(off.needs_restart(&s));
        let on = s.patch(&json!({ "prompt_suggestions": true })).unwrap();
        assert!(on.needs_restart(&s));
        assert!(!s.needs_restart(&on), "关掉预测回复不用重启");
    }

    #[test]
    fn old_file_without_fields_keeps_auto_compact_on() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert!(s.auto_compact && !s.prompt_suggestions);
    }
}
