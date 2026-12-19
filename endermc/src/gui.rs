//! Native Windows GUI for EnderMC, shown when the exe is launched without
//! arguments (double-click). HMCL-style layout: a left sidebar for navigation
//! and one page per feature (启动 / 下载 / Mod / 设置 / 日志).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use native_windows_derive::NwgUi;
use native_windows_gui as nwg;
use native_windows_gui::NativeUi;

use crate::launcher::{self, StartParams};
use crate::ui;

/// One row of the Mojang versions manifest.
#[derive(Clone)]
pub struct VerRow {
    pub name: String,
    pub channel: String,
    pub date: String,
}

/// Events from background threads to the GUI.
pub enum GuiEvent {
    /// Version list fetched from the manifest.
    Versions(Vec<VerRow>),
    /// Launch/install thread finished, with a final message.
    Finished(String),
}

/// Persisted GUI settings.
#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct GuiSettings {
    pub main_dir: String,
    pub version: String,
    pub username: String,
    pub skin: String,
    pub jvm_args: String,
    pub uuid: String,
    pub mirror: bool,
    /// Currently selected account key (offline / msa:<uuid> / ygg:<api>|<name>).
    #[serde(default)]
    pub active_account: String,
}

// Pending log lines and events, drained by the UI thread on Notice.
static LOG_QUEUE: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static EVT_QUEUE: Mutex<VecDeque<GuiEvent>> = Mutex::new(VecDeque::new());
static NOTICE: OnceLock<nwg::NoticeSender> = OnceLock::new();
static SAVED_VERSION: OnceLock<String> = OnceLock::new();

// Full version list + the names currently displayed (for row -> version mapping).
static VERSIONS: Mutex<Vec<VerRow>> = Mutex::new(Vec::new());
static SHOWN_NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

// Progress bar animation state.
static PROGRESS_POS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn wake_ui() {
    if let Some(sender) = NOTICE.get() {
        sender.notice();
    }
}

fn push_log(line: String) {
    LOG_QUEUE.lock().unwrap().push_back(line);
    wake_ui();
}

fn push_event(event: GuiEvent) {
    EVT_QUEUE.lock().unwrap().push_back(event);
    wake_ui();
}

const NAV_LABELS: [&str; 5] = ["主页", "下载游戏", "Mod 下载", "设置", "日志"];

#[derive(NwgUi, Default)]
pub struct GuiApp {

    #[nwg_control(flags: "WINDOW|MINIMIZE_BOX|VISIBLE", size: (960, 620), position: (200, 80), title: "EnderMC 启动器")]
    #[nwg_events(OnWindowClose: [GuiApp::on_close])]
    window: nwg::Window,

    #[nwg_control(text: "就绪")]
    sb_status: nwg::StatusBar,

    #[nwg_control(interval: 60, stopped: true)]
    #[nwg_events(OnTimerTick: [GuiApp::on_tick])]
    t_anim: nwg::Timer,

    // ---- Fonts ----
    #[nwg_resource(family: "Microsoft YaHei UI", size: 26, weight: 700)]
    font_logo: nwg::Font,
    #[nwg_resource(family: "Microsoft YaHei UI", size: 15, weight: 600)]
    font_nav: nwg::Font,
    #[nwg_resource(family: "Microsoft YaHei UI", size: 16, weight: 600)]
    font_page_title: nwg::Font,
    #[nwg_resource(family: "Microsoft YaHei UI", size: 16, weight: 700)]
    font_launch: nwg::Font,

    // ==================== //
    // Sidebar (导航栏)       //
    // ==================== //
    #[nwg_control(parent: window, position: (0, 0), size: (200, 560))]
    frame_side: nwg::Frame,

    #[nwg_control(parent: frame_side, text: "EnderMC", size: (170, 36), position: (16, 22))]
    lbl_logo: nwg::Label,

    #[nwg_control(parent: frame_side, text: "Minecraft 启动器", size: (170, 22), position: (18, 60))]
    lbl_sub: nwg::Label,

    #[nwg_control(parent: frame_side, text: "▶ 主页", size: (178, 38), position: (11, 108))]
    #[nwg_events(OnButtonClick: [GuiApp::on_nav_home])]
    btn_nav_home: nwg::Button,

    #[nwg_control(parent: frame_side, text: "下载游戏", size: (178, 38), position: (11, 150))]
    #[nwg_events(OnButtonClick: [GuiApp::on_nav_dl])]
    btn_nav_dl: nwg::Button,

    #[nwg_control(parent: frame_side, text: "Mod 下载", size: (178, 38), position: (11, 192))]
    #[nwg_events(OnButtonClick: [GuiApp::on_nav_mods])]
    btn_nav_mods: nwg::Button,

    #[nwg_control(parent: frame_side, text: "设置", size: (178, 38), position: (11, 234))]
    #[nwg_events(OnButtonClick: [GuiApp::on_nav_settings])]
    btn_nav_settings: nwg::Button,

    #[nwg_control(parent: frame_side, text: "日志", size: (178, 38), position: (11, 276))]
    #[nwg_events(OnButtonClick: [GuiApp::on_nav_log])]
    btn_nav_log: nwg::Button,

    #[nwg_control(parent: frame_side, text: "证书/镜像问题已内置修复\n离线皮肤支持", size: (180, 44), position: (16, 500))]
    lbl_side_info: nwg::Label,

