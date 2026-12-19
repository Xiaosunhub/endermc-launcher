//! Progress handler that prints installation events and download progress in
//! Chinese. Output goes through the `ui` module (console in CLI mode, log panel
//! in GUI mode).

use portablemc::base;
use portablemc::download;
use portablemc::fabric;
use portablemc::forge;
use portablemc::moj;

use crate::ui;

/// Handler for the base installer events.
pub struct ProgressHandler {
    /// Last printed percentage (rounded to integer), used to avoid flooding.
    last_percent: i64,
    /// Quiet mode (GUI): no progress bars, milestone messages only.
    quiet: bool,
}

impl ProgressHandler {
    pub fn new(quiet: bool) -> Self {
        Self { last_percent: -1, quiet }
    }

    fn print_progress(&mut self, count: u32, total_count: u32, size: u32, total_size: u32) {

        if total_count == 0 || self.quiet {
            return;
        }

        // When the total size is known, use it for the percentage, otherwise use the
        // number of downloaded files.
        let (percent, part, total) = if total_size > 0 {
            (((size as u64 * 100) / total_size as u64) as i64, size, total_size)
        } else {
            (((count as u64 * 100) / total_count as u64) as i64, count, total_count)
        };

        // Only print when the integer percent changes.
        if percent == self.last_percent {
            return;
        }
        self.last_percent = percent;

        let filled = (percent as usize / 20).clamp(0, 20);
        let empty = 20 - filled;
        let size_str = if total_size > 0 {
            format!("{:.1}/{:.1} MiB", part as f64 / 1048576.0, total as f64 / 1048576.0)
        } else {
            format!("{part}/{total} 个文件")
        };
        let line = format!("下载中 [{}{}] {:>3}% ({size_str})", "█".repeat(filled), "░".repeat(empty), percent);

        // In GUI mode emit a structured marker that the WebView sink turns
        // into a real progress bar; in CLI keep the carriage-return line.
        if ui::is_gui() {
            ui::log(&format!("[[PROGRESS]]{}|{}", percent, size_str));
        } else {
            ui::log_raw(&format!("\r{line}"));
        }

        if percent >= 100 {
            ui::log("");
            self.last_percent = -1;
        }

    }

    fn on_base_event(&mut self, event: base::Event) {
        match event {
            base::Event::LoadHierarchy { root_version } =>
                ui::log(format!("正在加载版本层级: {root_version}")),
            base::Event::LoadVersion { version, .. } =>
                ui::log(format!("正在加载版本: {version}")),
            base::Event::LoadClient =>
                ui::log("正在验证游戏主文件..."),
            base::Event::LoadLibraries =>
                ui::log("正在验证依赖库..."),
            base::Event::LoadAssets { id } =>
                ui::log(format!("正在验证资源文件 (资源索引: {id})...")),
            base::Event::LoadJvm { major_version } =>
                ui::log(format!("正在查找 Java {major_version} 运行环境...")),
            base::Event::FoundJvmSystemVersion { file, version, compatible } =>
                ui::log(format!("找到系统 Java: {} (版本 {version}, {})", file.display(),
                    if compatible { "兼容" } else { "不兼容" })),
            base::Event::LoadedJvm { file, version, compatible } => {
                let version = version.unwrap_or("未知版本");
                ui::log(format!("使用 Java: {} ({version}{})", file.display(),
                    if compatible { "" } else { ", 可能不兼容" }));
            }
            base::Event::DownloadProgress { count, total_count, size, total_size } =>
                self.print_progress(count, total_count, size, total_size),
            base::Event::DownloadedResources =>
                ui::log("资源文件下载完成"),
            _ => {}
        }
    }

}

impl base::Handler for ProgressHandler {
    fn on_event(&mut self, event: base::Event) {
        self.on_base_event(event);
    }
}

/// Download handler implementation, used by APIs that take a download handler directly
/// (e.g. `moj::Manifest::request`).
impl download::Handler for ProgressHandler {
    fn on_progress(&mut self, count: u32, total_count: u32, size: u32, total_size: u32) {
        self.print_progress(count, total_count, size, total_size);
    }
}

impl moj::Handler for ProgressHandler {
    fn on_event(&mut self, event: moj::Event) {
        match event {
            moj::Event::FetchVersion { version } =>
                ui::log(format!("正在获取版本元数据: {version}")),
            moj::Event::InvalidatedVersion { version } =>
                ui::log(format!("版本元数据已失效, 重新下载: {version}")),
            moj::Event::Base(event) => self.on_base_event(event),
            _ => {}
        }
    }
}

impl fabric::Handler for ProgressHandler {
    fn on_event(&mut self, event: fabric::Event) {
        match event {
            fabric::Event::Mojang(event) => {
                if let moj::Event::Base(base_event) = event {
                    self.on_base_event(base_event);
                }
            }
            fabric::Event::FetchVersion { game_version, loader_version } =>
                ui::log(format!("正在获取 Fabric 版本: 游戏 {game_version}, 加载器 {loader_version}")),
            fabric::Event::FetchedVersion { game_version, loader_version } =>
                ui::log(format!("Fabric 版本已就绪: 游戏 {game_version}, 加载器 {loader_version}")),
            _ => {}
        }
    }
}

impl forge::Handler for ProgressHandler {
    fn on_event(&mut self, event: forge::Event) {
        match event {
            forge::Event::Mojang(event) => {
                if let moj::Event::Base(base_event) = event {
                    self.on_base_event(base_event);
                }
            }
            forge::Event::Installing { reason, .. } =>
                ui::log(format!("正在安装 Forge/NeoForge 加载器 ({reason:?})...")),
            forge::Event::FetchInstaller { version } =>
                ui::log(format!("正在获取加载器安装包: {version}")),
            forge::Event::InstallingGame =>
                ui::log("正在先安装原版游戏 (加载器安装需要)..."),
            forge::Event::RunInstallerProcessor { name, task } =>
                ui::log(format!("正在运行安装步骤: {name}{}", 
                    task.map(|t| format!(" ({t})")).unwrap_or_default())),
            _ => {}
        }
    }
}
