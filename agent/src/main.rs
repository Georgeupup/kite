//! kite-agent：在这台电脑上托管 Claude Code 会话，网页（手机、电脑浏览器）通过它看进度、回消息、批准操作。

mod claude;
mod history;
mod hub;
mod server;
mod slim;
mod usage;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::future::IntoFuture;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;

#[derive(Parser)]
#[command(name = "kite-agent", version, about = "Kite：电脑上的 Claude Code，线在手机上")]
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
    let a = Args::parse();
    let web = a.web.unwrap_or_else(default_web);
    let data = a.data.unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share/kite"));
    let token = server::load_token(&data).context("准备访问令牌")?;

    let hub = hub::Hub::new(hub::Config {
        claude: a.claude,
        root: a.root,
        projects: history::projects_dir(),
        idle: Duration::from_secs(a.idle_mins * 60),
        model: a.model,
        data: data.clone(),
    });
    tokio::spawn(hub.clone().load_models());
    let app = server::App { hub, token: token.clone().into(), trust_loopback: true };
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