    // ==================== //
    // Page: 主页            //
    // ==================== //
    #[nwg_control(parent: window, position: (200, 0), size: (744, 560))]
    frame_home: nwg::Frame,

    #[nwg_control(parent: frame_home, text: "开始游戏", size: (300, 28), position: (16, 18))]
    lbl_home_title: nwg::Label,

    #[nwg_control(parent: frame_home, position: (16, 58), size: (712, 96), flags: "VISIBLE|BORDER")]
    frame_card: nwg::Frame,

    #[nwg_control(parent: frame_card, text: "游戏版本", size: (200, 22), position: (20, 12))]
    lbl_card_ver: nwg::Label,

    #[nwg_control(parent: frame_card, size: (300, 220), position: (20, 40), collection: vec!["(加载中...)".to_string()])]
    cmb_ver: nwg::ComboBox<String>,

    #[nwg_control(parent: frame_card, text: "刷新版本", size: (110, 30), position: (334, 40))]
    #[nwg_events(OnButtonClick: [GuiApp::on_refresh_versions])]
    btn_refresh: nwg::Button,

    #[nwg_control(parent: frame_card, text: "最新正式版: -\n最新快照: -", size: (240, 46), position: (456, 40))]
    lbl_latest: nwg::Label,

    #[nwg_control(parent: frame_home, text: "玩家名 (离线):", size: (110, 24), position: (16, 178))]
    lbl_user: nwg::Label,

    #[nwg_control(parent: frame_home, size: (360, 28), position: (130, 174))]
    txt_user: nwg::TextInput,

    #[nwg_control(parent: frame_home, text: "皮肤 PNG (离线):", size: (120, 24), position: (16, 218))]
    lbl_skin: nwg::Label,

    #[nwg_control(parent: frame_home, size: (300, 28), position: (130, 214))]
    txt_skin: nwg::TextInput,

    #[nwg_control(parent: frame_home, text: "浏览...", size: (90, 30), position: (440, 213))]
    #[nwg_events(OnButtonClick: [GuiApp::on_browse_skin])]
    btn_skin: nwg::Button,

    #[nwg_control(parent: frame_home, text: "▶  启动游戏", size: (240, 52), position: (16, 268))]
    #[nwg_events(OnButtonClick: [GuiApp::on_launch])]
    btn_launch: nwg::Button,

    #[nwg_control(parent: frame_home, text: "就绪", size: (460, 52), position: (268, 268))]
    lbl_status: nwg::Label,

    #[nwg_control(parent: frame_home, position: (16, 336), size: (712, 14), range: 0..100, pos: 0)]
    pb_main: nwg::ProgressBar,

