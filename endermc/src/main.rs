//! EnderMC - 面向国内玩家的 Minecraft 启动器，基于 portablemc 核心。
//!
//! 作为 .exe 直接双击运行时进入图形界面，通过命令行调用时走 CLI。

mod authlib_injector;
mod accounts;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod web_ui;
#[cfg(windows)]
mod native_theme;
mod launcher;
mod modrinth;
mod progress;
mod session;
mod server_probe;
mod skin_server;
mod ui;
mod ygg;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use portablemc::base::VersionChannel;

use launcher::{start_game, StartParams};
use progress::ProgressHandler;
use session::{Store, StoredAccount};
use ui::ui_log;
use ygg::Client as YggClient;


/// Default main directory, inside the EnderMC installation directory.
fn default_main_dir() -> PathBuf {
    std::env::current_exe().ok()
        .and_then(|p| p.parent().map(|p| p.join("endermc-data")))
        .unwrap_or_else(|| PathBuf::from("endermc-data"))
}


#[derive(Parser)]
#[command(
    name = "endermc",
    version,
    about = "EnderMC - 面向国内玩家的 Minecraft 启动器 (无参数直接运行进入图形界面)",
    long_about = None,
)]
struct Cli {
    /// 主目录 (版本、依赖库、资源、JVM、账号数据均存于此)
    #[arg(long, global = true, env = "ENDERMC_MAIN_DIR", value_parser)]
    main_dir: Option<PathBuf>,

    /// 详细输出, 可重复使用 (-v, -vv, -vvv...)
    #[arg(short = 'v', long = "verbose", action = clap::ArgAction::Count, global = true, value_name = "次数")]
    verbose: u8,

    /// 镜像源: bmclapi / 自定义镜像 URL (覆盖 PMC_MIRROR 环境变量)
    #[arg(short = 'm', long, global = true, value_name = "镜像")]
    mirror: Option<String>,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 启动游戏
    Start {
        /// 版本名, 如 1.21.1 / release / snapshot / fabric:1.21.1 / forge:1.21.1 / neoforge:1.21.1
        #[arg(value_name = "版本")]
        version: String,

        /// 离线模式用户名 (≤16 字符), 等价于不带 -s 的 -u
        #[arg(short = 'o', long, value_name = "名字", conflicts_with_all = ["auth_server", "username"])]
        offline: Option<String>,

        /// 自定义离线 UUID (离线模式专用, 带或不带横线均可)
        #[arg(short = 'i', long, value_name = "UUID", conflicts_with = "auth_server")]
        uuid: Option<String>,

        /// 外置登录 (Yggdrasil) 认证服务器 API 地址, 可用简写 littleskin / ely
        #[arg(short = 's', long, value_name = "服务器", conflicts_with = "offline")]
        auth_server: Option<String>,

        /// 用户名: 配合 -s 为外置登录账号, 否则为离线模式玩家名
        #[arg(short = 'u', long, value_name = "名字", conflicts_with = "offline")]
        username: Option<String>,

        /// 外置登录密码 (不填则使用已保存的会话, 需先 login)
        #[arg(short = 'p', long, requires = "username", value_name = "密码")]
        password: Option<String>,

        /// 离线模式皮肤 PNG 文件 (64x64/64x32, 支持 Steve/Alex 模型自动识别)
        #[arg(long, value_name = "PNG文件")]
        skin: Option<PathBuf>,

        /// 游戏 (.minecraft) 目录, 默认与主目录相同
        #[arg(long, value_name = "目录")]
        mc_dir: Option<PathBuf>,

        /// 指定 Java 可执行文件, 否则自动查找/下载
        #[arg(short = 'j', long, value_name = "路径")]
        jvm: Option<PathBuf>,

        /// 额外的 JVM 参数, 可多次使用
        #[arg(long = "jvm-arg", value_name = "参数")]
        jvm_arg: Vec<String>,

        /// 额外的 JVM 参数串 (空格分隔), 如 --jvm-args "-Xmx4G -XX:+UseG1GC"
        #[arg(long = "jvm-args", value_name = "参数串", allow_hyphen_values = true)]
        jvm_args: Option<String>,

        /// 游戏窗口宽度
        #[arg(long, value_name = "宽度")]
        width: Option<u16>,

        /// 游戏窗口高度
        #[arg(long, value_name = "高度")]
        height: Option<u16>,

        /// 启动后直接进入联机服务器 (host[:port])
        #[arg(long, value_name = "host[:端口]")]
        server: Option<String>,

        /// 演示模式
        #[arg(long)]
        demo: bool,

        /// 只打印启动命令, 不真正启动
        #[arg(long)]
        dry: bool,
    },
    /// 登录外置登录账号 (Yggdrasil, 如 LittleSkin) 并保存会话
    Login {
        /// 账号 (邮箱或用户名)
        #[arg(short = 'u', long, value_name = "账号")]
        username: String,

        /// 密码 (安全起见建议通过环境变量 ENDERMC_PASSWORD 传入)
        #[arg(short = 'p', long, env = "ENDERMC_PASSWORD", hide_env_values = true, value_name = "密码")]
        password: String,

        /// 认证服务器 API 地址, 可用简写 littleskin / ely
        #[arg(short = 's', long, default_value = "littleskin", value_name = "服务器")]
        server: String,
    },
    /// 列出已保存的外置登录账号
    Accounts,
    /// 注销外置登录账号
    Logout {
        /// 账号名 (支持模糊匹配)
        #[arg(value_name = "账号")]
        username: String,
    },
    /// 搜索可用版本
    Search {
        /// 最大显示数量
        #[arg(short = 'l', long, default_value_t = 10, value_name = "数量")]
        limit: usize,
    },
    /// 从 Modrinth 搜索并下载 Mod 到 .minecraft/mods (别名: -mdd)
    #[command(name = "moddownload", alias = "mdd", alias = "moddl", alias = "mod-download")]
    ModDownload {
        /// 搜索关键词 (留空时配合 --project 直接下载指定项目)
        #[arg(value_name = "关键词")]
        query: Option<String>,

        /// 加载器筛选: fabric / forge / neoforge / quilt
        #[arg(short = 'l', long, value_name = "加载器")]
        loader: Option<String>,

        /// 游戏版本筛选, 如 1.21.1
        #[arg(long = "version", value_name = "版本")]
        game_version: Option<String>,

        /// 直接下载指定项目 ID (跳过搜索)
        #[arg(long, value_name = "项目ID", conflicts_with = "query")]
        project: Option<String>,

        /// 显示/下载数量
        #[arg(short = 'n', long, default_value_t = 5, value_name = "数量")]
        limit: usize,

        /// 自动选择第一个结果并下载 (非交互)
        #[arg(short = 'y', long)]
        yes: bool,

        /// Mod 输出目录 (默认 ./.minecraft/mods)
        #[arg(long, value_name = "目录")]
        mods_dir: Option<PathBuf>,
    },
}


