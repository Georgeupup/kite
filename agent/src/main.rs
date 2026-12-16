//! kitecode：在这台电脑上托管 Claude Code 会话，网页（手机、电脑浏览器）通过它看进度、回消息、批准操作。

mod accounts;
mod claude;
mod history;
mod hub;
mod proxy;
mod relay;
mod server;
mod settings;
mod slim;
mod spaces;
mod texmacros;
mod token_flow;
mod upload;
mod usage;
mod warmup;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::future::IntoFuture;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "kitecode", version, about = "Kite：电脑上的 Claude Code，线在手机上")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    #[command(flatten)]
    args: Args,
}

#[derive(Subcommand)]
enum Cmd {
    /// 用 Kite 账号登录服务器：之后浏览器登录同一账号就能操控这台电脑
    Login {
        /// 服务器地址
        #[arg(long, env = "KITE_SERVER", default_value = relay::DEFAULT_SERVER)]
        server: String,
        /// 用户名（不填就问）
        #[arg(long)]
        user: Option<String>,
        /// 这台电脑在网页上显示的名字（不填就问）
        #[arg(long)]
        name: Option<String>,
    },
    /// 退出登录，服务器上也移除这台电脑
    Logout,
    /// 看看登录了没有
    Status,
}

#[derive(clap::Args)]
struct Args {
    /// 监听地址
    #[arg(long, env = "KITE_LISTEN", default_value = "0.0.0.0:8000")]
    listen: SocketAddr,
    /// 公网入口（给反向代理 / ssh 隧道用）：这个端口上本机来的请求也要令牌，比如 127.0.0.1:8001
    #[arg(long, env = "KITE_PUBLIC_LISTEN")]
    public_listen: Option<SocketAddr>,
    /// 只允许在这个目录下开会话
    #[arg(long, env = "KITE_ROOT", default_value = "/workspace")]
    root: PathBuf,
    /// 共享给朋友时，他们的家目录放在这下面（默认 <root>/friends）
    #[arg(long, env = "KITE_FRIENDS_DIR")]
    friends_dir: Option<PathBuf>,
    /// 共享的朋友连不了的本机端口（逗号分隔；agent 自己监听的端口总是拦）：mihomo 控制端口、looklook、本机代理
    #[arg(long, env = "KITE_FRIEND_BLOCK", value_delimiter = ',', default_value = "9090,1234,7890")]
    friend_block: Vec<u16>,
    /// 有共享的朋友时，这些地方去掉“其他人”的权限（逗号分隔）：/tmp 里 root 的东西、mihomo 的配置（有代理密码）
    #[arg(long, env = "KITE_FRIEND_PRIVATE", value_delimiter = ',', default_value = "/tmp,/etc/mihomo")]
    friend_private: Vec<PathBuf>,
    /// 共享的朋友的流量只能从这个网卡出去（mihomo 的 TUN）；别的出口一律拒绝
    #[arg(long, env = "KITE_FRIEND_EXIT", default_value = "mihomo0")]
    friend_exit: String,
    /// 网页文件目录（web/dist）
    #[arg(long, env = "KITE_WEB")]
    web: Option<PathBuf>,
    /// claude 命令
    #[arg(long, env = "KITE_CLAUDE", default_value = "claude")]
    claude: PathBuf,
    /// 默认模型（不填用 claude 自己的默认）
    #[arg(long, env = "KITE_MODEL")]
    model: Option<String>,
    /// claude 进程空闲多少分钟后关掉
    #[arg(long, env = "KITE_IDLE_MINS", default_value_t = 30)]
    idle_mins: u64,
    /// 数据目录（访问令牌等）
    #[arg(long, env = "KITE_DATA")]
    data: Option<PathBuf>,
}

/// 开发时网页在仓库的 web/dist；发布时和程序放在一起
fn default_web() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let beside = exe.parent().map(|p| p.join("web")).unwrap_or_default();
    if beside.join("index.html").is_file() {
        return beside;
    }
    exe.ancestors().nth(3).map(|p| p.join("web/dist")).unwrap_or_else(|| PathBuf::from("web/dist"))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("KITE_LOG").unwrap_or_else(|_| "info".into()))
        .init();
    let cli = Cli::parse();
    let a = cli.args;
    let data = a.data.clone().unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/kite"));
    match cli.cmd {
        Some(Cmd::Login { server, user, name }) => return relay::login(&data, &server, user, name).await,
        Some(Cmd::Logout) => return relay::logout(&data).await,
        Some(Cmd::Status) => {
            relay::status(&data);
            return Ok(());
        }
        None => {}
    }
    let web = a.web.unwrap_or_else(default_web);
    let token = server::load_token(&data).context("准备访问令牌")?;

    let accounts = std::sync::Arc::new(accounts::Accounts::new(a.claude.clone(), accounts::main_dir(), data.clone()));
    let mut block = a.friend_block.clone();
    block.extend([Some(a.listen.port()), a.public_listen.map(|p| p.port())].into_iter().flatten());
    block.sort_unstable();
    block.dedup();
    let friends_dir = a.friends_dir.clone().unwrap_or_else(|| a.root.join("friends"));
    let spaces = std::sync::Arc::new(
        spaces::Spaces::new(spaces::Space::owner(a.root, history::projects_dir()), friends_dir, data.clone(), block).with_private(a.friend_private.clone()).with_exit(a.friend_exit.clone()),
    );
    {
        // 容器重建后把成员的 Linux 用户补回来；防火墙规则和文件权限每分钟看一眼，被别的脚本改回去了就再收紧
        let sp = spaces.clone();
        tokio::spawn(async move {
            let s = sp.clone();
            let _ = tokio::task::spawn_blocking(move || s.restore()).await;
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let s = sp.clone();
                let _ = tokio::task::spawn_blocking(move || s.guard()).await;
            }
        });
    }
    let hub = hub::Hub::new(hub::Config {
        claude: a.claude,
        spaces,
        idle: Duration::from_secs(a.idle_mins * 60),
        model: a.model,
        data: data.clone(),
        accounts,
    });
    tokio::spawn(hub.clone().load_models());
    let app = server::App { hub: hub.clone(), token: token.clone().into(), trust_loopback: true };
    tokio::spawn(relay::run(hub, server::inner(app.clone(), &web), data.clone()));
    let listener = tokio::net::TcpListener::bind(a.listen).await.with_context(|| format!("监听 {} 失败", a.listen))?;
    tracing::info!("网页目录：{}", web.display());
    println!("Kite 已启动。本机打开：http://localhost:{}/?k={token}", a.listen.port());
    let local = axum::serve(listener, server::router(app.clone(), &web).into_make_service_with_connect_info::<SocketAddr>());
    match a.public_listen {
        Some(addr) => {
            let pl = tokio::net::TcpListener::bind(addr).await.with_context(|| format!("监听 {addr} 失败"))?;
            println!("公网入口：{addr}（一律要令牌）");
            let public = server::App { trust_loopback: false, ..app };
            let public = axum::serve(pl, server::router(public, &web).into_make_service_with_connect_info::<SocketAddr>());
            tokio::try_join!(local.into_future(), public.into_future())?;
        }
        None => local.await?,
    }
    Ok(())
}
