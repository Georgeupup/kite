//! 共享给朋友：同一台电脑上每个人一个“空间”，彼此看不见。
//!
//! - **主人**（登录这台电脑的 Kite 账号）的空间就是原来的样子：会话根目录 `--root`，对话记录在 `~/.claude/projects`，
//!   claude 以 agent 自己的身份运行。
//! - **成员**（主人在 relay 上共享给的账号）各有一个 Linux 用户 `kite<UID>`，家目录兼工作目录 `<friends>/<名字>`（700，
//!   只有他自己和 root 进得去），claude 以这个用户身份运行，对话记录写在他自己的 `~/.claude` 里。
//!   容器没有建命名空间的权限（bwrap、Claude Code 的 sandbox 都用不了），隔离只靠 Linux 用户和文件权限。
//!
//! UID 从 [`UID_BASE`] 起分配，记在 `<数据目录>/friends.json`；容器重建后 `/etc/passwd` 回到镜像原样，
//! agent 启动时按这个文件把用户补建回来，UID 不变，E 盘上文件的归属就还对得上。
//!
//! 成员用主人的 Claude 账号：主人在电脑上运行 `claude setup-token`，把令牌贴进设置页，存在 `<数据目录>/friend-token`（0600），
//! 成员的 claude 通过 `CLAUDE_CODE_OAUTH_TOKEN` 拿到。成员看得到这个令牌（它在自己进程的环境变量里），不想共享了就吊销。
//!
//! 没有沙箱，成员的进程还能连本机端口：用 iptables 拒绝成员的 UID 连本机的 agent 端口、mihomo 控制端口等（[`Spaces::firewall`]），
//! agent 自己也只认 root 发起的本机连接（server.rs）。
//!
//! 文件权限也要收紧（[`Spaces::harden`]）：Windows 里新建的文件夹、root 在 `/tmp` 里写的东西默认所有人可读，
//! mihomo 的配置（有代理的账号密码）每次容器启动都重新生成。所以有成员时每分钟查一遍，把“其他人”的权限去掉。
//! 没有成员时什么都不动。

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::{chown, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};

/// 主人空间的名字
pub const OWNER: &str = "";
/// 成员的 UID 从这里开始，到 [`UID_MAX`] 为止（防火墙按这个范围拦）
pub const UID_BASE: u32 = 60100;
pub const UID_MAX: u32 = 60999;
const CHAIN: &str = "KITE_FRIENDS";

/// claude 以谁的身份运行
#[derive(Clone, Debug)]
pub struct RunAs {
    pub uid: u32,
    pub gid: u32,
    pub user: String,
    pub home: PathBuf,
}

#[derive(Debug)]
pub struct Space {
    /// 主人是空字符串，成员是他的 Kite 用户名
    pub name: String,
    /// 只能在这下面开会话
    pub root: PathBuf,
    /// 对话记录（claude 的 `projects` 目录）
    pub projects: PathBuf,
    /// 成员：以这个 Linux 用户运行；主人：None
    pub run_as: Option<RunAs>,
}

impl Space {
    pub fn owner(root: PathBuf, projects: PathBuf) -> Self {
        Space { name: OWNER.into(), root, projects, run_as: None }
    }

    pub fn is_owner(&self) -> bool {
        self.name == OWNER
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Kite 用户名能不能直接当文件夹名用（relay 只允许小写字母、数字和 `_ . -`，这里再防一次 `..` 之类）
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && !name.starts_with(['.', '-'])
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c));
    if !ok {
        bail!("用户名 {name:?} 不能用作文件夹名");
    }
    Ok(())
}

pub struct Spaces {
    owner: Arc<Space>,
    /// 成员的家目录都在这下面
    base: PathBuf,
    data: PathBuf,
    /// 成员连不了的本机端口
    block_ports: Vec<u16>,
    /// 成员不能看的地方（见 [`Spaces::harden`]）
    private: Vec<PathBuf>,
    /// 成员的流量只能从这个网卡出去（mihomo 的 TUN）
    exit: String,
    /// 名字 → UID
    uids: Mutex<BTreeMap<String, u32>>,
    ready: Mutex<HashMap<String, Arc<Space>>>,
}