    #[nwg_control(parent: frame_home, text: "提示: 下载其他版本请到\"下载游戏\", Mod 到\"Mod 下载\", 高级参数到\"设置\"。",
        size: (712, 60), position: (16, 366))]
    lbl_home_hint: nwg::Label,

    // ==================== //
    // Page: 下载游戏         //
    // ==================== //
    #[nwg_control(parent: window, position: (200, 0), size: (744, 560), flags: "NONE")]
    frame_dl: nwg::Frame,

    #[nwg_control(parent: frame_dl, text: "下载游戏", size: (300, 28), position: (16, 18))]
    lbl_dl_title: nwg::Label,

    #[nwg_control(parent: frame_dl, size: (130, 200), position: (16, 54), collection: vec!["全部版本".to_string(), "正式版".to_string(), "测试版".to_string()])]
    cmb_filter: nwg::ComboBox<String>,

    #[nwg_control(parent: frame_dl, text: "刷新列表", size: (110, 30), position: (154, 53))]
    #[nwg_events(OnButtonClick: [GuiApp::on_refresh_versions])]
    btn_dl_refresh: nwg::Button,

    #[nwg_control(parent: frame_dl, text: "安装选中版本", size: (150, 30), position: (578, 53))]
    #[nwg_events(OnButtonClick: [GuiApp::on_install])]
    btn_install: nwg::Button,

    #[nwg_control(parent: frame_dl, size: (712, 440), position: (16, 94),
        flags: "VISIBLE|SINGLE_SELECTION|TAB_STOP",
        ex_flags: nwg::ListViewExFlags::FULL_ROW_SELECT)]
    lv_versions: nwg::ListView,

    #[nwg_control(parent: frame_dl, text: "双击版本或点\"安装选中版本\"即可下载安装 (支持镜像加速)。", size: (712, 24), position: (16, 536))]
    lbl_dl_hint: nwg::Label,

    // ==================== //
    // Page: Mod 下载         //
    // ==================== //
    #[nwg_control(parent: window, position: (200, 0), size: (744, 560), flags: "NONE")]
    frame_mods: nwg::Frame,

    #[nwg_control(parent: frame_mods, text: "Mod 下载 (Modrinth)", size: (300, 28), position: (16, 18))]
    lbl_mods_title: nwg::Label,

    #[nwg_control(parent: frame_mods, size: (200, 28), position: (16, 54))]
    txt_query: nwg::TextInput,

    #[nwg_control(parent: frame_mods, text: "加载器:", size: (60, 24), position: (226, 58))]
    lbl_loader: nwg::Label,

    #[nwg_control(parent: frame_mods, size: (104, 200), position: (286, 54),
        collection: vec!["fabric".to_string(), "forge".to_string(), "neoforge".to_string(), "quilt".to_string(), "(不限)".to_string()])]
    cmb_loader: nwg::ComboBox<String>,

    #[nwg_control(parent: frame_mods, text: "游戏版本:", size: (74, 24), position: (400, 58))]
    lbl_mcver: nwg::Label,

    #[nwg_control(parent: frame_mods, size: (96, 28), position: (474, 54))]
    txt_mcver: nwg::TextInput,

    #[nwg_control(parent: frame_mods, text: "搜索 Mod", size: (120, 30), position: (608, 54))]
    #[nwg_events(OnButtonClick: [GuiApp::on_mod_search])]
    btn_search: nwg::Button,

    #[nwg_control(parent: frame_mods, text: "下载选中", size: (120, 30), position: (16, 92))]
    #[nwg_events(OnButtonClick: [GuiApp::on_mod_download])]
    btn_download: nwg::Button,

    #[nwg_control(parent: frame_mods, text: "打开 mods 目录", size: (150, 30), position: (146, 92))]
    #[nwg_events(OnButtonClick: [GuiApp::on_mod_open_folder])]
    btn_open_folder: nwg::Button,

    #[nwg_control(parent: frame_mods, size: (712, 330), position: (16, 130),
        flags: "VISIBLE|SINGLE_SELECTION|TAB_STOP",
        ex_flags: nwg::ListViewExFlags::FULL_ROW_SELECT)]
    lv_mods: nwg::ListView,

    #[nwg_control(parent: frame_mods, size: (712, 80), position: (16, 468), flags: "VISIBLE|VSCROLL|AUTOVSCROLL", readonly: true)]
    txt_mod_status: nwg::TextBox,

    // ==================== //
    // Page: 设置            //
    // ==================== //
    #[nwg_control(parent: window, position: (200, 0), size: (744, 560), flags: "NONE")]
    frame_settings: nwg::Frame,

    #[nwg_control(parent: frame_settings, text: "设置", size: (300, 28), position: (16, 18))]
    lbl_set_title: nwg::Label,

    #[nwg_control(parent: frame_settings, text: "主目录:", size: (70, 24), position: (16, 62))]
    lbl_dir: nwg::Label,

    #[nwg_control(parent: frame_settings, size: (440, 28), position: (90, 58))]
    txt_dir: nwg::TextInput,

    #[nwg_control(parent: frame_settings, text: "浏览...", size: (90, 30), position: (540, 57))]
    #[nwg_events(OnButtonClick: [GuiApp::on_browse_dir])]
    btn_dir: nwg::Button,

    #[nwg_control(parent: frame_settings, text: "UUID:", size: (70, 24), position: (16, 102))]
    lbl_uuid: nwg::Label,

    #[nwg_control(parent: frame_settings, size: (300, 28), position: (90, 98))]
    txt_uuid: nwg::TextInput,

    #[nwg_control(parent: frame_settings, text: "留空 = 由玩家名自动生成 (离线模式)", size: (330, 24), position: (400, 102))]
    lbl_uuid_hint: nwg::Label,

    #[nwg_control(parent: frame_settings, text: "JVM 参数:", size: (70, 24), position: (16, 142))]
    lbl_jvm: nwg::Label,

    #[nwg_control(parent: frame_settings, size: (440, 28), position: (90, 138))]
    txt_jvm: nwg::TextInput,

    #[nwg_control(parent: frame_settings, text: "使用国内镜像加速 (BMCLAPI)", size: (300, 24), position: (90, 178),
        check_state: nwg::CheckBoxState::Checked)]
    chk_mirror: nwg::CheckBox,

    #[nwg_control(parent: frame_settings, text: "保存设置", size: (120, 32), position: (16, 218))]
    #[nwg_events(OnButtonClick: [GuiApp::on_save_settings])]
    btn_save: nwg::Button,

    #[nwg_control(parent: frame_settings, text: "提示: 启动游戏时会自动保存设置。\n镜像开启后 下载/安装 均走 BMCLAPI, 证书校验仍使用系统证书库。",
        size: (600, 60), position: (150, 218))]
    lbl_set_hint: nwg::Label,

    // ==================== //
    // Page: 日志            //
    // ==================== //
    #[nwg_control(parent: window, position: (200, 0), size: (744, 560), flags: "NONE")]
    frame_log: nwg::Frame,

    #[nwg_control(parent: frame_log, text: "日志", size: (300, 28), position: (16, 18))]
    lbl_log_title: nwg::Label,

    #[nwg_control(parent: frame_log, size: (712, 500), position: (16, 50), flags: "VISIBLE|VSCROLL|AUTOVSCROLL", readonly: true)]
    txt_log: nwg::TextBox,

    // ---- File dialogs ----
    #[nwg_resource(action: nwg::FileDialogAction::OpenDirectory)]
    fd_dir: nwg::FileDialog,

    #[nwg_resource]
    fd_skin: nwg::FileDialog,

    // ---- Cross-thread wake-up (used by background threads) ----
    #[nwg_control]
    #[nwg_events(OnNotice: [GuiApp::on_notice])]
    notice: nwg::Notice,

    // ---- Plain state (passed through untouched) ----
    settings: GuiSettings,
}

