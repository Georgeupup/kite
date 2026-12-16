//! 上传文件：网页把文件切成块，一块一块 `PUT /up?dir=…&name=…&id=…&off=…&total=…`，放进会话的工作目录。
//!
//! - 先写进目录里的隐藏文件 `.kite-upload-<id>.part`；每块的 `off` 必须等于已经收到的长度，不等就回 409 和实际长度，
//!   网页从那里接着传（断网重连、重发同一块都没事）
//! - 收齐后：普通文件改成原名（重名的加 ` (2)`，不覆盖）；`.zip` 解压成一个文件夹，压缩包本身删掉
//! - 共享成员的上传：所有文件操作都在一个单独的线程里以他的 Linux 用户（fsuid）做，权限由系统检查，
//!   他在自己目录里放的符号链接骗不了 agent 去写别处
//! - 单个文件最多 1GB；解压后最多 8GB、20 万个文件（防压缩炸弹）
//! - 两种去处：`dir=<工作目录>` 存进项目文件夹；`to=attach` 是只给这次对话用的附件，放在这个空间的附件目录里
//!   （每次上传一个子目录，claude 启动时用 `--add-dir` 允许读它），放了 30 天的清掉

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::spaces::RunAs;

/// 单个文件的上限
pub const MAX_FILE: u64 = 1 << 30;
/// 一块最大多少（网页每块 8MB，留点余量）
pub const MAX_CHUNK: usize = 16 << 20;
const MAX_UNZIPPED: u64 = 8 << 30;
const MAX_ENTRIES: usize = 200_000;
/// 没传完、被丢下的半截文件，放这么久就清掉
const STALE: Duration = Duration::from_secs(2 * 24 * 3600);
/// 附件留多久
const ATTACH_KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

#[derive(Debug, Clone)]
pub struct Chunk {
    pub name: String,
    pub id: String,
    pub off: u64,
    pub total: u64,
    pub cancel: bool,
}

/// 上传出错：带 HTTP 状态码
#[derive(Debug)]
pub struct UpErr {
    pub status: u16,
    pub body: Value,
}

impl UpErr {
    fn new(status: u16, msg: impl Into<String>) -> Self {
        UpErr { status, body: json!({ "error": msg.into() }) }
    }
}

impl From<anyhow::Error> for UpErr {
    fn from(e: anyhow::Error) -> Self {
        UpErr::new(500, format!("{e:#}"))
    }
}

impl Chunk {
    pub fn parse(q: &HashMap<String, String>) -> Result<Self, UpErr> {
        let num = |k: &str| q.get(k).and_then(|v| v.parse::<u64>().ok()).ok_or_else(|| UpErr::new(400, format!("缺少 {k}")));
        let c = Chunk {
            name: q.get("name").cloned().unwrap_or_default(),
            id: q.get("id").cloned().unwrap_or_default(),
            off: num("off").unwrap_or(0),
            total: num("total")?,
            cancel: q.get("cancel").is_some_and(|v| v == "1"),
        };
        check_id(&c.id).map_err(|e| UpErr::new(400, e.to_string()))?;
        check_file_name(&c.name).map_err(|e| UpErr::new(400, e.to_string()))?;
        if c.total > MAX_FILE {
            return Err(UpErr::new(413, "单个文件最多 1GB"));
        }
        Ok(c)
    }
}

/// 上传编号：网页随机生成，只能是字母、数字和 `-`
pub fn check_id(id: &str) -> Result<()> {
    if !(8..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        bail!("上传编号不对");
    }
    Ok(())
}

/// 文件名只能是一层，不能带路径
pub fn check_file_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 255 || name == "." || name == ".." || name.contains(['/', '\0']) {
        bail!("文件名不对：{name}");
    }
    Ok(())
}

// ---------- 同一个上传不能同时处理两块；收齐的结果记一会儿，网页没收到回执重发时照样给它 ----------

struct Book {
    busy: HashSet<String>,
    done: HashMap<String, (Instant, Value)>,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);

fn book<T>(f: impl FnOnce(&mut Book) -> T) -> T {
    let mut g = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    let b = g.get_or_insert_with(|| Book { busy: HashSet::new(), done: HashMap::new() });
    b.done.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(3600));
    f(b)
}