impl Spaces {
    pub fn new(owner: Space, base: PathBuf, data: PathBuf, block_ports: Vec<u16>) -> Self {
        let uids = std::fs::read_to_string(data.join("friends.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { owner: Arc::new(owner), base, data, block_ports, private: Vec::new(), exit: "mihomo0".into(), uids: Mutex::new(uids), ready: Mutex::default() }
    }

    /// 成员的流量只能从哪个网卡出去
    pub fn with_exit(mut self, exit: String) -> Self {
        self.exit = exit;
        self
    }

    /// 另外要对成员藏起来的地方（`/tmp`、`/etc/mihomo` 这类）
    pub fn with_private(mut self, paths: Vec<PathBuf>) -> Self {
        self.private = paths;
        self
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    /// 已经准备好的空间（主人的一直在）
    pub fn get(&self, name: &str) -> Option<Arc<Space>> {
        if name == OWNER {
            return Some(self.owner.clone());
        }
        lock(&self.ready).get(name).cloned()
    }

    /// 拿到这个名字的空间，第一次用时建好 Linux 用户、家目录和防火墙规则。会跑外部命令，在阻塞线程里调用
    pub fn resolve(&self, name: &str) -> Result<Arc<Space>> {
        if let Some(s) = self.get(name) {
            return Ok(s);
        }
        check_name(name)?;
        if !is_root() {
            bail!("kitecode 不是以 root 运行，没法给共享的成员建单独的用户");
        }
        let uid = self.uid_of(name)?;
        let sp = Arc::new(self.provision(name, uid)?);
        self.guard();
        lock(&self.ready).insert(name.to_string(), sp.clone());
        tracing::info!("成员 {name} 的空间就绪：用户 kite{uid}，目录 {}", sp.root.display());
        Ok(sp)
    }

    /// 启动时：把记过的成员都补建回来（容器重建后 Linux 用户没了）
    pub fn restore(&self) {
        let names: Vec<String> = lock(&self.uids).keys().cloned().collect();
        for n in names {
            if let Err(e) = self.resolve(&n) {
                tracing::warn!("恢复成员 {n} 的空间失败：{e:#}");
            }
        }
    }

    fn uid_of(&self, name: &str) -> Result<u32> {
        let mut m = lock(&self.uids);
        if let Some(u) = m.get(name) {
            return Ok(*u);
        }
        let taken = passwd_uids();
        let uid = (UID_BASE..=UID_MAX).find(|u| !m.values().any(|x| x == u) && !taken.contains(u)).context("成员太多了")?;
        m.insert(name.to_string(), uid);
        std::fs::create_dir_all(&self.data)?;
        std::fs::write(self.data.join("friends.json"), serde_json::to_vec_pretty(&*m)?)?;
        Ok(uid)
    }

    fn provision(&self, name: &str, uid: u32) -> Result<Space> {
        let user = format!("kite{uid}");
        let home = self.base.join(name);
        // 上一层：root 的，别人只能穿过去、不能列出里面有谁
        std::fs::create_dir_all(&self.base).with_context(|| format!("建 {}", self.base.display()))?;
        chown(&self.base, Some(0), Some(0))?;
        std::fs::set_permissions(&self.base, std::fs::Permissions::from_mode(0o711))?;
        if !group_exists(uid) {
            run("groupadd", &["-g", &uid.to_string(), &user])?;
        }
        if !passwd_uids().contains(&uid) {
            run("useradd", &["-u", &uid.to_string(), "-g", &uid.to_string(), "-M", "-d", &home.display().to_string(), "-s", "/bin/bash", &user])?;
        }
        for d in [home.clone(), home.join(".tmp")] {
            std::fs::create_dir_all(&d).with_context(|| format!("建 {}", d.display()))?;
            chown(&d, Some(uid), Some(uid))?;
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(Space {
            name: name.to_string(),
            root: home.clone(),
            projects: home.join(".claude").join("projects"),
            run_as: Some(RunAs { uid, gid: uid, user, home }),
        })
    }

    /// 防火墙和文件权限都查一遍（启动时、加成员时、之后每分钟）
    pub fn guard(&self) {
        self.firewall();
        self.harden();
    }

    /// 把成员不该看到的东西的“其他人”权限去掉（只在有成员时做）：
    /// - 主人的根目录：本身 711（成员要穿过它进自己的家目录，但列不出里面有什么），里面除了放成员家目录的那个文件夹，每一项去掉其他人权限；
    /// - 带粘滞位的目录（`/tmp`）：里面 root 的东西去掉其他人权限（X11 的套接字目录除外）；
    /// - 其他目录（`/etc/mihomo`）：目录本身去掉其他人权限，进都进不去。
    pub fn harden(&self) -> usize {
        if lock(&self.uids).is_empty() || !is_root() {
            return 0;
        }
        let mut n = 0;
        let root = &self.owner.root;
        if system_dir(root) {
            tracing::warn!("根目录 {} 是系统目录，不收紧它的权限：共享的成员能看到里面的东西", root.display());
        } else {
            n += set_mode(root, |m| (m & !0o007) | 0o001);
            for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
                let p = e.path();
                if p != self.base {
                    n += set_mode(&p, |m| m & !0o007);
                }
            }
        }
        for dir in &self.private {
            n += hide(dir);
        }
        if n > 0 {
            tracing::info!("收紧了 {n} 处文件权限，共享的成员看不到");
        }
        n
    }

    /// 成员的网络只能从 mihomo 出去（[`Spaces::exit`]，默认 `mihomo0`），一个口子都不留：
    /// 1. 连本机的 agent、mihomo 控制端口这些（[`Spaces::block_ports`]）：拒绝；
    /// 2. 防火墙里给别的程序开的直连地址（looklook 的白名单、上游代理服务器……）：拒绝。mihomo 对 `looklook.dev` 也是直连，
    ///    朋友拿真实 IP 连过去会被 mihomo 直接放出去，所以这些地址走 mihomo 也不行；
    /// 3. 本机（`lo`）：放行；
    /// 4. 走 mihomo 的 TCP、发往 53 端口的 DNS（mihomo 截下来自己解析）：放行。别的 UDP 不行：
    ///    mihomo 对名叫 `looklook` 的进程的 UDP 是直连的，朋友把程序改个名就能绕过代理；
    /// 5. 其余一律拒绝（`eth0` 直连、IPv4 以外的出口）。
    ///
    /// 规则放在单独的链里，挂在 OUTPUT 最前面；容器里别的脚本可能会重建 OUTPUT 或改直连白名单，
    /// 所以定时调一次，规则对不上就整条链重建。返回规则条数（没做事是 0）
    pub fn firewall(&self) -> usize {
        if lock(&self.uids).is_empty() || !is_root() {
            return 0;
        }
        let rules = self.friend_rules(&direct_destinations(&iptables_save()));
        let ipt = |args: &[&str]| Command::new("iptables").args(["-w", "5"]).args(args).output().map(|o| o.status.success()).unwrap_or(false);
        if !ipt(&["-L", CHAIN, "-n"]) && !ipt(&["-N", CHAIN]) {
            tracing::warn!("建 iptables 链 {CHAIN} 失败：成员的网络没被限制");
            return 0;
        }
        let have = Command::new("iptables").args(["-w", "5", "-S", CHAIN]).output().map(|o| String::from_utf8_lossy(&o.stdout).lines().filter(|l| l.starts_with("-A ")).count()).unwrap_or(0);
        let same = have == rules.len()
            && rules.iter().all(|r| {
                let mut a = vec!["-C", CHAIN];
                a.extend(r.iter().map(String::as_str));
                ipt(&a)
            });
        if !same {
            // 先在新链里建好、挂上，再撤掉旧链、改名：中间不会有一刻没规则
            let tmp = format!("{CHAIN}_NEW");
            if !ipt(&["-N", &tmp]) {
                ipt(&["-F", &tmp]);
            }
            for r in &rules {
                let mut a = vec!["-A", tmp.as_str()];
                a.extend(r.iter().map(String::as_str));
                if !ipt(&a) {
                    tracing::warn!("加 iptables 规则失败（{}）：成员的网络可能没被限制", r.join(" "));
                }
            }
            if ipt(&["-C", "OUTPUT", "-j", &tmp]) || ipt(&["-I", "OUTPUT", "1", "-j", &tmp]) {
                while ipt(&["-D", "OUTPUT", "-j", CHAIN]) {}
                ipt(&["-F", CHAIN]);
                ipt(&["-X", CHAIN]);
                ipt(&["-E", &tmp, CHAIN]);
            }
            tracing::info!("成员的网络规则已更新：只能经 {} 出去", self.exit);
        }
        if !ipt(&["-C", "OUTPUT", "-j", CHAIN]) && !ipt(&["-I", "OUTPUT", "1", "-j", CHAIN]) {
            tracing::warn!("挂 iptables 规则失败：成员的网络没被限制");
        }
        rules.len()
    }

    /// 链里该有的规则（不含 `-A 链名`）
    fn friend_rules(&self, direct: &[String]) -> Vec<Vec<String>> {
        let range = format!("{UID_BASE}-{UID_MAX}");
        let who = |v: &[&str]| -> Vec<String> {
            let mut r: Vec<String> = vec!["-m".into(), "owner".into(), "--uid-owner".into(), range.clone()];
            r.extend(v.iter().map(|s| s.to_string()));
            r
        };
        let mut rules = Vec::new();
        if !self.block_ports.is_empty() {
            let ports = self.block_ports.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
            let mut r = vec!["-p".to_string(), "tcp".into()];
            r.extend(who(&["-m", "addrtype", "--dst-type", "LOCAL", "-m", "multiport", "--dports", &ports, "-j", "REJECT", "--reject-with", "tcp-reset"]));
            rules.push(r);
        }
        for d in direct {
            rules.push(who(&["-d", d, "-j", "REJECT"]));
        }
        rules.push(who(&["-o", "lo", "-j", "RETURN"]));
        let mut tcp = vec!["-p".to_string(), "tcp".into()];
        tcp.extend(who(&["-o", &self.exit, "-j", "RETURN"]));
        rules.push(tcp);
        let mut dns = vec!["-p".to_string(), "udp".into()];
        dns.extend(who(&["-o", &self.exit, "-m", "udp", "--dport", "53", "-j", "RETURN"]));
        rules.push(dns);
        rules.push(who(&["-j", "REJECT"]));
        rules
    }

    fn token_file(&self) -> PathBuf {
        self.data.join("friend-token")
    }

    /// 成员用的 Claude 令牌（`claude setup-token` 生成的）
    pub fn token(&self) -> Option<String> {
        std::fs::read_to_string(self.token_file()).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
    }

    /// 存令牌；None = 删掉（成员就用不了 Claude 了）
    pub fn set_token(&self, token: Option<&str>) -> Result<()> {
        let p = self.token_file();
        match token.map(str::trim).filter(|t| !t.is_empty()) {
            None => match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            },
            Some(t) => {
                if t.starts_with("http") {
                    bail!("这是授权页的链接，不是令牌。点“生成”，打开链接授权后，把页面上的授权码贴回去");
                }
                if !t.starts_with("sk-ant-oat") || t.len() < 60 || t.len() > 400 || !t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    bail!("这不像 claude setup-token 给的令牌（应该以 sk-ant-oat 开头）");
                }
                std::fs::create_dir_all(&self.data)?;
                let tmp = p.with_extension("tmp");
                std::fs::write(&tmp, t)?;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
                std::fs::rename(&tmp, &p)?;
                Ok(())
            }
        }
    }
}

pub fn is_root() -> bool {
    euid() == 0
}

/// agent 自己的有效 UID（`/proc/self` 的属主）
pub fn euid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX)
}