/// Events from the Modrinth background thread.
pub enum ModEvent {
    /// Search results: rows of (名称, 简介, 下载量) + (project_id, title) pairs.
    Results(Vec<(String, String, String)>, Vec<(String, String)>),
    /// Version list for the selected project: rows of (版本, 加载器, 适用游戏版本).
    Versions(Vec<(String, String, String)>),
    /// A status message.
    Status(String),
}

static MOD_EVT_QUEUE: Mutex<VecDeque<ModEvent>> = Mutex::new(VecDeque::new());

fn push_mod_event(event: ModEvent) {
    MOD_EVT_QUEUE.lock().unwrap().push_back(event);
    wake_ui();
}

/// Mutable Modrinth page state (event handlers receive &self).
struct ModState {
    /// Search hits: (project_id, title)
    hits: Vec<(String, String)>,
    /// Version list for the selected project.
    versions: Vec<crate::modrinth::Version>,
    /// true = list shows search results, false = shows versions.
    in_search: bool,
}
static MOD_STATE: Mutex<ModState> = Mutex::new(ModState {
    hits: Vec::new(),
    versions: Vec::new(),
    in_search: true,
});

pub fn run(mut settings: GuiSettings) {

    nwg::init().expect("GUI 初始化失败");
    nwg::Font::set_global_family("Microsoft YaHei UI");

    let _ = SAVED_VERSION.set(settings.version.clone());

    // Apply the mirror preference before any network access.
    portablemc::mirror::set_mirror_override(settings.mirror.then_some("bmclapi"));

    if settings.main_dir.is_empty() {
        settings.main_dir = crate::default_main_dir().to_string_lossy().to_string();
    }

    let app = Rc::new(
        GuiApp::build_ui(GuiApp { settings: settings.clone(), ..Default::default() })
            .expect("无法创建主窗口"),
    );

    // Subclass the version dropdown's list window (see subclass_combo_list):
    // the full version list gets a scrollbar and never overflows the screen.
    subclass_combo_list(&app.cmb_ver);

    // Dark, modern theme for the native fallback UI (WM_ERASEBKGND /
    // WM_CTLCOLOR* subclassing — nwg stock controls have no bg color).
    if let Some(hwnd) = app.window.handle.hwnd() {
        crate::native_theme::apply_all(hwnd);
    }

    // Fonts on specific controls.
    app.lbl_logo.set_font(Some(&app.font_logo));
    app.lbl_sub.set_font(Some(&app.font_nav));
    for btn in [&app.btn_nav_home, &app.btn_nav_dl, &app.btn_nav_mods, &app.btn_nav_settings, &app.btn_nav_log] {
        btn.set_font(Some(&app.font_nav));
    }
    for lbl in [&app.lbl_home_title, &app.lbl_dl_title, &app.lbl_mods_title, &app.lbl_set_title, &app.lbl_log_title] {
        lbl.set_font(Some(&app.font_page_title));
    }
    app.btn_launch.set_font(Some(&app.font_launch));

    // ListView headers.
    use nwg::InsertListViewColumn;
    let ver_cols = [("版本", 160), ("类型", 100), ("发布日期", 160)];
    for (i, (text, width)) in ver_cols.iter().enumerate() {
        app.lv_versions.insert_column(InsertListViewColumn {
            index: Some(i as i32), text: Some(text.to_string()), width: Some(*width), ..Default::default()
        });
    }
    let mod_cols = [("名称", 200), ("简介", 400), ("信息", 100)];
    for (i, (text, width)) in mod_cols.iter().enumerate() {
        app.lv_mods.insert_column(InsertListViewColumn {
            index: Some(i as i32), text: Some(text.to_string()), width: Some(*width), ..Default::default()
        });
    }
    app.cmb_filter.set_selection(Some(0));
    app.cmb_loader.set_selection(Some(0));

    // Wake-up sender for background threads.
    let _ = NOTICE.set(app.notice.sender());

    // Route all launcher output into the GUI log queue.
    let sender = app.notice.sender();
    let _ = ui::set_sink(Arc::new(move |line: &str| {
        // Normalize raw chunks (progress bars, streamed game output) into lines.
        let line = line.trim_start_matches('\r').trim_end_matches(['\r', '\n']);
        if !line.is_empty() {
            LOG_QUEUE.lock().unwrap().push_back(line.to_string());
            sender.notice();
        }
    }));

    // Restore last-used values.
    app.txt_dir.set_text(&app.settings.main_dir);
    if !app.settings.username.is_empty() {
        app.txt_user.set_text(&app.settings.username);
    }
    if !app.settings.skin.is_empty() {
        app.txt_skin.set_text(&app.settings.skin);
    }
    if !app.settings.jvm_args.is_empty() {
        app.txt_jvm.set_text(&app.settings.jvm_args);
    }
    if !app.settings.uuid.is_empty() {
        app.txt_uuid.set_text(&app.settings.uuid);
    }
    app.chk_mirror.set_check_state(if app.settings.mirror {
        nwg::CheckBoxState::Checked
    } else {
        nwg::CheckBoxState::Unchecked
    });

    append_log(&app.txt_log, "欢迎使用 EnderMC! 无参数双击运行时显示此界面, 命令行用法见 EnderMC说明.md");

    // Fetch the version list in the background right away.
    fetch_versions();

    nwg::dispatch_thread_events();
}

