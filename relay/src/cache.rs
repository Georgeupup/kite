//! 网页文件缓存：电脑发来的、带 `immutable` 的响应（`/assets/` 下文件名带内容哈希的 JS、CSS、字体，
//! 还有对话里的图片 `/img/…`）存在服务器内存里，下次直接给浏览器，不用再跨太平洋去电脑拿一趟。
//!
//! 按“电脑 + 路径”分开存，一台电脑的图片不会给到别人。总量超过上限时丢掉最久没用的。
//! 电脑连上来时顺手把首页引用的文件预先拉一遍（`prewarm`），第一次打开也快。
//! `index.html` 不缓存：它是 `no-cache`，每次都要去电脑确认，电脑更新后马上能用上新版本。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;

use crate::db::now;
use crate::tunnel::{Agent, Head};

/// 总共最多缓存多少
const MAX_TOTAL: usize = 128 << 20;
/// 单个文件超过这个就不缓存
const MAX_ONE: usize = 8 << 20;

pub struct Entry {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
    used: std::sync::atomic::AtomicU64,
}

impl Entry {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// 浏览器带来的条件头说明它手里那份还是这个：回 304 就行
    pub fn not_modified(&self, if_none_match: Option<&str>, if_modified_since: Option<&str>) -> bool {
        match (if_none_match, self.header("etag")) {
            (Some(inm), Some(e)) => inm.split(',').any(|t| t.trim() == e || t.trim() == "*"),
            (Some(_), None) => false,
            (None, _) => if_modified_since.is_some() && if_modified_since == self.header("last-modified"),
        }
    }
}

#[derive(Default)]
pub struct Cache {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    map: HashMap<String, Arc<Entry>>,
    total: usize,
}

fn key(computer: &str, path: &str) -> String {
    format!("{computer}\n{path}")
}

/// 只缓存成功、明确说了内容不会变的响应
pub fn cacheable(head: &Head, body: &Bytes) -> bool {
    head.status == 200
        && body.len() <= MAX_ONE
        && head.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("cache-control") && v.contains("immutable"))
}

impl Cache {
    pub fn get(&self, computer: &str, path: &str) -> Option<Arc<Entry>> {
        let e = self.inner.lock().unwrap().map.get(&key(computer, path)).cloned()?;
        e.used.store(now(), std::sync::atomic::Ordering::Relaxed);
        Some(e)
    }

    pub fn put(&self, computer: &str, path: &str, head: &Head, body: &Bytes) {
        if !cacheable(head, body) {
            return;
        }
        let e = Arc::new(Entry { status: head.status, headers: head.headers.clone(), body: body.clone(), used: now().into() });
        let mut g = self.inner.lock().unwrap();
        g.total += e.body.len();
        if let Some(old) = g.map.insert(key(computer, path), e) {
            g.total -= old.body.len();
        }
        // 超了：按最久没用的顺序丢
        if g.total > MAX_TOTAL {
            let mut by_age: Vec<(u64, String)> = g.map.iter().map(|(k, e)| (e.used.load(std::sync::atomic::Ordering::Relaxed), k.clone())).collect();
            by_age.sort();
            for (_, k) in by_age {
                if g.total <= MAX_TOTAL * 3 / 4 {
                    break;
                }
                if let Some(old) = g.map.remove(&k) {
                    g.total -= old.body.len();
                }
            }
        }
    }

    /// 电脑被移除：它的缓存也清掉
    pub fn forget(&self, computer: &str) {
        let prefix = format!("{computer}\n");
        let mut g = self.inner.lock().unwrap();
        let gone: Vec<String> = g.map.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
        for k in gone {
            if let Some(old) = g.map.remove(&k) {
                g.total -= old.body.len();
            }
        }
    }

    #[cfg(test)]
    fn total(&self) -> usize {
        self.inner.lock().unwrap().total
    }
}

/// 预先要拉的文件类型（字体只拉 woff2，Safari、Chrome 都用它）
const PREWARM_EXT: [&str; 3] = [".js", ".css", ".woff2"];

