//! Unified account management across offline / Microsoft / Yggdrasil (external)
//! logins. Microsoft accounts live in portablemc's `msa::Database` (real OAuth
//! device-code flow — fully legal, official authentication); Yggdrasil accounts
//! live in `session::Store`; the offline identity is just a name + optional UUID.
//!
//! The active account is selected by a string key stored in GUI settings:
//!   - "offline"          -> offline mode (name from settings.username)
//!   - "msa:<uuid>"       -> a Microsoft account from the msa database
//!   - "ygg:<api>|<name>" -> an external (Yggdrasil) account

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use portablemc::msa;

/// Azure application id used by PortableMC's official example. It is a public
/// client id (no secret) used solely for the OAuth device-code flow.
pub const AZURE_APP_ID: &str = "708e91b5-99f8-4a1d-80ec-e746cbb24771";

/// A light summary of one saved account, safe to send to the JS bridge.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AccountInfo {
    /// Key used to select this account (msa:<uuid> / ygg:<api>|<name> / offline).
    pub key: String,
    /// Display name (player name).
    pub name: String,
    /// Account type: "microsoft" / "external" / "offline".
    pub kind: String,
    /// Extra detail (email-ish / auth server / note).
    pub detail: String,
}

/// State for an in-progress Microsoft device-code login.
#[derive(Default)]
struct PendingMsa {
    /// Set while `wait()` is running in a background thread.
    in_progress: bool,
    /// user code to display.
    user_code: String,
    /// verification URI to display.
    verification_uri: String,
    /// final result message (success or error), consumed by the UI.
    result: Option<(bool, String)>,
}

static PENDING: OnceLock<Mutex<PendingMsa>> = OnceLock::new();

fn pending() -> &'static Mutex<PendingMsa> {
    PENDING.get_or_init(|| Mutex::new(PendingMsa::default()))
}

/// Path to the Microsoft account database.
pub fn msa_db_path(main_dir: &Path) -> PathBuf {
    main_dir.join("msa_accounts.json")
}

/// Path to the Yggdrasil account store.
pub fn ygg_store_path(main_dir: &Path) -> PathBuf {
    main_dir.join("endermc_accounts.json")
}

/// List every saved account across all backends, plus the offline entry.
pub fn list_accounts(main_dir: &Path) -> Vec<AccountInfo> {
    let mut out = vec![AccountInfo {
        key: "offline".to_string(),
        name: "离线模式".to_string(),
        kind: "offline".to_string(),
        detail: "自定义玩家名，无法进入正版验证服务器".to_string(),
    }];

    // Microsoft accounts.
    let db = msa::Database::new(msa_db_path(main_dir));
    if let Ok(iter) = db.load_iter() {
        for account in iter {
            out.push(AccountInfo {
                key: format!("msa:{}", account.uuid()),
                name: account.username().to_string(),
                kind: "microsoft".to_string(),
                detail: "微软正版账号".to_string(),
            });
        }
    }

    // Yggdrasil (external) accounts.
    if let Ok(store_file) = crate::session::Store::load(ygg_store_path(main_dir)) {
        for acc in &store_file.0.accounts {
            out.push(AccountInfo {
                key: format!("ygg:{}|{}", acc.api_root, acc.name),
                name: acc.name.clone(),
                kind: "external".to_string(),
                detail: format!("外置登录: {}", acc.api_root),
            });
        }
    }

    out
}

/// Start a Microsoft device-code login in the background. Returns the user code
/// and verification URI for the user to authorize in a browser.
pub fn begin_msa_login(main_dir: &Path) -> Result<(String, String), String> {
    {
        let mut p = pending().lock().unwrap();
        if p.in_progress {
            return Err("已有登录正在进行中".to_string());
        }
        p.in_progress = true;
        p.result = None;
    }

    let auth = msa::Auth::new(AZURE_APP_ID);
    let flow = auth.request_device_code()
        .map_err(|e| {
            pending().lock().unwrap().in_progress = false;
            format!("无法获取设备码: {e}")
        })?;

    let user_code = flow.user_code().to_string();
    let uri = flow.verification_uri().to_string();
    {
        let mut p = pending().lock().unwrap();
        p.user_code = user_code.clone();
        p.verification_uri = uri.clone();
    }

    let db_path = msa_db_path(main_dir);
    let flow = flow;
    std::thread::spawn(move || {
        let result = flow.wait().and_then(|account| {
            let name = account.username().to_string();
            let db = msa::Database::new(&db_path);
            db.store(account).map_err(|e| msa::AuthError::Unknown(format!("保存账号失败: {e}")))?;
            Ok(name)
        });
        let msg = match result {
            Ok(name) => (true, format!("登录成功: {name}")),
            Err(e) => (false, format!("登录失败: {e}")),
        };
        let mut p = pending().lock().unwrap();
        p.result = Some(msg);
        p.in_progress = false;
    });

    Ok((user_code, uri))
}

/// Poll the state of a Microsoft device-code login. Returns
/// (in_progress, user_code, verification_uri, Option<(ok, message)>).
pub fn msa_login_status() -> (bool, String, String, Option<(bool, String)>) {
    let mut p = pending().lock().unwrap();
    let result = p.result.take();
    (p.in_progress, p.user_code.clone(), p.verification_uri.clone(), result)
}

/// Remove a saved account by its selection key.
pub fn remove_account(main_dir: &Path, key: &str) -> Result<(), String> {
    if let Some(uuid_str) = key.strip_prefix("msa:") {
        let uuid: uuid::Uuid = uuid_str.parse().map_err(|e| format!("无效 UUID: {e}"))?;
        let db = msa::Database::new(msa_db_path(main_dir));
        db.remove_from_uuid(uuid)
            .map_err(|e| format!("删除微软账号失败: {e}"))?;
    } else if let Some(rest) = key.strip_prefix("ygg:") {
        let (api, name) = rest.split_once('|').ok_or_else(|| "无效的账号键".to_string())?;
        let path = ygg_store_path(main_dir);
        let (mut store, _) = crate::session::Store::load(&path)
            .map_err(|e| format!("读取账号数据失败: {e}"))?;
        store.accounts.retain(|a| !(a.api_root == api && a.name == name));
        store.save(&path).map_err(|e| format!("保存账号数据失败: {e}"))?;
    } else {
        return Err("离线账号不可删除".to_string());
    }
    Ok(())
}