fn main() -> ExitCode {

    // Double-clicked without arguments (or with only --classic-ui): launch GUI.
    let gui_only = std::env::args().count() <= 1
        || (std::env::args().count() == 2 && std::env::args().nth(1).as_deref() == Some("--classic-ui"));
    if gui_only {
        return run_gui();
    }

    // `-mdd` is the requested short form for mod downloading. clap only supports
    // single-character short flags, so rewrite it to the subcommand before parsing.
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(arg) = args.get_mut(1) {
        if arg == "-mdd" {
            *arg = std::ffi::OsString::from("moddownload");
        }
    }
    let cli = Cli::parse_from(args);

    // -m/--mirror overrides the PMC_MIRROR env var. Must be applied before any
    // network access (mirror_base() caches on first use).
    if let Some(mirror) = &cli.mirror {
        if !portablemc::mirror::set_mirror_override(Some(mirror)) {
            eprintln!("警告: 镜像配置已初始化, -m/--mirror 未能生效 (请改用 PMC_MIRROR 环境变量)");
        }
    }

    let main_dir = cli.main_dir.clone()
        .unwrap_or_else(default_main_dir);

    // Handle Ctrl-C by killing the game process.
    {
        ctrlc::set_handler(|| {
            let mut guard = launcher::GAME_CHILD.lock().unwrap();
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
                std::process::exit(130);
            }
        }).map_err(|e| eprintln!("无法设置 Ctrl-C 处理器: {e}")).ok();
    }

    match cli.command {
        Cmd::Start { version, offline, auth_server, username, password, uuid, skin, mc_dir, jvm, jvm_arg, jvm_args, width, height, server, demo, dry } => {

            // Merge the repeatable and single-string JVM args.
            let mut all_jvm_args = jvm_arg;
            if let Some(extra) = jvm_args {
                all_jvm_args.extend(extra.split_whitespace().map(|s| s.to_string()));
            }

            // Parse the custom offline UUID.
            let custom_uuid = match uuid {
                Some(raw) => match uuid::Uuid::parse_str(&raw) {
                    Ok(parsed) => Some(parsed),
                    Err(e) => {
                        eprintln!("无效的 UUID '{}': {e} (支持带横线与不带横线格式)", raw);
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };

            let params = StartParams {
                main_dir,
                mc_dir,
                version,
                username: offline.or(username),
                auth_server,
                auth_password: password,
                uuid: custom_uuid,
                skin,
                active_account: None,
                jvm,
                jvm_args: all_jvm_args,
                width,
                height,
                server,
                demo,
                dry,
                install_only: false,
                quiet: false,
                verbose: cli.verbose,
            };

            match start_game(params) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        Cmd::Login { username, password, server } =>
            cmd_login(&main_dir, &username, &password, &server),
        Cmd::Accounts =>
            cmd_accounts(&main_dir),
        Cmd::Logout { username } =>
            cmd_logout(&main_dir, &username),
        Cmd::Search { limit } =>
            cmd_search(&limit),
        Cmd::ModDownload { query, loader, game_version, project, limit, yes, mods_dir } =>
            cmd_moddownload(query, loader, game_version, project, limit, yes, mods_dir),
    }

}

/// GUI entry point (no command line arguments).
#[cfg(windows)]
fn run_gui() -> ExitCode {

    let default_dir = default_main_dir();
    let mut settings = gui::load_settings(&default_dir);
    if settings.main_dir.is_empty() {
        settings.main_dir = default_dir.to_string_lossy().to_string();
    }

    // Detach the console window created for this process (double-click case).
    unsafe {
        winapi::um::wincon::FreeConsole();
    }

    ui_log("EnderMC 启动器");

    // Default: modern WebView UI. `--classic-ui` selects the native fallback.
    let classic = std::env::args().any(|a| a == "--classic-ui");
    let web_failed = if classic { false } else {
        match web_ui::run(settings.clone()) {
            ExitCode::SUCCESS => return ExitCode::SUCCESS,
            ec => ec == ExitCode::FAILURE,
        }
    };
    if web_failed {
        ui_log("WebView 界面不可用, 回退到原生界面");
    }
    gui::run(settings);
    ExitCode::SUCCESS

}

/// GUI entry point stub for non-Windows targets.
#[cfg(not(windows))]
fn run_gui() -> ExitCode {
    eprintln!("图形界面仅支持 Windows, 请使用命令行参数");
    ExitCode::FAILURE
}


fn cmd_search(limit: &usize) -> ExitCode {

    println!("正在获取版本列表 (若已设置 PMC_MIRROR 则走国内镜像)...");

    let handler = ProgressHandler::new(false);
    let manifest = match portablemc::moj::Manifest::request(handler) {
        Ok(manifest) => manifest,
        Err(e) => {
            eprintln!("获取版本列表失败: {e}");
            return ExitCode::FAILURE;
        }
    };

    println!("{:<16} {:<8} 发布时间", "版本", "类型");
    for (index, version) in manifest.iter().enumerate() {
        if index >= *limit {
            break;
        }
        let channel = match version.channel() {
            VersionChannel::Release => "正式版",
            VersionChannel::Snapshot => "快照",
            VersionChannel::Beta => "旧Beta",
            VersionChannel::Alpha => "旧Alpha",
            VersionChannel::Unknown => "未知",
        };
        let release = version.release_time()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M");
        println!("{:<16} {:<8} {}", version.name(), channel, release);
    }

    ExitCode::SUCCESS

}


fn cmd_login(main_dir: &PathBuf, username: &str, password: &str, server: &str) -> ExitCode {

    let api_root = ygg::resolve_api_root(server);
    let store_file = main_dir.join("endermc_accounts.json");
    let (mut store, _) = match Store::load(&store_file) {
        Ok(res) => res,
        Err(e) => {
            eprintln!("无法读取账号数据: {e}");
            return ExitCode::FAILURE;
        }
    };

    let client = YggClient::new(api_root.clone(), store.client_token.clone());

    println!("正在登录 {username} @ {api_root} ...");
    let res = match portablemc::tokio::sync(client.authenticate(username, password)) {
        Ok(res) => res,
        Err(e) => {
            eprintln!("登录失败: {e}");
            return ExitCode::FAILURE;
        }
    };

    let Some(profile) = res.selected_profile else {
        eprintln!("账号没有绑定的 Minecraft 档案, 请先在服务器网站上创建/绑定档案");
        return ExitCode::FAILURE;
    };

    let account = StoredAccount {
        api_root,
        id: profile.id,
        name: profile.name,
        access_token: res.access_token.unwrap_or_default(),
        last_refreshed: Some(chrono::Utc::now().to_rfc3339()),
    };

    println!("登录成功: {} ({})", account.name, account.id);
    store.upsert(account);
    if let Err(e) = store.save(&store_file) {
        eprintln!("保存账号失败: {e}");
        return ExitCode::FAILURE;
    }

    println!("账号已保存到 {}", store_file.display());
    ExitCode::SUCCESS

}


fn cmd_accounts(main_dir: &PathBuf) -> ExitCode {

    let store_file = main_dir.join("endermc_accounts.json");
    let Ok((store, _)) = Store::load(&store_file) else {
        eprintln!("无法读取账号数据");
        return ExitCode::FAILURE;
    };

    if store.accounts.is_empty() {
        println!("还没有保存的账号, 使用 'endermc login' 登录外置登录账号");
        return ExitCode::SUCCESS;
    }

    println!("{:<24} {:<38} 服务器", "账号", "UUID");
    for account in &store.accounts {
        println!("{:<24} {:<38} {}", account.name, account.id, account.api_root);
    }

    ExitCode::SUCCESS

}


/// Prompt the user for a line of input, returning the trimmed answer.
fn read_line(prompt: &str) -> String {
    use std::io::Write;
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut input = String::new();
    let _ = std::io::stdin().read_line(&mut input);
    input.trim().to_string()
}

fn cmd_moddownload(
    query: Option<String>,
    loader: Option<String>,
    game_version: Option<String>,
    project: Option<String>,
    limit: usize,
    yes: bool,
    mods_dir: Option<PathBuf>,
) -> ExitCode {

    // Default output directory: ./.minecraft/mods (current dir), can be overridden.
    let mods_dir = mods_dir.unwrap_or_else(|| PathBuf::from(".minecraft").join("mods"));
    println!("Mod 输出目录: {}", mods_dir.display());

    // Resolve the project ID: either given directly, or via search.
    let project_id = if let Some(id) = project {
        id
    } else {
        let query = match query {
            Some(q) => q,
            None => {
                eprintln!("请提供搜索关键词, 或使用 --project 指定项目 ID");
                return ExitCode::FAILURE;
            }
        };

        println!("正在搜索 Modrinth: {query} ...");
        let hits = match modrinth::search(&query, loader.as_deref(), game_version.as_deref(), limit) {
            Ok(hits) => hits,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        };

        if hits.is_empty() {
            println!("没有找到匹配的 Mod, 试试更换关键词或去掉筛选条件");
            return ExitCode::FAILURE;
        }

        println!("\n{:<4} {:<32} {:<40} {}", "序号", "项目", "标题", "下载量");
        for (i, hit) in hits.iter().enumerate() {
            println!("{:<4} {:<32} {:<40} {}",
                i + 1,
                truncate(&hit.slug, 32),
                truncate(&hit.title, 40),
                hit.downloads);
        }

        let index = if yes {
            0
        } else {
            let answer = read_line(&format!("\n选择要下载的 Mod 序号 (1-{}, 回车取消): ", hits.len()));
            if answer.is_empty() {
                return ExitCode::SUCCESS;
            }
            match answer.parse::<usize>() {
                Ok(n) if n >= 1 && n <= hits.len() => n - 1,
                _ => {
                    eprintln!("无效的序号");
                    return ExitCode::FAILURE;
                }
            }
        };

        hits[index].project_id.clone()
    };

    // Fetch versions for the chosen project.
    println!("\n正在获取 {project_id} 的版本列表 ...");
    let versions = match modrinth::versions(&project_id, loader.as_deref(), game_version.as_deref(), limit) {
        Ok(versions) => versions,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    if versions.is_empty() {
        println!("没有匹配的版本, 试试去掉 --version 或 --loader 筛选");
        return ExitCode::FAILURE;
    }

    println!("\n{:<4} {:<44} {:<14} {}", "序号", "版本", "加载器", "游戏版本");
    for (i, v) in versions.iter().enumerate() {
        println!("{:<4} {:<44} {:<14} {}",
            i + 1,
            truncate(&v.name, 44),
            truncate(&v.loaders.join(","), 14),
            truncate(&v.game_versions.join(","), 30));
    }

    let index = if yes {
        0
    } else {
        let answer = read_line(&format!("\n选择要下载的版本序号 (1-{}, 回车取消): ", versions.len()));
        if answer.is_empty() {
            return ExitCode::SUCCESS;
        }
        match answer.parse::<usize>() {
            Ok(n) if n >= 1 && n <= versions.len() => n - 1,
            _ => {
                eprintln!("无效的序号");
                return ExitCode::FAILURE;
            }
        }
    };

    match modrinth::download_version(&versions[index], &mods_dir) {
        Ok(path) => {
            println!("\nMod 已下载到: {}", path.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }

}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(2)).collect();
        format!("{cut}..")
    }
}


fn cmd_logout(main_dir: &PathBuf, username: &str) -> ExitCode {

    let store_file = main_dir.join("endermc_accounts.json");
    let Ok((mut store, _)) = Store::load(&store_file) else {
        eprintln!("无法读取账号数据");
        return ExitCode::FAILURE;
    };

    if store.remove_by_name(username) {
        println!("已注销账号 {username}");
        let _ = store.save(&store_file);
        ExitCode::SUCCESS
    } else {
        eprintln!("未找到账号 {username}");
        ExitCode::FAILURE
    }

}