/// Subclass the version combobox's dropdown list window so its height is
/// clamped to the screen whenever comctl32 v6 auto-sizes it. CBN_DROPDOWN
/// notifications do not reach nwg's event dispatch for controls nested in
/// frames, so hooking the list window directly is the bulletproof approach:
/// the full 900+ item list stays in the combo (scrollbar included) and never
/// overflows the screen.
#[cfg(windows)]
fn subclass_combo_list<D: std::fmt::Display + Default>(combo: &nwg::ComboBox<D>) {
    use winapi::um::commctrl::SetWindowSubclass;
    use winapi::um::winuser::{SendMessageW, COMBOBOXINFO};

    // CB_GETCOMBOBOXINFO (same struct for A/W; ANSI/Unicode identical layout)
    const CB_GETCOMBOBOXINFO: u32 = 0x0164;
    const SUBCLASS_ID: usize = 0x454D_4356; // arbitrary stable id

    let Some(hwnd) = combo.handle.hwnd() else { return };
    unsafe {
        let mut cbi: COMBOBOXINFO = std::mem::zeroed();
        cbi.cbSize = std::mem::size_of::<COMBOBOXINFO>() as u32;
        if SendMessageW(hwnd, CB_GETCOMBOBOXINFO, 0, &mut cbi as *mut _ as isize) == 0
            || cbi.hwndList.is_null()
        {
            return;
        }
        // Pass the combo hwnd as ref data: the dropdown list is an owned
        // POPUP window, so GetParent(hwndList) returns NULL inside the proc.
        SetWindowSubclass(cbi.hwndList, Some(combo_list_proc), SUBCLASS_ID, hwnd as usize);
    }
}

/// WM_WINDOWPOSCHANGING proc for the dropdown list window: clamp the height
/// to the space between the owning combo's bottom edge and the screen bottom.
#[cfg(windows)]
unsafe extern "system" fn combo_list_proc(
    hwnd: winapi::shared::windef::HWND,
    msg: winapi::shared::minwindef::UINT,
    w: winapi::shared::minwindef::WPARAM,
    l: winapi::shared::minwindef::LPARAM,
    _id: usize,
    _data: usize,
) -> winapi::shared::minwindef::LRESULT {
    use winapi::shared::windef::{HWND, RECT};
    use winapi::um::commctrl::DefSubclassProc;
    use winapi::um::winuser::{
        GetSystemMetrics, GetWindowRect, SM_CYSCREEN, SWP_NOSIZE, WINDOWPOS,
        WM_WINDOWPOSCHANGING,
    };

    const MARGIN: i32 = 48; // taskbar breathing room
    const MIN_LIST_H: i32 = 150;

    if msg == WM_WINDOWPOSCHANGING && l != 0 {
        let wp = &mut *(l as *mut WINDOWPOS);
        // The list is an owned popup: its owning combo comes via ref data.
        let owner = _data as HWND;
        if !owner.is_null() {
            let mut cr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(owner, &mut cr) != 0 {
                let available = GetSystemMetrics(SM_CYSCREEN) - cr.bottom - MARGIN;
                if available > MIN_LIST_H && wp.cy > available {
                    wp.cy = available;
                    wp.flags &= !SWP_NOSIZE;
                }
            }
        }
    }
    DefSubclassProc(hwnd, msg, w, l)
}

fn append_log(log_box: &nwg::TextBox, line: &str) {
    let current = log_box.text();
    let mut lines: Vec<String> = current.lines().map(|s| s.to_string()).collect();
    lines.push(line.to_string());
    // Cap the log to the last ~400 lines.
    if lines.len() > 400 {
        let drop = lines.len() - 400;
        lines.drain(..drop);
    }
    log_box.set_text(&lines.join("\r\n"));
}

impl GuiApp {

    // ---------- Navigation ----------

    fn show_page(&self, page: usize) {
        self.frame_home.set_visible(page == 0);
        self.frame_dl.set_visible(page == 1);
        self.frame_mods.set_visible(page == 2);
        self.frame_settings.set_visible(page == 3);
        self.frame_log.set_visible(page == 4);
        let texts = NAV_LABELS.map(|t| t.to_string());
        for (i, btn) in [&self.btn_nav_home, &self.btn_nav_dl, &self.btn_nav_mods, &self.btn_nav_settings, &self.btn_nav_log].iter().enumerate() {
            let label = if i == page { format!("▶ {}", texts[i]) } else { texts[i].clone() };
            btn.set_text(&label);
        }
    }

    fn on_nav_home(&self) { self.show_page(0); }
    fn on_nav_dl(&self) { self.show_page(1); }
    fn on_nav_mods(&self) { self.show_page(2); }
    fn on_nav_settings(&self) { self.show_page(3); }
    fn on_nav_log(&self) { self.show_page(4); }

    // ---------- Notice / events ----------

