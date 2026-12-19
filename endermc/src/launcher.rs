//! Game launch pipeline shared by the CLI and the GUI.

use std::path::PathBuf;
use std::process::{Child, Command as StdCommand, Stdio};
use std::io::{BufRead, BufReader};
use std::sync::Mutex;

use portablemc::base::JvmPolicy;
use portablemc::fabric;
use portablemc::forge;
use portablemc::moj::{self, QuickPlay};

use crate::authlib_injector;
use crate::progress::ProgressHandler;
use crate::session::{Store, StoredAccount};
use crate::skin_server;
use crate::ui;
use crate::ygg;

/// The child game process, shared for proper kill on Ctrl-C.
pub static GAME_CHILD: Mutex<Option<Child>> = Mutex::new(None);

/// Parameters for a game launch, shared between the CLI and the GUI.
#[derive(Debug, Clone)]
pub struct StartParams {
    pub main_dir: PathBuf,
    pub mc_dir: Option<PathBuf>,
    /// Version spec: 1.21.1 / release / snapshot / fabric:1.21.1 / forge:1.21.1...
    pub version: String,
    /// Username: with `auth_server` it is the Yggdrasil account, otherwise the
    /// offline username.
    pub username: Option<String>,
    pub auth_server: Option<String>,
    pub auth_password: Option<String>,
    /// Custom offline UUID (offline mode only), overrides the name-derived one.
    pub uuid: Option<uuid::Uuid>,
    /// Local skin PNG for offline mode.
    pub skin: Option<PathBuf>,
    /// Selected account key from the unified account manager:
    /// "offline" / "msa:<uuid>" / "ygg:<api>|<name>".
    /// None means offline (backwards compatible with CLI / native GUI).
    pub active_account: Option<String>,
    pub jvm: Option<PathBuf>,
    pub jvm_args: Vec<String>,
    pub width: Option<u16>,
    pub height: Option<u16>,
    pub server: Option<String>,
    pub demo: bool,
    pub dry: bool,
    /// Install the game files only, without launching (GUI download page).
    pub install_only: bool,
    /// Quiet mode (GUI): suppress download progress bars.
    pub quiet: bool,
    /// Verbosity level from `-v` flags (0 = normal).
    pub verbose: u8,
}

