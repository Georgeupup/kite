//! kite-relay：服务器上的 Kite 中转。账号在这里；浏览器用账号密码登录，电脑用同一账号登录一次换设备令牌，
//! 之后电脑主动连进来，浏览器的请求转给它。
//!
//! 账号不开放注册：在服务器上运行 `kite-relay invite` 拿一条一次性链接，打开后自己设用户名和密码。
//! 命令行工具和服务进程之间走本机的管理套接字（只有 root 和服务用户能连）。

mod cache;
mod db;
mod tunnel;
mod web;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

#[derive(Parser)]
#[command(name = "kite-relay", version, about = "Kite 中转：账号登录 + 把浏览器转给电脑")]
struct Cli {
    /// 管理套接字
    #[arg(long, env = "KITE_RELAY_ADMIN", default_value = "/run/kite-relay/admin.sock", global = true)]
    admin: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 跑服务
    Serve {
        /// 监听地址（只给本机的 Caddy 用）
        #[arg(long, env = "KITE_RELAY_LISTEN", default_value = "127.0.0.1:18080")]
        listen: SocketAddr,
        /// 数据目录
        #[arg(long, env = "KITE_RELAY_DATA", default_value = "/var/lib/kite-relay")]
        data: PathBuf,
        /// 对外地址，用来拼一次性链接
        #[arg(long, env = "KITE_RELAY_URL", default_value = "https://bykite.app")]
        url: String,
    },
    /// 生成一条新建账号的一次性链接（30 分钟内有效）
    Invite,
    /// 生成一条给某个用户重设密码的一次性链接；设完以后所有浏览器要重新登录
    Reset { name: String },
    /// 列出用户
    Users,
    /// 删除用户（连同他的电脑和登录）
    Remove { name: String },
    /// 不用密码给某个用户加一台电脑（或给同名电脑换令牌）：输出电脑上 relay.json 的内容，
    /// 写到那台电脑的 ~/.local/share/kite/relay.json（0600）即可。人不在电脑旁边时用
    Pair { name: String, computer: String },
    /// 把 owner 的一台电脑（按名字）共享给另一个账号：对方也能操控它，但只看得到自己的会话
    Share { owner: String, computer: String, member: String },
    /// 取消共享
    Unshare { owner: String, computer: String, member: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("KITE_LOG").unwrap_or_else(|_| "info".into()))
        .init();
    let cli = Cli::parse();
    let req = match cli.cmd {
        Cmd::Serve { listen, data, url } => return serve(listen, &data, url, &cli.admin).await,
        Cmd::Invite => json!({ "cmd": "invite" }),
        Cmd::Reset { name } => json!({ "cmd": "reset", "name": name }),
        Cmd::Users => json!({ "cmd": "users" }),
        Cmd::Remove { name } => json!({ "cmd": "remove", "name": name }),
        Cmd::Pair { name, computer } => json!({ "cmd": "pair", "name": name, "computer": computer }),
        Cmd::Share { owner, computer, member } => json!({ "cmd": "share", "name": owner, "computer": computer, "member": member }),
        Cmd::Unshare { owner, computer, member } => json!({ "cmd": "unshare", "name": owner, "computer": computer, "member": member }),
    };
    let r = admin_call(&cli.admin, &req).await?;
    if let Some(e) = r["error"].as_str() {
        bail!("{e}");
    }
    println!("{}", r["text"].as_str().unwrap_or_default());
    Ok(())
}