/// 收一块。`dir` 已经检查过在这个空间的根目录下面；附件的话 `attach` 是附件目录，`dir` 是它下面这次上传的子目录（没有就建）。
/// 阻塞，在 spawn_blocking 里调用
pub fn put(space: &str, run_as: Option<RunAs>, dir: PathBuf, c: Chunk, body: Vec<u8>, attach: Option<PathBuf>) -> Result<Value, UpErr> {
    let key = format!("{space}\u{0}{}", c.id);
    if let Some(v) = book(|b| b.done.get(&key).map(|(_, v)| v.clone())) {
        return Ok(v);
    }
    if !book(|b| b.busy.insert(key.clone())) {
        return Err(UpErr { status: 409, body: json!({ "busy": true }) });
    }
    let res = as_user(run_as, move || {
        if let Some(root) = &attach {
            if c.off == 0 {
                clean_old(root);
            }
            fs::create_dir_all(&dir).map_err(|e| UpErr::new(500, format!("建附件目录失败：{e}")))?;
        }
        write_chunk(&dir, &c, &body)
    });
    book(|b| {
        b.busy.remove(&key);
        if let Ok(v) = &res {
            if v["done"] == true {
                b.done.insert(key.clone(), (Instant::now(), v.clone()));
            }
        }
    });
    res
}

/// 以成员的身份做文件操作：新开一个线程，只改这个线程的 fsuid/fsgid 和附加组（glibc 的 setgroups 会改整个进程，所以直接用系统调用），
/// 线程结束就没了，不影响 agent 别的线程
fn as_user<T: Send + 'static>(run_as: Option<RunAs>, f: impl FnOnce() -> Result<T, UpErr> + Send + 'static) -> Result<T, UpErr> {
    std::thread::spawn(move || {
        if let Some(r) = &run_as {
            // SAFETY: 这几个系统调用只影响当前线程的凭据
            unsafe {
                if libc::syscall(libc::SYS_setgroups, 0usize, std::ptr::null::<libc::gid_t>()) != 0 {
                    return Err(UpErr::new(500, "切换用户失败（setgroups）"));
                }
                libc::setfsgid(r.gid);
                libc::setfsuid(r.uid);
                // 传个不合法的值只为读回当前值
                if libc::setfsuid(u32::MAX) as u32 != r.uid || libc::setfsgid(u32::MAX) as u32 != r.gid {
                    return Err(UpErr::new(500, "切换用户失败（setfsuid）"));
                }
            }
        }
        f()
    })
    .join()
    .map_err(|_| UpErr::new(500, "上传线程出错了"))?
}

/// 以这个空间的身份建好目录（附件目录：claude 启动前要有，`--add-dir` 才认）
pub fn ensure_dir(run_as: Option<RunAs>, dir: PathBuf) -> Result<()> {
    as_user(run_as, move || {
        fs::create_dir_all(&dir).map_err(|e| UpErr::new(500, e.to_string()))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|e| UpErr::new(500, e.to_string()))
    })
    .map_err(|e| anyhow!("{}", e.body["error"].as_str().unwrap_or("建目录失败")))
}

/// 附件目录里放了 30 天的子目录删掉
fn clean_old(root: &Path) {
    let Ok(rd) = fs::read_dir(root) else { return };
    for e in rd.filter_map(|e| e.ok()) {
        let Ok(m) = e.metadata() else { continue };
        let old = m.modified().ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|d| d > ATTACH_KEEP);
        if m.is_dir() && old {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

fn part_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!(".kite-upload-{id}.part"))
}