    fn on_notice(&self) {
        // Drain background events.
        loop {
            let event = EVT_QUEUE.lock().unwrap().pop_front();
            match event {
                Some(GuiEvent::Versions(rows)) => {
                    self.apply_versions(&rows);
                }
                Some(GuiEvent::Finished(msg)) => {
                    append_log(&self.txt_log, &msg);
                    self.sb_status.set_text(0, &msg);
                    self.btn_launch.set_enabled(true);
                    self.btn_launch.set_text("▶  启动游戏");
                    self.btn_install.set_enabled(true);
                    self.btn_search.set_enabled(true);
                    self.btn_download.set_enabled(true);
                    self.t_anim.stop();
                    PROGRESS_POS.store(0, std::sync::atomic::Ordering::Relaxed);
                    self.pb_main.set_pos(0);
                    self.lbl_status.set_text("就绪");
                }
                None => break,
            }
        }
        // Drain Modrinth events.
        loop {
            let event = MOD_EVT_QUEUE.lock().unwrap().pop_front();
            match event {
                Some(ModEvent::Results(rows, hits)) => {
                    let mut state = MOD_STATE.lock().unwrap();
                    state.hits = hits;
                    state.in_search = true;
                    drop(state);
                    self.lv_mods.clear();
                    for row in &rows {
                        self.lv_mods.insert_items_row(None, &[row.0.as_str(), row.1.as_str(), row.2.as_str()]);
                    }
                    self.btn_download.set_enabled(true);
                }
                Some(ModEvent::Versions(rows)) => {
                    let mut state = MOD_STATE.lock().unwrap();
                    state.in_search = false;
                    drop(state);
                    self.lv_mods.clear();
                    for row in &rows {
                        self.lv_mods.insert_items_row(None, &[row.0.as_str(), row.1.as_str(), row.2.as_str()]);
                    }
                    self.btn_download.set_enabled(true);
                }
                Some(ModEvent::Status(msg)) => {
                    append_log(&self.txt_mod_status, &msg);
                }
                None => break,
            }
        }
        // Drain pending log lines.
        loop {
            let line = LOG_QUEUE.lock().unwrap().pop_front();
            match line {
                Some(line) => append_log(&self.txt_log, &line),
                None => break,
            }
        }
    }

    fn on_tick(&self) {
        let pos = PROGRESS_POS.fetch_add(2, std::sync::atomic::Ordering::Relaxed) % 100;
        self.pb_main.set_pos(pos);
    }

    // ---------- Version list ----------

    fn apply_versions(&self, rows: &[VerRow]) {
        if rows.is_empty() {
            append_log(&self.txt_log, "[获取失败] 版本清单为空, 请检查网络后点\"刷新\"");
            return;
        }

        *VERSIONS.lock().unwrap() = rows.to_vec();

        // Home page info labels.
        let latest_release = rows.iter().find(|v| v.channel == "release").map(|v| v.name.clone());
        let latest_snapshot = rows.iter().find(|v| v.channel == "snapshot").map(|v| v.name.clone());
        self.lbl_latest.set_text(&format!(
            "最新正式版: {}\n最新快照: {}",
            latest_release.as_deref().unwrap_or("-"),
            latest_snapshot.as_deref().unwrap_or("-"),
        ));

        // Download page list, honoring the filter.
        self.rebuild_version_list();

        // Home page combo: the FULL version list. The dropdown height is
        // clamped on CBN_DROPDOWN (on_ver_dropdown) so it never overflows
        // the screen; the list gets a scrollbar instead of being truncated.
        let names: Vec<String> = rows.iter().map(|v| v.name.clone()).collect();
        self.cmb_ver.set_collection(names);
        let saved = SAVED_VERSION.get().cloned().unwrap_or_default();
        if !saved.is_empty() {
            self.cmb_ver.set_selection_string(&saved);
        }
        append_log(&self.txt_log, &format!("已获取 {} 个版本", rows.len()));
    }

    fn rebuild_version_list(&self) {
        let versions = VERSIONS.lock().unwrap();
        let filter = self.cmb_filter.selection_string().unwrap_or_default();
        let shown: Vec<&VerRow> = versions.iter()
            .filter(|v| match filter.as_str() {
                "正式版" => v.channel == "release",
                "测试版" => v.channel != "release",
                _ => true,
            })
            .take(200)
            .collect();

        self.lv_versions.clear();
        *SHOWN_NAMES.lock().unwrap() = shown.iter().map(|v| v.name.clone()).collect();
        for v in &shown {
            self.lv_versions.insert_items_row(None, &[v.name.as_str(), v.channel.as_str(), v.date.as_str()]);
        }
    }

    fn on_refresh_versions(&self) {
        fetch_versions();
    }

    // ---------- Launch / install ----------

    fn on_browse_dir(&self) {
        if self.fd_dir.run(Some(&self.window)) {
            if let Ok(path) = self.fd_dir.get_selected_item() {
                self.txt_dir.set_text(&path.to_string_lossy());
            }
        }
    }

    fn on_browse_skin(&self) {
        self.fd_skin.set_default_folder("C:").ok();
        if self.fd_skin.run(Some(&self.window)) {
            if let Ok(path) = self.fd_skin.get_selected_item() {
                self.txt_skin.set_text(&path.to_string_lossy());
            }
        }
    }

    /// Gather common settings from the UI, persist them, and apply the mirror.
    fn collect_settings(&self) -> Result<(PathBuf, GuiSettings), String> {
        let main_dir = self.txt_dir.text().trim().to_string();
        if main_dir.is_empty() {
            return Err("请先在\"设置\"页配置主目录".into());
        }
        let main_dir = PathBuf::from(&main_dir);

        let username = self.txt_user.text().trim().to_string();
        let skin = self.txt_skin.text().trim().to_string();
        let jvm_args = self.txt_jvm.text();
        let uuid_text = self.txt_uuid.text().trim().to_string();
        let mirror = self.chk_mirror.check_state() == nwg::CheckBoxState::Checked;

        if !uuid_text.is_empty() && uuid_text.parse::<uuid::Uuid>().is_err() {
            return Err("自定义 UUID 格式不正确 (示例: 069a79f4-44e9-4726-a5be-fca90e38aaf5)".into());
        }

        portablemc::mirror::set_mirror_override(mirror.then_some("bmclapi"));

        let settings = GuiSettings {
            main_dir: main_dir.to_string_lossy().to_string(),
            version: self.cmb_ver.selection_string().unwrap_or_default(),
            username: username.clone(),
            skin: skin.clone(),
            jvm_args: jvm_args.clone(),
            uuid: uuid_text.clone(),
            mirror,
            active_account: "offline".to_string(),
        };
        let _ = save_settings(&main_dir, &settings);
        Ok((main_dir, settings))
    }

