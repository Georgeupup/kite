//! 论文项目里自定义的 LaTeX 宏（`\newcommand{\vct}[1]{\boldsymbol{#1}}` 这类）。
//! Claude 在对话里照论文的写法写公式，网页的 KaTeX 不认识这些宏会显示成红字；
//! 这里扫会话目录下的 .tex / .sty，把定义整理成 KaTeX 的 `macros`（名字 → 展开），网页渲染时带上。

use serde_json::{Map, Value};
use std::path::Path;

/// 往下最多找几层目录（论文常把前言放在 sections/、tex/ 之类的子目录里）
const MAX_DEPTH: usize = 3;
const MAX_FILES: usize = 200;
const MAX_FILE_BYTES: u64 = 1 << 20;
const SKIP_DIRS: &[&str] = &["node_modules", "target", "build", "dist", "out", "venv", "__pycache__"];

/// 扫 `dir` 下的 .tex / .sty，返回 `{ "\\vct": "\\boldsymbol{#1}", … }`
pub fn scan(dir: &Path) -> Value {
    let mut files = Vec::new();
    collect(dir, 0, &mut files);
    // 先 .sty 再 .tex，同类按路径：后读到的覆盖先读到的，和 LaTeX 里 \renewcommand 一个意思
    files.sort_by_key(|p| (p.extension().is_some_and(|e| e == "tex"), p.clone()));
    let mut out = Map::new();
    for f in files {
        if let Ok(src) = std::fs::read_to_string(&f) {
            parse(&src, &mut out);
        }
    }
    Value::Object(out)
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut subdirs = Vec::new();
    for e in rd.flatten() {
        if out.len() >= MAX_FILES {
            return;
        }
        let name = e.file_name();
        let name = name.to_string_lossy();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if depth < MAX_DEPTH && !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_ref()) {
                subdirs.push(e.path());
            }
        } else if ft.is_file() && (name.ends_with(".tex") || name.ends_with(".sty")) && e.metadata().is_ok_and(|m| m.len() <= MAX_FILE_BYTES) {
            out.push(e.path());
        }
    }
    for d in subdirs {
        collect(&d, depth + 1, out);
    }
}

/// 从一份 TeX 源码里找宏定义，写进 `out`
pub fn parse(src: &str, out: &mut Map<String, Value>) {
    let s = strip_comments(src);
    let mut i = 0;
    while let Some(off) = s[i..].find('\\') {
        let at = i + off;
        let (cmd, next) = read_cs(&s, at);
        i = next.max(at + 1);
        let r = match cmd {
            "\\newcommand" | "\\renewcommand" | "\\providecommand" => newcommand(&s, next).map(|(n, body, end)| (n, body, end, cmd == "\\providecommand")),
            "\\DeclareMathOperator" => operator(&s, next).map(|(n, body, end)| (n, body, end, false)),
            "\\def" | "\\gdef" => def(&s, next).map(|(n, body, end)| (n, body, end, false)),
            "\\let" => let_(&s, next).map(|(n, body, end)| (n, body, end, false)),
            _ => None,
        };
        if let Some((name, body, end, provide)) = r {
            i = end;
            // 带 @ 的是宏包内部用的，对话里不会出现
            if name.contains('@') || (provide && out.contains_key(&name)) {
                continue;
            }
            out.insert(name, Value::String(clean(&body)));
        }
    }
}

/// 去掉 `%` 开头的注释（`\%` 不算）
fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let mut prev_bs = false;
        let mut cut = line.len();
        for (k, c) in line.char_indices() {
            if c == '%' && !prev_bs {
                cut = k;
                break;
            }
            prev_bs = c == '\\' && !prev_bs;
        }
        out.push_str(&line[..cut]);
        out.push('\n');
    }
    out
}