/// Run the whole launch pipeline: authentication, installation, then game
/// process (blocking until game exit, unless `dry`).
pub fn start_game(p: StartParams) -> Result<(), String> {

    let main_dir = p.main_dir.clone();
    let mc_dir = p.mc_dir.clone().unwrap_or_else(|| main_dir.clone());

    if p.verbose >= 1 {
        ui::log(format!("主目录: {}", main_dir.display()));
        ui::log(format!("镜像: {}", 
            if portablemc::mirror::mirror_base().is_some() { "已启用 (PMC_MIRROR)" } else { "未启用 (官方源)" }));
    }

    let installer = parse_version_spec(&p.version)?;

    // ===================== //
    // Authentication (认证)  //
    // ===================== //

    // Resolve the active account. Priority: explicit auth_server (CLI/native),
    // then active_account key (WebView), then offline fallback.
    let active = p.active_account.as_deref().unwrap_or("offline");

    let auth: StartAuth = if let Some(uuid_str) = active.strip_prefix("msa:") {
        // Official Microsoft authentication (OAuth device code, fully legal).
        let uuid: uuid::Uuid = uuid_str.parse()
            .map_err(|e| format!("无效的微软账号标识: {e}"))?;
        let db = portablemc::msa::Database::new(crate::accounts::msa_db_path(&main_dir));
        let mut account = db.load_from_uuid(uuid)
            .map_err(|e| format!("读取微软账号失败: {e}"))?
            .ok_or_else(|| "微软账号不存在, 请重新登录".to_string())?;
        // Validate; refresh the token if outdated.
        match account.request_profile() {
            Ok(()) => {}
            Err(portablemc::msa::AuthError::OutdatedToken) => {
                ui::log("微软账号令牌已过期, 正在刷新...");
                account.request_refresh()
                    .map_err(|e| format!("刷新微软账号失败: {e}"))?;
                let _ = db.store(account.clone());
            }
            Err(e) => return Err(format!("微软账号验证失败: {e}")),
        }
        ui::log(format!("微软正版登录: {} ({})", account.username(), account.uuid()));
        StartAuth::MicrosoftAccount(account)

    } else if let Some(rest) = active.strip_prefix("ygg:") {
        // External (Yggdrasil) account — uses the stored token, no password needed.
        let (api_root, name) = rest.split_once('|')
            .ok_or_else(|| "无效的外置账号标识".to_string())?;
        let store_file = crate::accounts::ygg_store_path(&main_dir);
        let (store, _) = Store::load(&store_file)
            .map_err(|e| format!("无法读取账号数据 {}: {e}", store_file.display()))?;
        let saved = store.accounts.iter()
            .find(|a| a.api_root == api_root && a.name == name)
            .cloned()
            .ok_or_else(|| "外置账号不存在, 请重新登录".to_string())?;
        ui::log(format!("外置登录: {} ({})", saved.name, saved.api_root));
        StartAuth::YggdrasilAccount(saved)

    } else if let Some(api_server) = &p.auth_server {
        // Legacy path: explicit auth server + username/password (CLI / native).
        let api_root = ygg::resolve_api_root(api_server);
        ui::log(format!("外置登录服务器: {api_root}"));

        let store_file = main_dir.join("endermc_accounts.json");
        let (mut store, _) = Store::load(&store_file)
            .map_err(|e| format!("无法读取账号数据 {}: {e}", store_file.display()))?;

        let client = ygg::Client::new(api_root.clone(), store.client_token.clone());

        StartAuth::YggdrasilAccount(authenticate_yggdrasil(&client, &mut store, p.username.as_deref(), p.auth_password.as_deref(), &store_file)
            .map_err(|e| {
                ui::log_err(format!("外置登录失败: {e}"));
                if e.server_side {
                    "提示: 请检查账号密码是否正确，或账号是否已在认证服务器绑定 Minecraft 档案".to_string()
                } else {
                    "提示: 可通过设置 HTTPS_PROXY 使用代理, 或 PMC_EXTRA_CA 指定企业/学校代理证书, PMC_TLS_INSECURE=1 跳过证书验证 (不安全)".to_string()
                }
            })?)

    } else if let Some(username) = &p.username {
        // Username without an auth server: offline mode, with optional custom UUID.
        StartAuth::Offline(username.clone(), p.uuid)
    } else {
        StartAuth::Offline("Player".to_string(), p.uuid)
    };

    // ======================== //
    // Local skin (离线皮肤)      //
    // ======================== //

    let skin_srv = match (&auth, &p.skin) {
        (StartAuth::Offline(name, custom_uuid), Some(skin_path)) => {
            let srv = skin_server::start(name.as_str(), skin_path, *custom_uuid)?;
            ui::log(format!("已启用离线皮肤: {}", skin_path.display()));
            Some(srv)
        }
        (StartAuth::YggdrasilAccount(_), Some(_)) => {
            ui::log("提示: 外置登录已提供皮肤, 忽略 --skin 参数");
            None
        }
        (StartAuth::MicrosoftAccount(_), Some(_)) => {
            ui::log("提示: 微软账号使用正版皮肤, 忽略 --skin 参数");
            None
        }
        _ => None,
    };

    // ======================= //
    // Authlib-injector (注入)  //
    // ======================= //

    let agent_jar = if skin_srv.is_some() || matches!(auth, StartAuth::YggdrasilAccount(_)) {
        let (jar_path, _version) = authlib_injector::ensure_agent(&main_dir)
            .map_err(|e| format!("authlib-injector 获取失败: {e}"))?;
        Some(jar_path)
    } else {
        None
    };

    // ================= //
    // Install (安装)     //
    // ================= //

    let handler = ProgressHandler::new(p.quiet);
    ui::log("开始安装/验证游戏文件 (若已设置 PMC_MIRROR 则走国内镜像)...");

    let install_result = match installer {
        AnyInstaller::Mojang(version) => {
            let mut inst = moj::Installer::new(version);
            apply_args(&mut inst, &main_dir, &mc_dir, &auth, &p);
            inst.install(handler).map_err(|e| { log_install_error(&e); format!("安装失败: {e}") })
        }
        AnyInstaller::Fabric(loader, game_version, loader_version) => {
            let mut inst = fabric::Installer::new(loader, game_version, loader_version);
            apply_args(inst.mojang_mut(), &main_dir, &mc_dir, &auth, &p);
            inst.install(handler).map_err(|e| { log_install_error(&e); format!("Fabric 安装失败: {e}") })
        }
        AnyInstaller::Forge(loader, version) => {
            let mut inst = forge::Installer::new(loader, version);
            apply_args(inst.mojang_mut(), &main_dir, &mc_dir, &auth, &p);
            inst.install(handler).map_err(|e| { log_install_error(&e); format!("Forge/NeoForge 安装失败: {e}") })
        }
    };

    let mut game = match install_result {
        Ok(game) => game,
        Err(e) => {
            ui::log("");
            return Err(e);
        }
    };

    // Install-only mode (GUI download page): stop before authentication-injected
    // launch steps and the game process itself.
    if p.install_only {
        drop(game);
        drop(skin_srv);
        ui::log("安装/验证完成 (未启动游戏)");
        return Ok(());
    }

    // Authlib-injector injection, before any user-provided JVM args.
    if let Some(jar_path) = &agent_jar {
        let api_root = match &skin_srv {
            Some(srv) => srv.api_root.clone(),
            None => ygg::resolve_api_root(p.auth_server.as_ref().unwrap()),
        };
        game.jvm_args.insert(0, authlib_injector::javaagent_arg(jar_path, &api_root));
        ui::log(format!("已启用外置登录注入: authlib-injector ({api_root})"));
    }

    game.jvm_args.extend(p.jvm_args.iter().cloned());

    // ================== //
    // Launch (启动)       //
    // ================== //

    let command = game.command();
    ui::log(format!("启动命令: {} {}", command.get_program().to_string_lossy(),
        command.get_args().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ")));

    if p.dry {
        // Keep the skin server referenced until here (it would be useless anyway).
        drop(skin_srv);
        return Ok(());
    }

    ui::log("正在启动游戏...");
    run_game(command).map_err(|e| format!("游戏进程异常: {e}"))?;

    // Keep the skin server alive until the game exits (it drops here).
    drop(skin_srv);
    Ok(())

}


/// Resolved authentication method, common to all installers.
enum StartAuth {
    Offline(String, Option<uuid::Uuid>),
    YggdrasilAccount(StoredAccount),
    MicrosoftAccount(portablemc::msa::Account),
}

/// Resolve the version spec into the right installer.
enum AnyInstaller {
    Mojang(moj::Version),
    Fabric(fabric::Loader, fabric::GameVersion, fabric::LoaderVersion),
    Forge(forge::Loader, forge::Version),
}

fn parse_version_spec(spec: &str) -> Result<AnyInstaller, String> {

    let (kind, rest) = match spec.split_once(':') {
        Some((prefix @ ("release" | "snapshot" | "vanilla" | "fabric" | "quilt" | "forge" | "neoforge"), rest)) =>
            (prefix, Some(rest)),
        Some((unknown, _)) => return Err(format!("未知的版本类型 '{unknown}', 支持: fabric/forge/neoforge/quilt/release/snapshot")),
        None => ("vanilla", None),
    };

    match kind {
        "release" => Ok(AnyInstaller::Mojang(moj::Version::Release)),
        "snapshot" => Ok(AnyInstaller::Mojang(moj::Version::Snapshot)),
        "vanilla" => Ok(AnyInstaller::Mojang(moj::Version::Name(rest.unwrap_or(spec).to_string()))),
        "fabric" | "quilt" => {
            let rest = rest.unwrap_or(spec);
            let (game_version, loader_version) = match rest.split_once('@') {
                Some((game, loader)) => (game, fabric::LoaderVersion::Name(loader.to_string())),
                None => (rest, fabric::LoaderVersion::Stable),
            };
            let loader = match kind {
                "fabric" => fabric::Loader::Fabric,
                _ => fabric::Loader::Quilt,
            };
            Ok(AnyInstaller::Fabric(loader, fabric::GameVersion::Name(game_version.to_string()), loader_version))
        }
        "forge" => Ok(AnyInstaller::Forge(forge::Loader::Forge, forge::Version::Unstable(rest.unwrap_or(spec).to_string()))),
        "neoforge" => Ok(AnyInstaller::Forge(forge::Loader::NeoForge, forge::Version::Unstable(rest.unwrap_or(spec).to_string()))),
        _ => unreachable!(),
    }

}

/// Apply common arguments to a Mojang installer, including authentication.
fn apply_args(
    installer: &mut moj::Installer,
    main_dir: &PathBuf,
    mc_dir: &PathBuf,
    auth: &StartAuth,
    p: &StartParams,
) {

    {
        let base = installer.base_mut();
        base.set_main_dir(main_dir.clone());
        base.set_mc_dir(mc_dir.clone());

        if let Some(jvm) = &p.jvm {
            base.set_jvm_policy(JvmPolicy::Static(jvm.clone()));
        } else {
            // Prefer a Mojang JVM (guaranteed compatible and mirror-downloadable),
            // then fall back to the system JVM.
            base.set_jvm_policy(JvmPolicy::MojangThenSystem);
        }
    }

    match auth {
        StartAuth::Offline(username, custom_uuid) => {
            if let Some(uuid) = custom_uuid {
                installer.set_auth_offline(*uuid, username.clone());
            } else {
                installer.set_auth_offline_username(username.clone());
            }
        }
        StartAuth::YggdrasilAccount(account) => {
            installer.set_auth_yggdrasil(account.id, account.name.clone(), account.access_token.clone());
        }
        StartAuth::MicrosoftAccount(account) => {
            // Official Mojang/Microsoft session — can join online-mode servers.
            installer.set_auth_msa(account);
        }
    }

    if p.demo {
        installer.set_demo(true);
    }

    if let (Some(width), Some(height)) = (p.width, p.height) {
        installer.set_resolution(width, height);
    }

    if let Some(server) = &p.server {
        let (host, port) = match server.split_once(':') {
            Some((host, port)) => (host, port.parse::<u16>().ok()),
            None => (server.as_str(), None),
        };
        installer.set_quick_play(QuickPlay::Multiplayer { host: host.to_string(), port: port.unwrap_or(25565) });
    }

}


/// Authenticate against a Yggdrasil server: try the saved session first (validate,
/// then refresh), re-authenticate with the password when needed or provided.
pub fn authenticate_yggdrasil(
    client: &ygg::Client,
    store: &mut Store,
    username: Option<&str>,
    password: Option<&str>,
    store_file: &PathBuf,
) -> Result<StoredAccount, ygg::Error> {

    // 1. Try saved sessions (when no username is forced, take the first one from
    // this server; when a username is given, look for it).
    let saved = store.accounts.iter()
        .filter(|a| a.api_root == client.api_root)
        .find(|a| username.map(|u| a.name.to_lowercase() == u.to_lowercase()).unwrap_or(true))
        .cloned();

    if let Some(saved) = saved {

        ui::log(format!("找到已保存的会话: {} ({})", saved.name, saved.id));

        // Validate the token.
        let valid = portablemc::tokio::sync(client.validate(&saved.access_token)).unwrap_or(false);
        if valid {
            ui::log("会话有效");
            return Ok(saved);
        }

        ui::log("会话已失效, 尝试刷新...");
        match portablemc::tokio::sync(client.refresh(&saved.access_token)) {
            Ok(res) => {
                if let (Some(token), Some(profile)) = (res.access_token, res.selected_profile) {
                    let account = StoredAccount {
                        api_root: client.api_root.clone(),
                        id: profile.id,
                        name: profile.name,
                        access_token: token,
                        last_refreshed: Some(chrono::Utc::now().to_rfc3339()),
                    };
                    store.upsert(account.clone());
                    let _ = store.save(store_file);
                    ui::log("会话已刷新");
                    return Ok(account);
                }
            }
            Err(e) => {
                if password.is_none() {
                    return Err(e);
                }
                ui::log("刷新失败, 将使用密码重新登录...");
            }
        }

    }

    // 2. Authenticate with username + password.
    let (Some(username), Some(password)) = (username, password) else {
        return Err(ygg::Error::local(
            "需要用户名和密码进行登录, 请使用 -u 和 -p 参数, 或先运行 endermc login 保存会话".to_string(),
        ));
    };

    ui::log(format!("正在登录 {username} @ {} ...", client.api_root));
    let res = portablemc::tokio::sync(client.authenticate(username, password))?;

    let Some(profile) = res.selected_profile else {
        if res.available_profiles.is_empty() {
            return Err(ygg::Error::server(format!(
                "账号 {username} 没有绑定的 Minecraft 档案, 请先在认证服务器网站上创建/绑定档案"
            )));
        }
        let profiles = res.available_profiles.iter()
            .map(|p| format!("{} ({})", p.name, p.id))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ygg::Error::server(format!(
            "账号有多个档案但服务器未返回所选档案: {profiles}"
        )));
    };

    let account = StoredAccount {
        api_root: client.api_root.clone(),
        id: profile.id,
        name: profile.name,
        access_token: res.access_token
            .ok_or_else(|| ygg::Error::local("认证服务器未返回 accessToken".to_string()))?,
        last_refreshed: Some(chrono::Utc::now().to_rfc3339()),
    };

    store.upsert(account.clone());
    let _ = store.save(store_file);
    ui::log(format!("登录成功: {} ({})", account.name, account.id));

    Ok(account)

}


/// Walk the error source chain and print detailed download failures (URL + reason),
/// which greatly helps diagnosing mirror/network problems.
fn log_install_error(e: &(dyn std::error::Error + 'static)) {

    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(e);

    while let Some(err) = source {
        if let Some(portablemc::base::Error::Download { batch }) = err.downcast_ref::<portablemc::base::Error>() {
            for entry_error in batch.iter_errors() {
                ui::log_err(format!("  下载失败: {}", entry_error.url()));
                ui::log_err(format!("    原因: {entry_error}"));
                ui::log_err("    提示: 若使用镜像失败, 可尝试关闭镜像, 或设置 HTTPS_PROXY 使用代理");
            }
        }
        source = err.source();
    }

}


/// Run the game process, streaming its stdout to the console/log.
fn run_game(mut command: StdCommand) -> std::io::Result<()> {

    let mut guard = GAME_CHILD.lock().unwrap();
    command.stdout(Stdio::piped());
    command.stderr(Stdio::inherit());

    let mut child = command.spawn()?;
    ui::log(format!("游戏已启动 (PID {}), 游戏输出如下:", child.id()));

    let mut pipe = BufReader::new(child.stdout.take().unwrap());
    *guard = Some(child);
    let guard = &mut *guard;

    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match pipe.read_until(b'\n', &mut buffer)? {
            0 => break,
            _ => {
                ui::log_raw(&String::from_utf8_lossy(&buffer));
            }
        }
    }

    // Wait for the process to finish.
    if let Some(child) = guard.as_mut() {
        let status = child.wait()?;
        ui::log(format!("游戏已退出 (代码 {})", status.code().unwrap_or_default()));
    }

    Ok(())

}