fn write_chunk(dir: &Path, c: &Chunk, body: &[u8]) -> Result<Value, UpErr> {
    let part = part_path(dir, &c.id);
    if c.cancel {
        let _ = fs::remove_file(&part);
        return Ok(json!({ "cancelled": true }));
    }
    let fresh = fs::symlink_metadata(&part).is_err();
    if fresh {
        if c.off != 0 {
            return Err(UpErr { status: 409, body: json!({ "have": 0 }) });
        }
        clean_stale(dir);
        if let Some(free) = free_space(dir) {
            // 压缩包还要解压，多留一份
            let need = if is_zip(&c.name) { c.total * 2 } else { c.total } + (64 << 20);
            if free < need {
                return Err(UpErr::new(507, format!("电脑磁盘空间不够（还剩 {}）", human(free))));
            }
        }
    }
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(&part)
        .map_err(|e| UpErr::new(if e.kind() == std::io::ErrorKind::PermissionDenied { 403 } else { 500 }, format!("没法在这个目录写文件：{e}")))?;
    let have = f.metadata().context("读上传进度")?.len();
    if have != c.off {
        return Err(UpErr { status: 409, body: json!({ "have": have }) });
    }
    if c.off + body.len() as u64 > c.total {
        return Err(UpErr::new(400, "数据比文件大小多"));
    }
    f.seek(SeekFrom::End(0)).context("写上传的文件")?;
    f.write_all(body).map_err(|e| UpErr::new(500, format!("写文件失败：{e}")))?;
    let have = c.off + body.len() as u64;
    if have < c.total {
        return Ok(json!({ "have": have }));
    }
    f.sync_all().ok();
    drop(f);
    Ok(finish(dir, &part, c)?)
}

/// 收齐了：改名或解压
fn finish(dir: &Path, part: &Path, c: &Chunk) -> Result<Value> {
    fs::set_permissions(part, fs::Permissions::from_mode(0o644)).ok();
    if is_zip(&c.name) {
        let tmp = dir.join(format!(".kite-unzip-{}", c.id));
        match unzip(part, &tmp) {
            Ok(files) => {
                let (src, name) = pick_root(&tmp, &c.name)?;
                let dest = unique(dir, &name);
                fs::rename(&src, &dest).with_context(|| format!("放到 {}", dest.display()))?;
                let _ = fs::remove_dir_all(&tmp);
                let _ = fs::remove_file(part);
                tracing::info!("上传并解压了 {}（{files} 个文件）→ {}", c.name, dest.display());
                return Ok(json!({ "done": true, "kind": "dir", "path": dest, "name": file_name(&dest), "files": files, "from": c.name }));
            }
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp);
                let dest = place(part, dir, &c.name)?;
                tracing::warn!("{} 解压失败，原样保存：{e:#}", c.name);
                return Ok(json!({ "done": true, "kind": "file", "path": dest, "name": file_name(&dest), "note": format!("压缩包解不开（{e:#}），已原样保存") }));
            }
        }
    }
    let dest = place(part, dir, &c.name)?;
    tracing::info!("上传了 {}（{}）", dest.display(), human(c.total));
    Ok(json!({ "done": true, "kind": "file", "path": dest, "name": file_name(&dest) }))
}

/// 半截文件改成正式名字：先硬链接（目标已存在会失败，不会覆盖别人的文件）再删掉原来的
fn place(part: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    for _ in 0..5 {
        let dest = unique(dir, name);
        match fs::hard_link(part, &dest) {
            Ok(()) => {
                let _ = fs::remove_file(part);
                return Ok(dest);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // 有的文件系统不支持硬链接
            Err(_) => {
                fs::rename(part, &dest).with_context(|| format!("放到 {}", dest.display()))?;
                return Ok(dest);
            }
        }
    }
    bail!("找不到不重名的文件名")
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn is_zip(name: &str) -> bool {
    name.len() > 4 && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".zip")
}

/// `dir` 下面不重名的路径：`a.txt` → `a (2).txt` → `a (3).txt`…
fn unique(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if fs::symlink_metadata(&p).is_err() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..10_000).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| fs::symlink_metadata(p).is_err()).unwrap_or(p)
}

/// 解压出来的东西放哪：压缩包里只有一个文件夹（比如把 `项目/` 整个压了），就用那个文件夹；否则用压缩包的名字
fn pick_root(tmp: &Path, zip_name: &str) -> Result<(PathBuf, String)> {
    let items: Vec<_> = fs::read_dir(tmp)?.filter_map(|e| e.ok()).collect();
    if let [one] = items.as_slice() {
        if one.file_type()?.is_dir() {
            return Ok((one.path(), one.file_name().to_string_lossy().into_owned()));
        }
    }
    let stem = &zip_name[..zip_name.len() - 4];
    Ok((tmp.to_path_buf(), if stem.is_empty() { "解压".into() } else { stem.to_string() }))
}