fn skip_ws(s: &str, mut i: usize) -> usize {
    let b = s.as_bytes();
    while i < b.len() && (b[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// 读 `at` 处的控制序列（`\name` 或 `\` 加一个符号），返回它和后面的位置
fn read_cs(s: &str, at: usize) -> (&str, usize) {
    let b = s.as_bytes();
    if at >= b.len() || b[at] != b'\\' {
        return ("", at);
    }
    let mut j = at + 1;
    while j < b.len() && (b[j].is_ascii_alphabetic() || b[j] == b'@') {
        j += 1;
    }
    if j == at + 1 {
        // \, \; \! 这类单个符号；落在 UTF-8 字符中间就不算
        j = (at + 2).min(b.len());
        if !s.is_char_boundary(j) {
            return ("", at + 1);
        }
    }
    (&s[at..j], j)
}

/// 读 `{…}`（括号要配对），返回里面的内容和后面的位置
fn group(s: &str, i: usize) -> Option<(&str, usize)> {
    let b = s.as_bytes();
    let i = skip_ws(s, i);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut j = i;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[i + 1..j], j + 1));
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// 读 `[…]`
fn bracket(s: &str, i: usize) -> Option<(&str, usize)> {
    let i = skip_ws(s, i);
    if s.as_bytes().get(i) != Some(&b'[') {
        return None;
    }
    let end = i + s[i..].find(']')?;
    Some((&s[i + 1..end], end + 1))
}

/// 宏名：`{\name}` 或直接 `\name`
fn macro_name(s: &str, i: usize) -> Option<(String, usize)> {
    let i = skip_ws(s, i);
    if let Some((inner, end)) = group(s, i) {
        let inner = inner.trim();
        let (cs, rest) = read_cs(inner, 0);
        return (!cs.is_empty() && rest == inner.len()).then(|| (cs.to_string(), end));
    }
    let (cs, end) = read_cs(s, i);
    (!cs.is_empty()).then(|| (cs.to_string(), end))
}

fn star(s: &str, i: usize) -> (bool, usize) {
    let j = skip_ws(s, i);
    if s.as_bytes().get(j) == Some(&b'*') { (true, j + 1) } else { (false, i) }
}

/// `\newcommand*{\name}[n][默认]{body}`
fn newcommand(s: &str, i: usize) -> Option<(String, String, usize)> {
    let (_, i) = star(s, i);
    let (name, i) = macro_name(s, i)?;
    let (n, i) = match bracket(s, i) {
        Some((n, j)) => (n.trim().parse::<usize>().ok()?, j),
        None => (0, i),
    };
    let (default, i) = match bracket(s, i) {
        Some((d, j)) if n > 0 => (Some(d), j),
        _ => (None, i),
    };
    let (body, end) = group(s, i)?;
    let body = match default {
        // KaTeX 的宏没有可选参数：按不传可选参数的写法算，#1 用默认值，后面的参数往前挪一位
        Some(d) => {
            let mut b = body.replace("#1", d);
            for k in 2..=n.min(9) {
                b = b.replace(&format!("#{k}"), &format!("#{}", k - 1));
            }
            b
        }
        None => body.to_string(),
    };
    Some((name, body, end))
}

/// `\DeclareMathOperator*{\name}{text}`
fn operator(s: &str, i: usize) -> Option<(String, String, usize)> {
    let (limits, i) = star(s, i);
    let (name, i) = macro_name(s, i)?;
    let (text, end) = group(s, i)?;
    Some((name, format!("\\operatorname{}{{{text}}}", if limits { "*" } else { "" }), end))
}

/// `\def\name#1#2{body}`；带分隔符的参数（`\def\a#1.{…}`）不管
fn def(s: &str, i: usize) -> Option<(String, String, usize)> {
    let (name, i) = macro_name(s, i)?;
    let open = i + s[i..].find('{')?;
    let params: String = s[i..open].chars().filter(|c| !c.is_whitespace()).collect();
    let ok = params.is_empty() || (params.len() % 2 == 0 && params.as_bytes().chunks(2).enumerate().all(|(k, p)| p[0] == b'#' && p[1] == b'1' + k as u8));
    if !ok {
        return None;
    }
    let (body, end) = group(s, open)?;
    Some((name, body.to_string(), end))
}

/// `\let\a\b` 或 `\let\a=\b`
fn let_(s: &str, i: usize) -> Option<(String, String, usize)> {
    let (name, i) = macro_name(s, i)?;
    let mut i = skip_ws(s, i);
    if s.as_bytes().get(i) == Some(&b'=') {
        i = skip_ws(s, i + 1);
    }
    let (target, end) = read_cs(s, i);
    (!target.is_empty()).then(|| (name, target.to_string(), end))
}

/// KaTeX 不认识、在公式里也没用的东西去掉
fn clean(body: &str) -> String {
    let b = body.trim().replace("\\xspace", "");
    let b = b.trim();
    match b.strip_prefix("\\ensuremath") {
        Some(rest) => match group(rest, 0) {
            Some((inner, end)) if rest[end..].trim().is_empty() => inner.trim().to_string(),
            _ => b.to_string(),
        },
        None => b.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macros(src: &str) -> Map<String, Value> {
        let mut m = Map::new();
        parse(src, &mut m);
        m
    }

    #[test]
    fn common_definitions() {
        let m = macros(
            r"\newcommand{\vct}[1]{\boldsymbol{#1}}
              \newcommand*\pack{\mathcal{P}}  % 注释里的 \newcommand{\bad}{x} 不算
              \renewcommand{\Re}{\operatorname{Re}}
              \DeclareMathOperator*{\argmin}{arg\,min}
              \DeclareMathOperator{\tr}{tr}
              \def\R{\mathbb{R}}
              \def\pair#1#2{(#1,#2)}
              \let\eps\varepsilon
              \newcommand{\E}{\ensuremath{\mathbb{E}}\xspace}
              \newcommand{\nrm}[2][2]{\|#2\|_{#1}}
              \makeatletter\def\kite@x{1}\makeatother",
        );
        assert_eq!(m["\\vct"], "\\boldsymbol{#1}");
        assert_eq!(m["\\pack"], "\\mathcal{P}");
        assert_eq!(m["\\Re"], "\\operatorname{Re}");
        assert_eq!(m["\\argmin"], "\\operatorname*{arg\\,min}");
        assert_eq!(m["\\tr"], "\\operatorname{tr}");
        assert_eq!(m["\\R"], "\\mathbb{R}");
        assert_eq!(m["\\pair"], "(#1,#2)");
        assert_eq!(m["\\eps"], "\\varepsilon");
        assert_eq!(m["\\E"], "\\mathbb{E}");
        assert_eq!(m["\\nrm"], "\\|#1\\|_{2}");
        assert!(!m.contains_key("\\bad"));
        assert!(!m.contains_key("\\kite@x"));
    }

    #[test]
    fn nested_braces_and_provide() {
        let m = macros(r"\newcommand{\set}[1]{\left\{#1\right\}} \newcommand{\a}{x} \providecommand{\a}{y} \newcommand{\b}{{\bf b}}");
        assert_eq!(m["\\set"], "\\left\\{#1\\right\\}");
        assert_eq!(m["\\a"], "x");
        assert_eq!(m["\\b"], "{\\bf b}");
    }

    #[test]
    fn scans_subdirectories() {
        let d = std::env::temp_dir().join(format!("kite-tex-{}", std::process::id()));
        std::fs::create_dir_all(d.join("tex")).unwrap();
        std::fs::create_dir_all(d.join("node_modules")).unwrap();
        std::fs::write(d.join("main.tex"), r"\newcommand{\vct}[1]{\mathbf{#1}}").unwrap();
        std::fs::write(d.join("tex/defs.sty"), r"\newcommand{\vct}[1]{\boldsymbol{#1}} \newcommand{\pack}{P}").unwrap();
        std::fs::write(d.join("node_modules/x.tex"), r"\newcommand{\junk}{J}").unwrap();
        let m = scan(&d);
        std::fs::remove_dir_all(&d).ok();
        assert_eq!(m["\\vct"], "\\mathbf{#1}", ".tex 后读，覆盖 .sty 里的");
        assert_eq!(m["\\pack"], "P");
        assert!(m.get("\\junk").is_none());
    }
}