/// `/` 或者系统目录：收紧它下面每一项的权限会把系统弄坏（成员连 claude 都运行不了）
fn system_dir(p: &Path) -> bool {
    let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    p.parent().is_none()
        || ["/usr", "/etc", "/bin", "/sbin", "/lib", "/lib64", "/var", "/opt", "/home", "/run", "/dev", "/proc", "/sys", "/srv", "/boot", "/tmp"]
            .iter()
            .any(|s| p.starts_with(s))
}

/// 改权限（不跟随软链接）；真的改了返回 1
fn set_mode(p: &Path, f: impl Fn(u32) -> u32) -> usize {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if m.file_type().is_symlink() {
        return 0;
    }
    let old = m.permissions().mode() & 0o7777;
    let new = f(old);
    if new == old {
        return 0;
    }
    match std::fs::set_permissions(p, std::fs::Permissions::from_mode(new)) {
        Ok(()) => 1,
        Err(e) => {
            tracing::warn!("改 {} 的权限失败：{e}", p.display());
            0
        }
    }
}

fn hide(dir: &Path) -> usize {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::symlink_metadata(dir) else { return 0 };
    if !m.is_dir() {
        return set_mode(dir, |m| m & !0o007);
    }
    if m.mode() & 0o1000 == 0 {
        return set_mode(dir, |m| m & !0o007);
    }
    // 粘滞位目录（/tmp）：大家都要用，只藏 root 自己的东西
    let mut n = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if [".X11-unix", ".ICE-unix", ".XIM-unix", ".font-unix", ".Test-unix"].contains(&name.as_ref()) {
            continue;
        }
        if e.metadata().is_ok_and(|m| m.uid() == 0) {
            n += set_mode(&e.path(), |m| m & !0o007);
        }
    }
    n
}