/// 压缩包里的文件名：标了 UTF-8 或者本来就是合法 UTF-8 的直接用；否则多半是中文 Windows 压的（GBK）
fn entry_name(raw: &[u8], fallback: &str) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    let (s, _, bad) = encoding_rs::GBK.decode(raw);
    if !bad {
        return s.into_owned();
    }
    fallback.to_string()
}

/// 压缩包里的路径 → 相对路径。`..`、绝对路径之类的不要；macOS 压缩时带的 `__MACOSX/`、`.DS_Store` 也不要
fn safe_rel(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            p if p.contains('\0') || p.len() > 255 => return None,
            p => out.push(p),
        }
    }
    let first = out.components().next()?;
    if first == Component::Normal("__MACOSX".as_ref()) || out.file_name().is_some_and(|n| n == ".DS_Store") {
        return None;
    }
    Some(out)
}

/// 解压到 `to`（新建的空目录）。返回解出来的文件数
fn unzip(zip: &Path, to: &Path) -> Result<usize> {
    let mut ar = zip::ZipArchive::new(File::open(zip)?).map_err(|e| anyhow!("{e}"))?;
    if ar.len() > MAX_ENTRIES {
        bail!("文件太多（{} 个）", ar.len());
    }
    fs::create_dir(to).with_context(|| format!("建 {}", to.display()))?;
    let mut left = MAX_UNZIPPED;
    let mut files = 0;
    for i in 0..ar.len() {
        let mut e = ar.by_index(i).map_err(|e| anyhow!("{e}"))?;
        let fallback = e.name().map(|s| s.into_owned()).unwrap_or_default();
        let Some(rel) = safe_rel(&entry_name(e.name_raw(), &fallback)) else { continue };
        let path = to.join(&rel);
        if e.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        if e.is_symlink() {
            continue;
        }
        if e.size() > left {
            bail!("解压后太大（超过 {}）", human(MAX_UNZIPPED));
        }
        if let Some(p) = path.parent() {
            fs::create_dir_all(p)?;
        }
        let exec = e.unix_mode().is_some_and(|m| m & 0o111 != 0);
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(if exec { 0o755 } else { 0o644 })
            .open(&path)
            .with_context(|| format!("写 {}", rel.display()))?;
        // 不信压缩包里写的大小，实际读的时候也数着
        let n = std::io::copy(&mut (&mut e).take(left + 1), &mut out).with_context(|| format!("解压 {}", rel.display()))?;
        if n > left {
            bail!("解压后太大（超过 {}）", human(MAX_UNZIPPED));
        }
        left -= n;
        files += 1;
    }
    Ok(files)
}