async fn serve(listen: SocketAddr, data: &Path, url: String, admin: &Path) -> Result<()> {
    let s = web::S {
        db: Arc::new(db::Db::open(data)?),
        agents: Arc::default(),
        limiter: Arc::default(),
        invites: Arc::new(Mutex::new(HashMap::new())),
        cache: Arc::default(),
    };
    let _ = std::fs::remove_file(admin);
    if let Some(dir) = admin.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let ul = UnixListener::bind(admin).with_context(|| format!("建管理套接字 {}", admin.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(admin, std::fs::Permissions::from_mode(0o600))?;
    }
    let st = s.clone();
    tokio::spawn(async move {
        while let Ok((conn, _)) = ul.accept().await {
            let st = st.clone();
            let url = url.clone();
            tokio::spawn(async move {
                if let Err(e) = admin_conn(&st, &url, conn).await {
                    tracing::warn!("管理命令出错：{e:#}");
                }
            });
        }
    });
    let l = tokio::net::TcpListener::bind(listen).await.with_context(|| format!("监听 {listen} 失败"))?;
    tracing::info!("kite-relay 在 {listen}");
    axum::serve(l, web::router(s).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

async fn admin_call(path: &Path, req: &Value) -> Result<Value> {
    let mut c = UnixStream::connect(path).await.with_context(|| format!("连不上 {}：服务没在跑，或者要 sudo", path.display()))?;
    c.write_all(format!("{req}\n").as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line).await?;
    Ok(serde_json::from_str(&line)?)
}

async fn admin_conn(s: &web::S, url: &str, conn: UnixStream) -> Result<()> {
    let (r, mut w) = conn.into_split();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await?;
    let req: Value = serde_json::from_str(&line)?;
    let reply = match admin(s, url, &req) {
        Ok(text) => json!({ "text": text }),
        Err(e) => json!({ "error": e.to_string() }),
    };
    w.write_all(format!("{reply}\n").as_bytes()).await?;
    Ok(())
}

fn admin(s: &web::S, url: &str, req: &Value) -> Result<String> {
    let name = req["name"].as_str().unwrap_or_default().trim().to_lowercase();
    let invite = |user: Option<String>| {
        let t = db::token();
        let mut inv = s.invites.lock().unwrap();
        inv.retain(|_, i| i.expires > db::now());
        inv.insert(db::sha256(&t), web::Invite { user, expires: db::now() + 30 * 60, by: None });
        format!("{}/setup?t={t}", url.trim_end_matches('/'))
    };
    Ok(match req["cmd"].as_str().unwrap_or_default() {
        "invite" => format!("新建账号的一次性链接（30 分钟内有效，用一次就作废）：\n{}", invite(None)),
        "reset" => {
            if s.db.user_hash(&name).is_none() {
                bail!("没有用户 {name}");
            }
            format!("给 {name} 重设密码的一次性链接（30 分钟内有效）：\n{}", invite(Some(name.clone())))
        }
        "users" => s.db.read(|d| {
            if d.users.is_empty() {
                return "还没有用户。运行 kite-relay invite 建一个".to_string();
            }
            d.users
                .iter()
                .map(|u| {
                    let pcs: Vec<String> = u
                        .computers
                        .iter()
                        .map(|c| {
                            let online = if s.agents.online(&c.id) { "（在线）" } else { "" };
                            let shared = if c.members.is_empty() { String::new() } else { format!("［共享给 {}］", c.members.join("、")) };
                            format!("{}{online}{shared}", c.name)
                        })
                        .collect();
                    format!("{}  电脑：{}  浏览器登录：{} 个", u.name, if pcs.is_empty() { "无".into() } else { pcs.join("、") }, u.sessions.len())
                })
                .collect::<Vec<_>>()
                .join("\n")
        }),
        "remove" => {
            let ids: Vec<String> = s.db.read(|d| d.users.iter().filter(|u| u.name == name).flat_map(|u| u.computers.iter().map(|c| c.id.clone())).collect());
            if !s.db.remove_user(&name)? {
                bail!("没有用户 {name}");
            }
            ids.iter().for_each(|id| {
                s.agents.kick(id);
                s.cache.forget(id);
            });
            format!("已删除 {name}")
        }
        "pair" => {
            let computer = req["computer"].as_str().unwrap_or_default().trim();
            if s.db.user_hash(&name).is_none() {
                bail!("没有用户 {name}");
            }
            if computer.is_empty() || computer.chars().count() > 40 {
                bail!("电脑名字要 1–40 个字");
            }
            let (id, token) = s.db.add_computer(&name, computer)?;
            s.agents.kick(&id);
            tracing::info!("管理命令给用户 {name} 加了电脑 {computer}（{id}）");
            json!({ "server": url.trim_end_matches('/'), "token": token, "id": id, "computer": computer, "user": name }).to_string()
        }
        "share" | "unshare" => {
            let computer = req["computer"].as_str().unwrap_or_default().trim();
            let member = req["member"].as_str().unwrap_or_default().trim().to_lowercase();
            let id = s
                .db
                .read(|d| d.users.iter().find(|u| u.name == name).and_then(|u| u.computers.iter().find(|c| c.name == computer)).map(|c| c.id.clone()))
                .with_context(|| format!("{name} 没有叫“{computer}”的电脑"))?;
            if req["cmd"] == "share" {
                s.db.add_member(&name, &id, &member)?;
                format!("已把 {name} 的“{computer}”共享给 {member}")
            } else {
                if !s.db.remove_member(&name, &id, &member)? {
                    bail!("“{computer}”没有共享给 {member}");
                }
                s.agents.drop_user(&id, &member);
                format!("已取消 {member} 对“{computer}”的共享")
            }
        }
        other => bail!("不认识的命令 {other}"),
    })
}