/// 文本里引用到的 `assets/` 下的文件名：`/assets/x-hash.js`、`./katex-hash.js`、`url(/assets/f-hash.woff2)` 都认
fn refs(text: &str) -> Vec<String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let mut out = Vec::new();
    for (i, _) in text.match_indices(|c: char| c == '.') {
        // 从这个点往两边扩成一个文件名，再看扩展名对不对
        let start = text[..i].rfind(|c: char| !ok(c)).map(|p| p + 1).unwrap_or(0);
        let end = text[i..].find(|c: char| !ok(c)).map(|p| i + p).unwrap_or(text.len());
        let name = &text[start..end];
        if !PREWARM_EXT.iter().any(|e| name.ends_with(e)) || !name.contains('-') || name.starts_with('.') {
            continue;
        }
        let p = format!("/assets/{name}");
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// 电脑连上来后：拉首页，顺着首页、JS、CSS 里的引用把文件都拉一遍放进缓存
pub async fn prewarm(cache: Arc<Cache>, agent: Arc<Agent>, computer: String, who: crate::tunnel::Who) {
    let mut queue = vec!["/".to_string()];
    let mut seen: HashSet<String> = HashSet::new();
    let (mut fetched, mut bytes) = (0usize, 0usize);
    while let Some(p) = queue.pop() {
        if !seen.insert(p.clone()) || seen.len() > 300 || bytes > 32 << 20 {
            continue;
        }
        let body = match cache.get(&computer, &p) {
            Some(e) => e.body.clone(),
            None => match agent.get(&who, &p, vec![]).await {
                Ok((head, body)) if head.status == 200 => {
                    cache.put(&computer, &p, &head, &body);
                    fetched += 1;
                    bytes += body.len();
                    body
                }
                Ok(_) => continue,
                Err(_) => return, // 电脑又断了
            },
        };
        if p == "/" || p.ends_with(".js") || p.ends_with(".css") {
            if let Ok(t) = std::str::from_utf8(&body) {
                queue.extend(refs(t).into_iter().filter(|r| !seen.contains(r)));
            }
        }
    }
    if fetched > 0 {
        tracing::info!("电脑 {computer} 的网页文件预先缓存了 {fetched} 个（{} KB）", bytes / 1024);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(cc: &str) -> Head {
        Head { status: 200, headers: vec![("cache-control".into(), cc.into()), ("etag".into(), "\"e\"".into())] }
    }

    #[test]
    fn only_immutable_is_cached_per_computer() {
        let c = Cache::default();
        let b = Bytes::from_static(b"x");
        c.put("pc1", "/index.html", &head("no-cache"), &b);
        assert!(c.get("pc1", "/index.html").is_none());
        c.put("pc1", "/assets/a-1.js", &head("private, max-age=31536000, immutable"), &b);
        let e = c.get("pc1", "/assets/a-1.js").unwrap();
        assert!(e.not_modified(Some("\"e\""), None));
        assert!(!e.not_modified(Some("\"other\""), None));
        assert!(!e.not_modified(None, None));
        assert!(c.get("pc2", "/assets/a-1.js").is_none(), "别的电脑拿不到");
        c.forget("pc1");
        assert!(c.get("pc1", "/assets/a-1.js").is_none());
        assert_eq!(c.total(), 0);
    }

    #[test]
    fn evicts_when_full() {
        let c = Cache::default();
        let big = Bytes::from(vec![0u8; MAX_ONE]);
        for i in 0..20 {
            c.put("pc", &format!("/assets/f-{i}.js"), &head("immutable"), &big);
        }
        assert!(c.total() <= MAX_TOTAL);
        assert!(c.get("pc", "/assets/f-19.js").is_some(), "最新的还在");
    }

    #[test]
    fn finds_asset_refs() {
        let html = r#"<script type="module" crossorigin src="/assets/index-CGlZnYvo.js"></script><link rel="stylesheet" href="/assets/index-CihoksJy.css">"#;
        assert_eq!(refs(html), vec!["/assets/index-CGlZnYvo.js", "/assets/index-CihoksJy.css"]);
        let js = r#"import("./katex-B1x2y3z4.js");const a="assets/katex-C-EwFotM.css";x.y.z();"#;
        assert_eq!(refs(js), vec!["/assets/katex-B1x2y3z4.js", "/assets/katex-C-EwFotM.css"]);
        let css = "src:url(/assets/KaTeX_AMS-Regular-BQhdFMY1.woff2) format(\"woff2\"),url(/assets/KaTeX_AMS-Regular-DMm9YOAa.woff)";
        assert_eq!(refs(css), vec!["/assets/KaTeX_AMS-Regular-BQhdFMY1.woff2"]);
    }
}