/// 清掉这个目录里放了很久的半截上传
fn clean_stale(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.filter_map(|e| e.ok()) {
        let n = e.file_name().to_string_lossy().into_owned();
        if !(n.starts_with(".kite-upload-") && n.ends_with(".part")) {
            continue;
        }
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|d| d > STALE);
        if old {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c 是以 0 结尾的路径，s 是够大的结构体
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(s.f_bavail as u64 * s.f_frsize as u64)
}

fn human(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.0} MB", n as f64 / (1u64 << 20) as f64),
        n => format!("{} KB", n.div_ceil(1024)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(name: &str, id: &str, off: u64, total: u64) -> Chunk {
        Chunk { name: name.into(), id: id.into(), off, total, cancel: false }
    }

    #[test]
    fn names() {
        assert!(check_file_name("报告.pdf").is_ok());
        for bad in ["", ".", "..", "a/b", "a\0b"] {
            assert!(check_file_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_id("abcd-1234-efgh").is_ok());
        assert!(check_id("short").is_err());
        assert!(check_id("../../etc/passwd-x").is_err());
        assert!(is_zip("a.ZIP") && !is_zip(".zip") && !is_zip("zip") && !is_zip("文件"));
    }

    #[test]
    fn safe_paths() {
        assert_eq!(safe_rel("a/./b\\c.txt"), Some(PathBuf::from("a/b/c.txt")));
        assert_eq!(safe_rel("/etc/passwd"), Some(PathBuf::from("etc/passwd")));
        assert_eq!(safe_rel("a/../../x"), None);
        assert_eq!(safe_rel("__MACOSX/a/._b"), None);
        assert_eq!(safe_rel("a/.DS_Store"), None);
        assert_eq!(safe_rel("//"), None);
    }

    #[test]
    fn gbk_names() {
        let (raw, _, _) = encoding_rs::GBK.encode("资料/说明.txt");
        assert_eq!(entry_name(&raw, "x"), "资料/说明.txt");
        assert_eq!(entry_name("数据.csv".as_bytes(), "x"), "数据.csv");
    }

    #[test]
    fn chunks_resume_and_dont_overwrite() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_path_buf();
        fs::write(dir.join("a.txt"), "old").unwrap();
        let id = "test-0000-aaaa";
        let r = put("", None, dir.clone(), chunk("a.txt", id, 0, 6), b"hel".to_vec(), None).unwrap();
        assert_eq!(r["have"], 3);
        // 重发同一块：告诉网页已经有 3 字节
        let e = put("", None, dir.clone(), chunk("a.txt", id, 0, 6), b"hel".to_vec(), None).unwrap_err();
        assert_eq!((e.status, e.body["have"].as_u64()), (409, Some(3)));
        // 多出来的不收
        assert_eq!(put("", None, dir.clone(), chunk("a.txt", id, 3, 6), b"loooo".to_vec(), None).unwrap_err().status, 400);
        let r = put("", None, dir.clone(), chunk("a.txt", id, 3, 6), b"lo!".to_vec(), None).unwrap();
        assert_eq!(r["done"], true);
        assert_eq!(r["name"], "a (2).txt");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(dir.join("a (2).txt")).unwrap(), "hello!");
        assert!(!part_path(&dir, id).exists());
        // 回执丢了再发一次：还是同样的结果
        assert_eq!(put("", None, dir.clone(), chunk("a.txt", id, 3, 6), b"lo!".to_vec(), None).unwrap()["name"], "a (2).txt");
        // 中途接着传：没有半截文件时 off 必须从 0 开始
        assert_eq!(put("", None, dir.clone(), chunk("b.txt", "test-0000-bbbb", 5, 9), b"x".to_vec(), None).unwrap_err().body["have"], 0);
        // 空文件
        assert_eq!(put("", None, dir.clone(), chunk("empty", "test-0000-cccc", 0, 0), vec![], None).unwrap()["done"], true);
        assert_eq!(fs::read(dir.join("empty")).unwrap().len(), 0);
        // 取消
        put("", None, dir.clone(), chunk("c.txt", "test-0000-dddd", 0, 9), b"abc".to_vec(), None).unwrap();
        let mut c = chunk("c.txt", "test-0000-dddd", 0, 9);
        c.cancel = true;
        put("", None, dir.clone(), c, vec![], None).unwrap();
        assert!(!part_path(&dir, "test-0000-dddd").exists());
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (n, data) in entries {
            if n.ends_with('/') {
                w.add_directory(*n, zip::write::SimpleFileOptions::default()).unwrap();
            } else {
                w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(data).unwrap();
            }
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn zips() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_path_buf();
        // 整个文件夹压的：直接用里面那个文件夹
        let z = make_zip(&[("项目/", b""), ("项目/a.txt", b"A"), ("项目/src/b.rs", b"B"), ("__MACOSX/项目/._a.txt", b"x"), ("../evil", b"x")]);
        let r = put("", None, dir.clone(), chunk("项目.zip", "zip-0000-aaaa", 0, z.len() as u64), z.clone(), None).unwrap();
        assert_eq!((r["kind"].as_str(), r["name"].as_str(), r["files"].as_u64()), (Some("dir"), Some("项目"), Some(2)));
        assert_eq!(fs::read_to_string(dir.join("项目/src/b.rs")).unwrap(), "B");
        assert!(!dir.join("项目.zip").exists() && !dir.join("__MACOSX").exists() && !d.path().parent().unwrap().join("evil").exists());
        // 再传一次：不覆盖，起个新名字
        let r = put("", None, dir.clone(), chunk("项目.zip", "zip-0000-bbbb", 0, z.len() as u64), z, None).unwrap();
        assert_eq!(r["name"], "项目 (2)");
        // 散装的几个文件：放进以压缩包命名的文件夹
        let z = make_zip(&[("x.txt", b"x"), ("y/z.txt", b"z")]);
        let r = put("", None, dir.clone(), chunk("散装.zip", "zip-0000-cccc", 0, z.len() as u64), z, None).unwrap();
        assert_eq!(r["name"], "散装");
        assert_eq!(fs::read_to_string(dir.join("散装/y/z.txt")).unwrap(), "z");
        // 不是 zip：原样保存，附说明
        let r = put("", None, dir.clone(), chunk("坏.zip", "zip-0000-dddd", 0, 3), b"bad".to_vec(), None).unwrap();
        assert_eq!((r["kind"].as_str(), r["name"].as_str()), (Some("file"), Some("坏.zip")));
        assert!(r["note"].as_str().unwrap().contains("解不开"));
        assert!(fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(".kite-")));
    }

    /// 成员的上传以他的身份写：文件归他；他在自己目录里放个指向 root 私有目录的符号链接也写不进去（要 root 才能跑）
    #[test]
    fn writes_as_member() {
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        use std::os::unix::fs::{chown, MetadataExt};
        let d = tempfile::tempdir().unwrap();
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o711)).unwrap();
        let secret = d.path().join("secret");
        fs::create_dir(&secret).unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o700)).unwrap();
        let home = d.path().join("amy");
        fs::create_dir(&home).unwrap();
        let uid = 60998;
        chown(&home, Some(uid), Some(uid)).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        let me = || Some(RunAs { uid, gid: uid, user: "kite60998".into(), home: home.clone() });
        let r = put("amy", me(), home.clone(), chunk("a.txt", "mem-0000-aaaa", 0, 2), b"hi".to_vec(), None).unwrap();
        assert_eq!(fs::metadata(home.join("a.txt")).unwrap().uid(), uid, "{r}");
        // 他自己的目录里放个符号链接指向 root 的私有目录，再往那里传
        std::os::unix::fs::symlink(&secret, home.join("link")).unwrap();
        let e = put("amy", me(), home.join("link"), chunk("b.txt", "mem-0000-bbbb", 0, 2), b"hi".to_vec(), None).unwrap_err();
        assert_eq!(e.status, 403, "{:?}", e.body);
        assert!(!secret.join("b.txt").exists());
        // 别人的 .part 是符号链接：不跟着走
        std::os::unix::fs::symlink(secret.join("x"), part_path(&home, "mem-0000-cccc")).unwrap();
        assert!(put("amy", me(), home.clone(), chunk("c.txt", "mem-0000-cccc", 0, 2), b"hi".to_vec(), None).is_err());
        assert!(!secret.join("x").exists());
        // 压缩包解出来的也归他
        let z = make_zip(&[("p/q.txt", b"q")]);
        put("amy", me(), home.clone(), chunk("p.zip", "mem-0000-dddd", 0, z.len() as u64), z, None).unwrap();
        assert_eq!(fs::metadata(home.join("p/q.txt")).unwrap().uid(), uid);
        assert_eq!(fs::metadata(home.join("p")).unwrap().uid(), uid);
        // agent 自己的线程身份没被改动
        assert_eq!(unsafe { libc::setfsuid(u32::MAX) }, 0);
    }

    #[test]
    fn attachments_go_to_their_own_dir_and_old_ones_are_cleaned() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("attachments");
        fs::create_dir_all(root.join("old")).unwrap();
        let month_ago = SystemTime::now() - Duration::from_secs(31 * 24 * 3600);
        File::open(root.join("old")).unwrap().set_modified(month_ago).unwrap();
        fs::create_dir_all(root.join("recent")).unwrap();
        let r = put("", None, root.join("att-0000"), chunk("说明.pdf", "att-0000-aaaa", 0, 3), b"pdf".to_vec(), Some(root.clone())).unwrap();
        assert_eq!(r["path"], root.join("att-0000/说明.pdf").display().to_string());
        assert!(!root.join("old").exists() && root.join("recent").exists());
    }
}