    fn on_launch(&self) {

        let (main_dir, settings) = match self.collect_settings() {
            Ok(v) => v,
            Err(e) => {
                append_log(&self.txt_log, &format!("[错误] {e}"));
                return;
            }
        };

        let version = if settings.version.is_empty() { "release".to_string() } else { settings.version.clone() };

        let params = StartParams {
            main_dir,
            mc_dir: None,
            version,
            username: Some(if settings.username.is_empty() { "Player".into() } else { settings.username }),
            auth_server: None,
            auth_password: None,
            uuid: if settings.uuid.is_empty() { None } else { Some(settings.uuid.parse().unwrap()) },
            active_account: None,
            skin: if settings.skin.is_empty() { None } else { Some(PathBuf::from(&settings.skin)) },
            jvm: None,
            jvm_args: settings.jvm_args.split_whitespace().map(|s| s.to_string()).collect(),
            width: None,
            height: None,
            server: None,
            demo: false,
            dry: false,
            install_only: false,
            quiet: true,
            verbose: 0,
        };

        self.btn_launch.set_enabled(false);
        self.btn_launch.set_text("启动中...");
        self.lbl_status.set_text("正在准备文件与认证, 请稍候...");
        self.sb_status.set_text(0, &format!("正在启动 {}", params.version));
        append_log(&self.txt_log, &format!("开始启动 {}...", params.version));
        self.t_anim.start();

        std::thread::spawn(move || {
            let result = launcher::start_game(params);
            let msg = match result {
                Ok(()) => "启动流程结束".to_string(),
                Err(e) => format!("[错误] {e}"),
            };
            push_event(GuiEvent::Finished(msg));
        });
    }

    fn on_install(&self) {
        let index = match self.lv_versions.selected_item() {
            Some(i) => i,
            None => {
                append_log(&self.txt_log, "[提示] 请先在列表中选中一个版本");
                return;
            }
        };
        let Some(version) = SHOWN_NAMES.lock().unwrap().get(index).cloned() else { return };

        let (main_dir, _) = match self.collect_settings() {
            Ok(v) => v,
            Err(e) => {
                append_log(&self.txt_log, &format!("[错误] {e}"));
                return;
            }
        };

        let params = StartParams {
            main_dir,
            mc_dir: None,
            version: version.clone(),
            username: Some("Player".into()),
            auth_server: None,
            auth_password: None,
            uuid: None,
            active_account: None,
            skin: None,
            jvm: None,
            jvm_args: Vec::new(),
            width: None,
            height: None,
            server: None,
            demo: false,
            dry: false,
            install_only: true,
            quiet: false,
            verbose: 0,
        };

        self.btn_install.set_enabled(false);
        self.sb_status.set_text(0, &format!("正在安装 {version} ..."));
        append_log(&self.txt_log, &format!("开始安装 {version} ..."));
        self.t_anim.start();

        std::thread::spawn(move || {
            let result = launcher::start_game(params);
            let msg = match result {
                Ok(()) => format!("{version} 安装完成, 可回到主页启动"),
                Err(e) => format!("[错误] {e}"),
            };
            push_event(GuiEvent::Finished(msg));
        });
    }

    // ---------- Modrinth page ----------

    fn on_mod_search(&self) {
        let query = self.txt_query.text().trim().to_string();
        if query.is_empty() {
            append_log(&self.txt_mod_status, "[提示] 请输入搜索关键词");
            return;
        }
        let loader = self.loader_filter();
        let ver = self.txt_mcver.text().trim().to_string();
        self.btn_search.set_enabled(false);
        append_log(&self.txt_mod_status, &format!("正在搜索: {query} ..."));

        std::thread::spawn(move || {
            match crate::modrinth::search(&query, loader.as_deref(), if ver.is_empty() { None } else { Some(&ver) }, 20) {
                Ok(hits) => {
                    let rows: Vec<(String, String, String)> = hits.iter()
                        .map(|h| (h.title.clone(), h.description.clone(), format!("↓{}", h.downloads)))
                        .collect();
                    let pairs: Vec<(String, String)> = hits.into_iter()
                        .map(|h| (h.project_id, h.title)).collect();
                    if pairs.is_empty() {
                        push_mod_event(ModEvent::Status("没有找到匹配的 Mod".into()));
                    } else {
                        let count = pairs.len();
                        push_mod_event(ModEvent::Results(rows, pairs));
                        push_mod_event(ModEvent::Status(format!("找到 {count} 个结果, 选中一个后点\"下载选中\"查看版本")));
                    }
                }
                Err(e) => push_mod_event(ModEvent::Status(format!("[错误] {e}"))),
            }
        });
    }