fn iptables_save() -> String {
    Command::new("iptables").args(["-w", "5", "-S"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// 防火墙里给别的程序开的直连目标地址（`-d`），我们自己的链除外
fn direct_destinations(rules: &str) -> Vec<String> {
    let mut v: Vec<String> = rules
        .lines()
        .filter(|l| l.starts_with("-A ") && !l.starts_with(&format!("-A {CHAIN} ")))
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            let i = w.iter().position(|x| *x == "-d")?;
            w.get(i + 1).map(|d| d.to_string())
        })
        // 本机地址交给 lo 那条规则管
        .filter(|d| !d.starts_with("127."))
        .collect();
    v.sort();
    v.dedup();
    v
}

fn run(prog: &str, args: &[&str]) -> Result<()> {
    let o = Command::new(prog).args(args).output().with_context(|| format!("运行 {prog} 失败"))?;
    if !o.status.success() {
        bail!("{prog} {} 失败：{}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

fn passwd_uids() -> Vec<u32> {
    ids_in("/etc/passwd", 2)
}

fn group_exists(gid: u32) -> bool {
    ids_in("/etc/group", 2).contains(&gid)
}

fn ids_in(file: &str, col: usize) -> Vec<u32> {
    std::fs::read_to_string(file).unwrap_or_default().lines().filter_map(|l| l.split(':').nth(col)?.parse().ok()).collect()
}

/// 成员的 claude 的环境变量：从空的开始，只给必要的。agent 自己的环境里有代理的账号密码，不能漏给成员
pub fn friend_env(r: &RunAs, token: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![
        ("PATH".into(), "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into()),
        ("HOME".into(), r.home.display().to_string()),
        ("USER".into(), r.user.clone()),
        ("LOGNAME".into(), r.user.clone()),
        ("SHELL".into(), "/bin/bash".into()),
        ("TMPDIR".into(), r.home.join(".tmp").display().to_string()),
        ("CLAUDE_CODE_OAUTH_TOKEN".into(), token.into()),
    ];
    for k in ["LANG", "LC_ALL", "TZ", "TERM"] {
        if let Ok(x) = std::env::var(k) {
            v.push((k.into(), x));
        }
    }
    if !v.iter().any(|(k, _)| k == "LANG") {
        v.push(("LANG".into(), "C.UTF-8".into()));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["amy", "a.b", "x_1", "bob-2"] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", ".", "..", ".x", "-x", "A", "a/b", "a b", &"x".repeat(33)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn owner_space_and_token() {
        let d = tempfile::tempdir().unwrap();
        let s = Spaces::new(Space::owner("/r".into(), "/p".into()), d.path().join("f"), d.path().into(), vec![8000]);
        assert!(s.get(OWNER).unwrap().is_owner());
        assert!(s.get("amy").is_none());
        assert!(s.token().is_none());
        assert!(s.set_token(Some("has space")).is_err());
        assert!(s.set_token(Some("https://claude.ai/oauth/authorize?abc")).is_err(), "授权链接不是令牌");
        assert!(s.set_token(Some("sk-ant-oat01-short")).is_err());
        let tok = format!("sk-ant-oat01-{}", "Ab9_-".repeat(18));
        s.set_token(Some(&format!(" {tok} \n"))).unwrap();
        assert_eq!(s.token().as_deref(), Some(tok.as_str()));
        assert_eq!(std::fs::metadata(d.path().join("friend-token")).unwrap().permissions().mode() & 0o777, 0o600);
        s.set_token(None).unwrap();
        assert!(s.token().is_none());
        s.set_token(None).unwrap();
    }

    /// 真的建用户、改归属、加防火墙，跑完清理。要 root：
    /// `KITE_TEST_BASE=/workspace/.kite-test cargo test -p kitecode provision_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn provision_real() {
        let Ok(base) = std::env::var("KITE_TEST_BASE") else { return };
        if Command::new("iptables").args(["-S", CHAIN]).output().is_ok_and(|o| o.status.success()) {
            eprintln!("已经有 {CHAIN} 链（有真朋友在用），跳过：这个测试收尾时会删掉它");
            return;
        }
        let base = PathBuf::from(base);
        let data = tempfile::tempdir().unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let s = Spaces::new(Space::owner("/r".into(), "/p".into()), base.clone(), data.path().into(), vec![port]);
        let sp = s.resolve("tester").unwrap();
        let r = sp.run_as.clone().unwrap();
        let cleanup = || {
            let ipt = |a: &[&str]| Command::new("iptables").args(a).output().map(|o| o.status.success()).unwrap_or(false);
            while ipt(&["-D", "OUTPUT", "-j", CHAIN]) {}
            ipt(&["-F", CHAIN]);
            ipt(&["-X", CHAIN]);
            let _ = run("userdel", &[&r.user]);
            let _ = run("groupdel", &[&r.user]);
            let _ = std::fs::remove_dir_all(&base);
        };
        let res = std::panic::catch_unwind(|| {
            use std::os::unix::fs::MetadataExt;
            let m = std::fs::metadata(&sp.root).unwrap();
            assert_eq!((m.uid(), m.mode() & 0o777), (r.uid, 0o700), "家目录归成员、只有他能进");
            assert_eq!(std::fs::metadata(&base).unwrap().mode() & 0o777, 0o711);
            // 再来一次（容器重建后的补建）：不出错，UID 不变
            let s2 = Spaces::new(Space::owner("/r".into(), "/p".into()), base.clone(), data.path().into(), vec![port]);
            assert_eq!(s2.resolve("tester").unwrap().run_as.as_ref().unwrap().uid, r.uid);
            let as_friend = |script: &str| {
                use std::os::unix::process::CommandExt;
                let o = Command::new("bash").args(["-c", script]).env_clear().envs(friend_env(&r, "t")).current_dir(&sp.root).uid(r.uid).gid(r.gid).output().unwrap();
                (o.status.success(), String::from_utf8_lossy(&o.stdout).trim().to_string())
            };
            assert_eq!(as_friend("id -u"), (true, r.uid.to_string()));
            assert_eq!(as_friend("id -G"), (true, r.gid.to_string()), "root 组要去掉");
            assert!(!as_friend("ls /root").0, "进不了 /root");
            assert!(!as_friend(&format!("ls {}", base.display())).0, "列不出有哪些成员");
            assert!(as_friend("echo hi > ./f && cat ./f").0, "自己的目录能写");
            assert!(!as_friend("test -n \"$SOCKS_PASSWORD$IS_SANDBOX\"").0, "环境变量是干净的");
            // 防火墙：成员连不上被拦的本机端口，root 连得上
            let probe = format!("timeout 3 bash -c 'echo > /dev/tcp/127.0.0.1/{port}'");
            assert!(!as_friend(&probe).0, "成员连得上被拦的端口");
            assert!(Command::new("bash").args(["-c", &probe]).status().unwrap().success(), "root 应该连得上");
        });
        cleanup();
        drop(l);
        if let Err(e) = res {
            std::panic::resume_unwind(e);
        }
    }

    #[test]
    fn hardening_only_with_friends() {
        use std::os::unix::fs::MetadataExt;
        // 不能放在 /tmp 下：那算系统目录，不收紧
        let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = d.path().join("w");
        let tmp = d.path().join("t");
        let etc = d.path().join("etc");
        for p in [root.join("proj"), root.join("friends/amy"), tmp.join("x"), etc.clone()] {
            std::fs::create_dir_all(&p).unwrap();
        }
        std::fs::write(root.join("a.txt"), "x").unwrap();
        std::fs::write(tmp.join("log"), "x").unwrap();
        for p in [&root, &root.join("proj"), &root.join("friends"), &tmp, &etc] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o777)).unwrap();
        }
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777)).unwrap();
        std::fs::set_permissions(tmp.join("log"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let data = d.path().join("data");
        let mk = || Spaces::new(Space::owner(root.clone(), "/p".into()), root.join("friends"), data.clone(), vec![]).with_private(vec![tmp.clone(), etc.clone()]);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().mode() & 0o7777;
        assert_eq!(mk().harden(), 0, "没有成员时什么都不动");
        assert_eq!(mode(&root.join("proj")), 0o777);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("friends.json"), r#"{"amy":60100}"#).unwrap();
        let s = mk();
        if !is_root() {
            return; // 下面要 root（不是 root 时 harden 不做事）
        }
        assert!(s.harden() > 0);
        assert_eq!(mode(&root), 0o771);
        assert_eq!(mode(&root.join("proj")), 0o770);
        assert_eq!(mode(&root.join("a.txt")) & 0o007, 0);
        assert_eq!(mode(&root.join("friends")), 0o777, "放成员家目录的不动（resolve 时另外设 711）");
        assert_eq!(mode(&tmp), 0o1777, "/tmp 本身不动");
        assert_eq!(mode(&tmp.join("log")), 0o640);
        assert_eq!(mode(&etc), 0o770);
        assert_eq!(s.harden(), 0, "第二遍没有要改的");
    }

    #[test]
    fn friend_network_rules() {
        let save = "-P OUTPUT DROP\n-N LOOKLOOK_DIRECT\n-A OUTPUT -j KITE_FRIENDS\n-A OUTPUT -o lo -j ACCEPT\n\
            -A OUTPUT -d 154.64.234.250/32 -o eth0 -p tcp -m tcp --dport 2080 -j ACCEPT\n\
            -A OUTPUT -d 154.64.234.250/32 -o eth0 -p udp -j ACCEPT\n\
            -A LOOKLOOK_DIRECT -d 104.21.14.115/32 -p tcp -m tcp --dport 443 -j ACCEPT\n\
            -A KITE_FRIENDS -d 9.9.9.9/32 -j REJECT\n-A OUTPUT -d 127.0.0.11/32 -j X\n";
        let d = direct_destinations(save);
        assert_eq!(d, ["104.21.14.115/32", "154.64.234.250/32"], "自己链里的、本机的不算");
        let t = tempfile::tempdir().unwrap();
        let s = Spaces::new(Space::owner("/r".into(), "/p".into()), "/f".into(), t.path().into(), vec![8000, 9090]);
        let r: Vec<String> = s.friend_rules(&d).iter().map(|r| r.join(" ")).collect();
        let n = r.len();
        assert!(r[0].contains("--dports 8000,9090") && r[0].contains("LOCAL"));
        assert!(r[1].contains("-d 104.21.14.115/32 -j REJECT") && r[2].contains("-d 154.64.234.250/32 -j REJECT"));
        assert!(r[3].ends_with("-o lo -j RETURN"));
        assert!(r[4].starts_with("-p tcp") && r[4].ends_with("-o mihomo0 -j RETURN"));
        assert!(r[5].starts_with("-p udp") && r[5].contains("--dport 53") && r[5].contains("-o mihomo0"));
        assert!(r[n - 1].ends_with("--uid-owner 60100-60999 -j REJECT"), "最后全部拒绝");
        assert_eq!(n, 7);
    }

    #[test]
    fn never_harden_system_dirs() {
        assert!(system_dir(Path::new("/")));
        assert!(system_dir(Path::new("/usr/local")));
        assert!(!system_dir(Path::new("/workspace")));
    }

    #[test]
    fn env_is_minimal() {
        let r = RunAs { uid: 60100, gid: 60100, user: "kite60100".into(), home: "/w/f/amy".into() };
        let e = friend_env(&r, "tok");
        let get = |k: &str| e.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str());
        assert_eq!(get("HOME"), Some("/w/f/amy"));
        assert_eq!(get("CLAUDE_CODE_OAUTH_TOKEN"), Some("tok"));
        assert!(get("SOCKS_PASSWORD").is_none());
        assert!(get("IS_SANDBOX").is_none());
    }
}
