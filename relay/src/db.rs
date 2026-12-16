//! 账号数据：一个 JSON 文件（`<数据目录>/db.json`，0600），只有服务进程读写；命令行工具通过管理套接字让服务进程改。
//!
//! 密码存 Argon2id 哈希；浏览器会话令牌和电脑的设备令牌只存 SHA-256，文件泄露也拿不到能用的令牌。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 浏览器 30 天不用就要重新登录（每次使用往后顺延）
pub const SESSION_DAYS: u64 = 30;
pub const MIN_PASSWORD: usize = 12;

#[derive(Serialize, Deserialize, Default)]
pub struct Data {
    #[serde(default)]
    pub users: Vec<User>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct User {
    /// 小写
    pub name: String,
    pub hash: String,
    pub created: u64,
    #[serde(default)]
    pub computers: Vec<Computer>,
    #[serde(default)]
    pub sessions: Vec<Session>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Computer {
    pub id: String,
    pub name: String,
    /// 设备令牌的 SHA-256
    pub token: String,
    pub created: u64,
    #[serde(default)]
    pub last_seen: u64,
    /// 主人共享给的其他账号（用户名）：他们也能操控这台电脑，但只看得到自己的会话
    #[serde(default)]
    pub members: Vec<String>,
}

/// 某个账号对一台电脑的身份
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Member => "member",
        }
    }
}

/// 一个账号能用的一台电脑
#[derive(Clone, Debug)]
pub struct Access {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub role: Role,
    pub last_seen: u64,
    /// 只有主人看得到
    pub members: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Session {
    /// 给网页显示、踢下线用的编号（不是令牌）
    pub id: String,
    /// 会话令牌的 SHA-256
    pub token: String,
    pub created: u64,
    pub last_seen: u64,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub ua: String,
}

pub struct Db {
    path: PathBuf,
    data: Mutex<Data>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn sha256(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 随机令牌：32 字节，十六进制
pub fn token() -> String {
    hex(&rand::random::<[u8; 32]>())
}

pub fn short_id() -> String {
    hex(&rand::random::<[u8; 8]>())
}

pub fn hash_password(pw: &str) -> Result<String> {
    let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>()).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Argon2::default().hash_password(pw.as_bytes(), &salt).map_err(|e| anyhow::anyhow!("{e}"))?.to_string())
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

/// 用户不存在时也算一遍哈希，响应时间不暴露用户名是否存在
pub fn dummy_verify(pw: &str) {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let h = DUMMY.get_or_init(|| hash_password("kite-dummy-password").unwrap_or_default());
    let _ = verify_password(pw, h);
}

pub fn check_name(name: &str) -> Result<String> {
    let n = name.trim().to_lowercase();
    if n.is_empty() || n.len() > 32 || !n.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) {
        bail!("用户名只能用 1–32 个英文字母、数字和 _ . -");
    }
    Ok(n)
}

pub fn check_password(pw: &str) -> Result<()> {
    if pw.chars().count() < MIN_PASSWORD {
        bail!("密码至少 {MIN_PASSWORD} 个字符");
    }
    Ok(())
}

impl Db {
    pub fn open(dir: &Path) -> Result<Db> {
        std::fs::create_dir_all(dir).with_context(|| format!("建数据目录 {}", dir.display()))?;
        let path = dir.join("db.json");
        let data = match std::fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s).with_context(|| format!("读 {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(e).with_context(|| format!("读 {}", path.display())),
        };
        Ok(Db { path, data: Mutex::new(data) })
    }

    /// 只读
    pub fn read<R>(&self, f: impl FnOnce(&Data) -> R) -> R {
        f(&self.data.lock().unwrap())
    }