    fn on_mod_download(&self) {
        let Some(index) = self.lv_mods.selected_item() else {
            append_log(&self.txt_mod_status, "[提示] 请先选中一个结果");
            return;
        };

        let in_search = MOD_STATE.lock().unwrap().in_search;
        if in_search {
            // Fetch versions for the selected project.
            let Some((project_id, title)) = MOD_STATE.lock().unwrap().hits.get(index).cloned() else { return };
            let loader = self.loader_filter();
            let ver = self.txt_mcver.text().trim().to_string();
            self.btn_download.set_enabled(false);
            append_log(&self.txt_mod_status, &format!("正在获取 {title} 的版本列表 ..."));

            std::thread::spawn(move || {
                match crate::modrinth::versions(&project_id, loader.as_deref(), if ver.is_empty() { None } else { Some(&ver) }, 30) {
                    Ok(versions) => {
                        let rows: Vec<(String, String, String)> = versions.iter()
                            .map(|v| (
                                v.name.clone(),
                                v.loaders.join("/"),
                                if v.game_versions.len() > 3 {
                                    format!("{} 等 {} 个版本", v.game_versions[..3].join(","), v.game_versions.len())
                                } else {
                                    v.game_versions.join(",")
                                },
                            ))
                            .collect();
                        if versions.is_empty() {
                            push_mod_event(ModEvent::Status("没有匹配的版本, 试试去掉版本/加载器筛选".into()));
                        } else {
                            let count = versions.len();
                            // Stash versions in the shared state for the download step.
                            MOD_STATE.lock().unwrap().versions = versions;
                            push_mod_event(ModEvent::Versions(rows));
                            push_mod_event(ModEvent::Status(format!("找到 {count} 个版本, 选中后点\"下载选中\"开始下载")));
                        }
                    }
                    Err(e) => push_mod_event(ModEvent::Status(format!("[错误] {e}"))),
                }
            });
        } else {
            let Some(version) = MOD_STATE.lock().unwrap().versions.get(index).cloned() else { return };
            let mods_dir = self.current_main_dir().join(".minecraft").join("mods");
            self.btn_download.set_enabled(false);
            append_log(&self.txt_mod_status, &format!("正在下载 {} ...", version.name));

            std::thread::spawn(move || {
                match crate::modrinth::download_version(&version, &mods_dir) {
                    Ok(path) => push_mod_event(ModEvent::Status(format!("下载完成: {}", path.display()))),
                    Err(e) => push_mod_event(ModEvent::Status(format!("[错误] {e}"))),
                }
            });
        }
    }

    fn on_mod_open_folder(&self) {
        let mods_dir = self.current_main_dir().join(".minecraft").join("mods");
        let _ = std::fs::create_dir_all(&mods_dir);
        let path = mods_dir.to_string_lossy().to_string();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("explorer")
                .arg(&path)
                .creation_flags(0x00000008) // DETACHED_PROCESS
                .spawn();
        }
    }

    fn loader_filter(&self) -> Option<String> {
        match self.cmb_loader.selection_string().as_deref() {
            Some("(不限)") | None => None,
            Some(s) => Some(s.to_string()),
        }
    }

    /// The main directory currently typed in the settings page.
    fn current_main_dir(&self) -> PathBuf {
        let text = self.txt_dir.text().trim().to_string();
        if text.is_empty() {
            crate::default_main_dir().to_path_buf()
        } else {
            PathBuf::from(text)
        }
    }

    fn on_save_settings(&self) {
        match self.collect_settings() {
            Ok((dir, _)) => {
                let msg = format!("设置已保存到 {}", dir.join("endermc_gui.json").display());
                append_log(&self.txt_log, &msg);
                self.sb_status.set_text(0, "设置已保存");
            }
            Err(e) => append_log(&self.txt_log, &format!("[错误] {e}")),
        }
    }

    fn on_close(&self) {
        nwg::stop_thread_dispatch();
    }

}

fn fetch_versions() {
    std::thread::spawn(move || {
        let handler = crate::progress::ProgressHandler::new(true);
        let event = match portablemc::moj::Manifest::request(handler) {
            Ok(manifest) => GuiEvent::Versions(
                manifest.iter().map(|v| VerRow {
                    name: v.name().to_string(),
                    channel: match v.channel() {
                        portablemc::base::VersionChannel::Release => "release",
                        portablemc::base::VersionChannel::Snapshot => "snapshot",
                        portablemc::base::VersionChannel::Beta => "old-beta",
                        portablemc::base::VersionChannel::Alpha => "old-alpha",
                        portablemc::base::VersionChannel::Unknown => "unknown",
                    }.to_string(),
                    date: v.release_time().format("%Y-%m-%d").to_string(),
                }).collect()
            ),
            Err(_) => GuiEvent::Versions(Vec::new()),
        };
        push_event(event);
    });
}

/// Settings file inside the main directory.
fn save_settings(main_dir: &std::path::Path, settings: &GuiSettings) -> std::io::Result<()> {
    std::fs::create_dir_all(main_dir)?;
    let path = main_dir.join("endermc_gui.json");
    let json = serde_json::to_vec_pretty(settings)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    std::fs::write(path, json)
}

/// Load settings from the given main directory, if present.
pub fn load_settings(main_dir: &std::path::Path) -> GuiSettings {
    let path = main_dir.join("endermc_gui.json");
    std::fs::read(path).ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}