    /// 改完立刻写盘（先写临时文件再改名，断电也不会写坏）
    pub fn write<R>(&self, f: impl FnOnce(&mut Data) -> Result<R>) -> Result<R> {
        let mut d = self.data.lock().unwrap();
        let r = f(&mut d)?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&*d)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, &self.path)?;
        Ok(r)
    }

    pub fn user_hash(&self, name: &str) -> Option<String> {
        self.read(|d| d.users.iter().find(|u| u.name == name).map(|u| u.hash.clone()))
    }

    /// 浏览器会话令牌 → (用户名, 会话编号, 上次使用)；过期的当作没有
    pub fn session(&self, token: &str) -> Option<(String, String, u64)> {
        let h = sha256(token);
        let limit = now().saturating_sub(SESSION_DAYS * 86400);
        self.read(|d| {
            d.users.iter().find_map(|u| {
                u.sessions.iter().find(|s| s.token == h && s.last_seen > limit).map(|s| (u.name.clone(), s.id.clone(), s.last_seen))
            })
        })
    }

    /// 新开一个浏览器会话，返回令牌。顺手清掉过期的
    pub fn new_session(&self, user: &str, ip: &str, ua: &str) -> Result<String> {
        let t = token();
        let n = now();
        self.write(|d| {
            let u = d.users.iter_mut().find(|u| u.name == user).context("没有这个用户")?;
            u.sessions.retain(|s| s.last_seen > n.saturating_sub(SESSION_DAYS * 86400));
            u.sessions.push(Session { id: short_id(), token: sha256(&t), created: n, last_seen: n, ip: ip.into(), ua: ua.chars().take(200).collect() });
            Ok(())
        })?;
        Ok(t)
    }

    pub fn touch_session(&self, user: &str, id: &str, ip: &str) -> Result<()> {
        self.write(|d| {
            if let Some(s) = d.users.iter_mut().filter(|u| u.name == user).flat_map(|u| u.sessions.iter_mut()).find(|s| s.id == id) {
                s.last_seen = now();
                s.ip = ip.into();
            }
            Ok(())
        })
    }

    /// 删掉某个用户的浏览器会话：`keep` 以外的全部（keep 为 None 就是全部）或者只删 `only` 那一个
    pub fn drop_sessions(&self, user: &str, keep: Option<&str>, only: Option<&str>) -> Result<usize> {
        self.write(|d| {
            let Some(u) = d.users.iter_mut().find(|u| u.name == user) else { return Ok(0) };
            let before = u.sessions.len();
            u.sessions.retain(|s| match (only, keep) {
                (Some(o), _) => s.id != o,
                (None, Some(k)) => s.id == k,
                (None, None) => false,
            });
            Ok(before - u.sessions.len())
        })
    }

    /// 设备令牌 → (用户名, 电脑编号, 电脑名)
    pub fn computer(&self, token: &str) -> Option<(String, String, String)> {
        let h = sha256(token);
        self.read(|d| d.users.iter().find_map(|u| u.computers.iter().find(|c| c.token == h).map(|c| (u.name.clone(), c.id.clone(), c.name.clone()))))
    }

    /// 电脑登录：同名的电脑换新令牌（编号不变），否则新加一台。返回 (编号, 令牌)
    pub fn add_computer(&self, user: &str, name: &str) -> Result<(String, String)> {
        let t = token();
        let n = now();
        self.write(|d| {
            let u = d.users.iter_mut().find(|u| u.name == user).context("没有这个用户")?;
            if let Some(c) = u.computers.iter_mut().find(|c| c.name == name) {
                c.token = sha256(&t);
                return Ok((c.id.clone(), t.clone()));
            }
            let id = short_id();
            u.computers.push(Computer { id: id.clone(), name: name.into(), token: sha256(&t), created: n, last_seen: n, members: vec![] });
            Ok((id, t.clone()))
        })
    }

    pub fn remove_computer(&self, user: &str, id: &str) -> Result<bool> {
        self.write(|d| {
            let Some(u) = d.users.iter_mut().find(|u| u.name == user) else { return Ok(false) };
            let before = u.computers.len();
            u.computers.retain(|c| c.id != id);
            Ok(before != u.computers.len())
        })
    }

    pub fn seen_computer(&self, id: &str) -> Result<()> {
        self.write(|d| {
            if let Some(c) = d.users.iter_mut().flat_map(|u| u.computers.iter_mut()).find(|c| c.id == id) {
                c.last_seen = now();
            }
            Ok(())
        })
    }

    pub fn create_user(&self, name: &str, pw: &str) -> Result<()> {
        let name = check_name(name)?;
        check_password(pw)?;
        let hash = hash_password(pw)?;
        self.write(|d| {
            if d.users.iter().any(|u| u.name == name) {
                bail!("用户名 {name} 已经有人用了");
            }
            d.users.push(User { name: name.clone(), hash, created: now(), computers: vec![], sessions: vec![] });
            Ok(())
        })
    }

    /// 改密码：所有浏览器都要重新登录，电脑不受影响
    pub fn set_password(&self, name: &str, pw: &str) -> Result<()> {
        check_password(pw)?;
        let hash = hash_password(pw)?;
        self.write(|d| {
            let u = d.users.iter_mut().find(|u| u.name == name).context("没有这个用户")?;
            u.hash = hash;
            u.sessions.clear();
            Ok(())
        })
    }

    pub fn remove_user(&self, name: &str) -> Result<bool> {
        self.write(|d| {
            let before = d.users.len();
            d.users.retain(|u| u.name != name);
            for c in d.users.iter_mut().flat_map(|u| u.computers.iter_mut()) {
                c.members.retain(|m| m != name);
            }
            Ok(before != d.users.len())
        })
    }

    /// 这个账号能用的电脑：自己的在前，别人共享的在后
    pub fn computers_for(&self, user: &str) -> Vec<Access> {
        self.read(|d| {
            let mut v = Vec::new();
            for u in &d.users {
                for c in &u.computers {
                    let role = if u.name == user {
                        Role::Owner
                    } else if c.members.iter().any(|m| m == user) {
                        Role::Member
                    } else {
                        continue;
                    };
                    let members = if role == Role::Owner { c.members.clone() } else { vec![] };
                    v.push(Access { id: c.id.clone(), name: c.name.clone(), owner: u.name.clone(), role, last_seen: c.last_seen, members });
                }
            }
            v.sort_by_key(|a| a.role != Role::Owner);
            v
        })
    }

    /// 这个账号对这台电脑是什么身份（没权限是 None）
    pub fn access(&self, user: &str, computer: &str) -> Option<Access> {
        self.computers_for(user).into_iter().find(|a| a.id == computer)
    }

    /// 主人把电脑共享给另一个账号
    pub fn add_member(&self, owner: &str, computer: &str, member: &str) -> Result<()> {
        let member = member.trim().to_lowercase();
        self.write(|d| {
            if member == owner {
                bail!("这台电脑本来就是你的");
            }
            if !d.users.iter().any(|u| u.name == member) {
                bail!("没有用户 {member}：先在服务器上用 kite-relay invite 给对方建账号");
            }
            let c = d.users.iter_mut().filter(|u| u.name == owner).flat_map(|u| u.computers.iter_mut()).find(|c| c.id == computer).context("没有这台电脑")?;
            if c.members.contains(&member) {
                bail!("已经共享给 {member} 了");
            }
            c.members.push(member.clone());
            Ok(())
        })
    }

    /// 取消共享：主人移除成员，或者成员自己退出（`by` 是发起的人）。返回 true = 真的移除了
    pub fn remove_member(&self, by: &str, computer: &str, member: &str) -> Result<bool> {
        self.write(|d| {
            let Some((owner, c)) = d.users.iter_mut().find_map(|u| {
                let name = u.name.clone();
                u.computers.iter_mut().find(|c| c.id == computer).map(|c| (name, c))
            }) else {
                return Ok(false);
            };
            if by != owner && by != member {
                return Ok(false);
            }
            let before = c.members.len();
            c.members.retain(|m| m != member);
            Ok(before != c.members.len())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_sessions_computers() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path()).unwrap();
        assert!(db.create_user("Me", "short").is_err());
        db.create_user("Me", "correct horse battery").unwrap();
        assert!(db.create_user("me", "correct horse battery").is_err(), "用户名不分大小写");
        assert!(verify_password("correct horse battery", &db.user_hash("me").unwrap()));
        assert!(!verify_password("wrong password!!", &db.user_hash("me").unwrap()));

        let t = db.new_session("me", "1.2.3.4", "iPhone").unwrap();
        let (u, sid, _) = db.session(&t).unwrap();
        assert_eq!(u, "me");
        assert!(db.session("nope").is_none());

        let (cid, ct) = db.add_computer("me", "电脑").unwrap();
        assert_eq!(db.computer(&ct).unwrap().1, cid);
        // 同名电脑重新登录：编号不变，旧令牌作废
        let (cid2, ct2) = db.add_computer("me", "电脑").unwrap();
        assert_eq!(cid, cid2);
        assert!(db.computer(&ct).is_none());
        assert!(db.computer(&ct2).is_some());

        // 重新打开：数据还在，文件只有自己能读
        let db = Db::open(dir.path()).unwrap();
        assert!(db.session(&t).is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.path().join("db.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // 改密码踢掉所有浏览器
        db.set_password("me", "another long password").unwrap();
        assert!(db.session(&t).is_none());
        assert!(db.computer(&ct2).is_some());
        let _ = sid;
    }

    #[test]
    fn sharing() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path()).unwrap();
        db.create_user("me", "correct horse battery").unwrap();
        db.create_user("amy", "correct horse battery").unwrap();
        db.create_user("bob", "correct horse battery").unwrap();
        let (pc, _) = db.add_computer("me", "电脑").unwrap();
        assert!(db.access("amy", &pc).is_none());
        assert!(db.add_member("me", &pc, "nobody").is_err(), "没有的用户");
        assert!(db.add_member("me", &pc, "me").is_err(), "不能共享给自己");
        assert!(db.add_member("amy", &pc, "bob").is_err(), "不是主人不能共享");
        db.add_member("me", &pc, "Amy").unwrap();
        assert!(db.add_member("me", &pc, "amy").is_err(), "重复");
        assert_eq!(db.access("me", &pc).unwrap().role, Role::Owner);
        assert_eq!(db.access("me", &pc).unwrap().members, vec!["amy".to_string()]);
        let a = db.access("amy", &pc).unwrap();
        assert_eq!((a.role, a.owner.as_str()), (Role::Member, "me"));
        assert!(a.members.is_empty(), "成员看不到别的成员");
        assert!(db.access("bob", &pc).is_none());
        // 别人不能替主人移除成员；成员可以自己退出
        assert!(!db.remove_member("bob", &pc, "amy").unwrap());
        db.add_member("me", &pc, "bob").unwrap();
        assert!(db.remove_member("bob", &pc, "bob").unwrap());
        assert!(db.access("bob", &pc).is_none());
        // 删账号时从成员里拿掉
        db.remove_user("amy").unwrap();
        assert!(db.access("me", &pc).unwrap().members.is_empty());
    }

    #[test]
    fn drop_sessions_variants() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path()).unwrap();
        db.create_user("me", "correct horse battery").unwrap();
        let a = db.new_session("me", "", "").unwrap();
        let b = db.new_session("me", "", "").unwrap();
        let c = db.new_session("me", "", "").unwrap();
        let (_, aid, _) = db.session(&a).unwrap();
        let (_, bid, _) = db.session(&b).unwrap();
        assert_eq!(db.drop_sessions("me", None, Some(&bid)).unwrap(), 1);
        assert!(db.session(&b).is_none());
        assert_eq!(db.drop_sessions("me", Some(&aid), None).unwrap(), 1);
        assert!(db.session(&a).is_some());
        assert!(db.session(&c).is_none());
    }
}
