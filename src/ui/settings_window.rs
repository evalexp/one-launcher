//! 托盘「设置」窗口：可视化修改 `config.toml` 并即时应用。
//!
//! 编辑内容保存在 `SettingsModel` 实体中（草稿），修改只更新草稿；
//! 点击「保存并应用」才写回磁盘并触发主窗口重载。
//! 插件安装/卸载/启用本地插件为即时操作：直接写盘并触发重载，同时同步草稿。

use crate::config::ConfigManager;
use crate::config::model::AppConfig;
use crate::plugin::install::InstalledPlugin;
use crate::plugin::meta::DiskPluginInfo;
use crate::ui::window::PluginWorkerTask;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::setting::{
    NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Axis, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, Keystroke, Render,
    SharedString, Subscription, Window, div, px, rgb,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::{info, warn};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW,
};
use windows::core::{HSTRING, PCWSTR};

const COLOR_BG: u32 = 0x121216;
const COLOR_BORDER: u32 = 0x2A2A33;
const COLOR_TEXT: u32 = 0xE7E7EA;
const COLOR_MUTED: u32 = 0x8B8B95;

/// 后台安装线程回传的结果
pub enum InstallOutcome {
    Success(InstalledPlugin),
    Failed(String),
}

/// 设置窗口的编辑草稿模型（所有插件页闭包共享的状态都放在这里）
pub(crate) struct SettingsModel {
    pub draft: AppConfig,
    /// 最近一次加载/保存的配置，用于判断草稿是否有未保存更改
    pub saved: AppConfig,
    /// 是否正在录制全局热键
    pub recording_hotkey: bool,
    /// 文件夹选择线程回传路径的通道
    pub folder_tx: async_channel::Sender<std::path::PathBuf>,
    /// 插件安装线程回传结果的通道
    pub install_tx: async_channel::Sender<InstallOutcome>,
    /// 插件安装进度回传通道
    pub install_progress_tx: async_channel::Sender<(u32, String)>,
    /// 本地插件文件选择回传通道
    pub install_file_tx: async_channel::Sender<std::path::PathBuf>,
    /// Worker 卸载插件结果回传通道
    pub uninstall_tx: async_channel::Sender<(String, Result<(), String>)>,
    /// 插件 Worker 任务发送端（用于卸载时释放 DLL 句柄）
    pub tx_worker: crossbeam_channel::Sender<PluginWorkerTask>,
    /// 插件基础目录
    pub plugins_base: std::path::PathBuf,
    /// 已启用插件加载后的 (id, name, prefix)
    pub plugin_infos: Vec<(String, String, String)>,
    /// 磁盘扫描到的插件（含禁用/未配置插件）的 metadata 信息
    pub disk_plugins: Vec<DiskPluginInfo>,
    /// 插件操作状态文本（安装中/成功/失败/卸载提示）
    pub install_status: String,
    /// 插件安装进度（百分比 + 阶段描述），None 表示当前未安装
    pub install_progress: Option<(u32, String)>,
}

/// 输入框 keyed state 容器
struct InputHolder {
    input: Entity<InputState>,
}

/// 设置窗口视图
pub struct SettingsView {
    config_mgr: ConfigManager,
    model: Entity<SettingsModel>,
    /// 录制热键时用于接收键盘事件的根视图焦点
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl Drop for SettingsView {
    fn drop(&mut self) {
        // 若关闭窗口时仍在录制热键，恢复全局热键注册
        crate::ui::window::resume_global_hotkey();
    }
}

impl SettingsView {
    pub(crate) fn new(
        _window: &mut Window,
        cx: &mut Context<Self>,
        config_mgr: ConfigManager,
        plugin_infos: Vec<(String, String, String)>,
        tx_worker: crossbeam_channel::Sender<PluginWorkerTask>,
    ) -> Self {
        let initial = config_mgr.get();
        let focus_handle = cx.focus_handle();
        let plugins_base = config_mgr.plugins_base_dir();
        let disk_plugins = crate::plugin::meta::scan_plugin_dirs(&plugins_base);

        let (folder_tx, folder_rx) = async_channel::unbounded::<std::path::PathBuf>();
        let (install_tx, install_rx) = async_channel::unbounded::<InstallOutcome>();
        let (install_progress_tx, install_progress_rx) =
            async_channel::unbounded::<(u32, String)>();
        let (install_file_tx, install_file_rx) = async_channel::unbounded::<std::path::PathBuf>();
        let (uninstall_tx, uninstall_rx) =
            async_channel::unbounded::<(String, Result<(), String>)>();

        let model = cx.new(|_| SettingsModel {
            draft: initial.clone(),
            saved: initial.clone(),
            recording_hotkey: false,
            folder_tx,
            install_tx,
            install_progress_tx,
            install_file_tx,
            uninstall_tx,
            tx_worker,
            plugins_base,
            plugin_infos,
            disk_plugins,
            install_status: String::new(),
            install_progress: None,
        });
        let subscription = cx.observe(&model, |_, _, cx| cx.notify());

        // 文件夹选择结果
        let model_for_folder = model.clone();
        cx.spawn(async move |_weak, cx| {
            while let Ok(path) = folder_rx.recv().await {
                cx.update(|cx| {
                    model_for_folder.update(cx, |m, cx| {
                        if !m.draft.apps.extra_directories.contains(&path) {
                            m.draft.apps.extra_directories.push(path.clone());
                        }
                        cx.notify();
                    });
                });
            }
        })
        .detach();

        // 插件安装结果：下载线程只落盘，配置写入与草稿同步在 UI 线程完成
        cx.spawn(async move |weak, cx| {
            while let Ok(outcome) = install_rx.recv().await {
                let _ = weak.update(cx, |view, cx| view.handle_install_outcome(outcome, cx));
            }
        })
        .detach();

        // 插件安装进度：更新设置页内嵌进度条
        let model_for_progress = model.clone();
        cx.spawn(async move |_weak, cx| {
            while let Ok((pct, msg)) = install_progress_rx.recv().await {
                cx.update(|cx| {
                    model_for_progress.update(cx, |m, cx| {
                        m.install_progress = Some((pct, msg));
                        cx.notify();
                    });
                });
            }
        })
        .detach();

        // 本地插件文件选择：选中后自动开始本地安装
        let model_for_local = model.clone();
        cx.spawn(async move |_weak, cx| {
            while let Ok(path) = install_file_rx.recv().await {
                cx.update(|cx| {
                    start_plugin_install(&model_for_local, path.to_string_lossy().to_string(), cx);
                });
            }
        })
        .detach();

        // 插件卸载结果：Worker 已释放 DLL 句柄，这里移除配置并删除目录
        cx.spawn(async move |weak, cx| {
            while let Ok((plugin_id, result)) = uninstall_rx.recv().await {
                let _ = weak.update(cx, |view, cx| {
                    view.handle_unload_result(plugin_id, result, cx)
                });
            }
        })
        .detach();

        Self {
            config_mgr,
            model,
            focus_handle,
            _subscription: subscription,
        }
    }

    /// 注册关闭拦截：有未保存修改时弹窗确认是否放弃并退出
    pub fn install_close_guard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entity = cx.entity();
        window.on_window_should_close(cx, move |window, cx| {
            entity.update(cx, |view, cx| view.confirm_close(window, cx))
        });
    }

    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dirty = {
            let m = self.model.read(cx);
            m.draft != m.saved
        };
        if !dirty {
            return true;
        }

        let text = HSTRING::from("有未保存的更改，确定放弃并退出设置吗？");
        let title = HSTRING::from("OneLauncher 设置");
        let result = unsafe {
            MessageBoxW(
                window_hwnd(window),
                PCWSTR(text.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONWARNING,
            )
        };
        result == IDYES
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.model.read(cx).draft.clone();
        if crate::hotkey::parse_hotkey(&draft.general.hotkey).is_none() {
            show_message(
                window,
                &format!(
                    "无效的热键格式：{}（示例：Alt+Space、Ctrl+Space）",
                    draft.general.hotkey
                ),
                MB_ICONWARNING,
            );
            return;
        }

        match self.config_mgr.save(&draft) {
            Ok(()) => {
                self.model.update(cx, |m, cx| {
                    m.saved = draft;
                    cx.notify();
                });
                crate::ui::window::request_config_reload();
                info!("设置已保存并应用");
                cx.notify();
            }
            Err(err) => {
                warn!("保存设置失败: {}", err);
                show_message(window, &format!("保存设置失败：{}", err), MB_ICONERROR);
            }
        }
    }

    fn reset_to_defaults(&mut self, cx: &mut Context<Self>) {
        // 保留插件配置，只把其余字段恢复为默认值
        let plugins = self.model.read(cx).draft.plugins.clone();
        self.model.update(cx, |m, cx| {
            let mut defaults = AppConfig::default();
            defaults.plugins = plugins;
            m.draft = defaults;
            m.recording_hotkey = false;
            cx.notify();
        });
        crate::ui::window::resume_global_hotkey();
        cx.notify();
    }

    /// 录制全局热键：捕获下一次按键组合写入草稿，Esc 取消
    fn on_hotkey_capture(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let recording = self.model.read(cx).recording_hotkey;
        if !recording {
            return;
        }
        cx.stop_propagation();

        let key_lower = event.keystroke.key.to_lowercase();
        if key_lower == "escape" {
            self.model.update(cx, |m, cx| {
                m.recording_hotkey = false;
                cx.notify();
            });
            crate::ui::window::resume_global_hotkey();
            return;
        }
        if is_modifier_key(&key_lower) {
            return;
        }

        if let Some(hotkey) = keystroke_to_hotkey(&event.keystroke) {
            self.model.update(cx, |m, cx| {
                m.draft.general.hotkey = hotkey;
                m.recording_hotkey = false;
                cx.notify();
            });
            crate::ui::window::resume_global_hotkey();
        }
    }

    /// 安装线程完成：写配置、重载并同步草稿
    fn handle_install_outcome(&mut self, outcome: InstallOutcome, cx: &mut Context<Self>) {
        match outcome {
            InstallOutcome::Success(installed) => {
                match self.config_mgr.add_plugin(
                    &installed.id,
                    &installed.name,
                    &installed.prefix,
                    &installed.rel_path,
                ) {
                    Ok(()) => {
                        let reloaded = self.config_mgr.reload().ok();
                        self.model.update(cx, |m, cx| {
                            if let Some(cfg) = reloaded {
                                if let Some(plugin_cfg) = cfg.plugins.get(&installed.id) {
                                    m.draft
                                        .plugins
                                        .insert(installed.id.clone(), plugin_cfg.clone());
                                }
                                m.saved = cfg;
                            }
                            m.disk_plugins.retain(|d| d.id != installed.id);
                            if !m.plugin_infos.iter().any(|(id, _, _)| id == &installed.id) {
                                m.plugin_infos.push((
                                    installed.id.clone(),
                                    installed.name.clone(),
                                    installed.prefix.clone(),
                                ));
                            }
                            m.install_status =
                                format!("安装成功：{} ({})", installed.name, installed.id);
                            m.install_progress = None;
                            cx.notify();
                        });
                        crate::ui::window::request_config_reload();
                    }
                    Err(err) => {
                        self.model.update(cx, |m, cx| {
                            m.install_status = format!("安装失败：{}", err);
                            m.install_progress = None;
                            cx.notify();
                        });
                    }
                }
            }
            InstallOutcome::Failed(err) => {
                self.model.update(cx, |m, cx| {
                    m.install_status = format!("安装失败：{}", err);
                    m.install_progress = None;
                    cx.notify();
                });
            }
        }
    }

    /// 卸载流程：Worker 释放 DLL 句柄后移除配置、删除目录并刷新草稿
    fn handle_unload_result(
        &mut self,
        plugin_id: String,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = &result {
            info!("Worker 卸载插件 [{}] 返回: {}", plugin_id, err);
        }
        if let Err(err) = self.config_mgr.remove_plugin(&plugin_id) {
            self.model.update(cx, |m, cx| {
                m.install_status = format!("卸载失败：{}", err);
                cx.notify();
            });
            return;
        }

        let reloaded = self.config_mgr.reload().ok();
        let dir = {
            let m = self.model.read(cx);
            m.draft
                .plugins
                .get(&plugin_id)
                .map(|cfg| crate::plugin::resolve_plugin_dir(&cfg.get_path(&plugin_id)))
                .unwrap_or_else(|| m.plugins_base.join(&plugin_id))
        };

        self.model.update(cx, |m, cx| {
            m.draft.plugins.remove(&plugin_id);
            if let Some(cfg) = reloaded {
                m.saved = cfg;
            }
            m.disk_plugins.retain(|d| d.id != plugin_id);
            m.plugin_infos.retain(|(id, _, _)| id != &plugin_id);
            m.install_status = format!("已卸载：{}", plugin_id);
            cx.notify();
        });
        crate::ui::window::request_config_reload();
        delete_plugin_dir(dir);
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draft = self.model.read(cx).draft.clone();
        let pages = build_pages(
            &self.model,
            &draft,
            self.focus_handle.clone(),
            &self.config_mgr,
            cx,
        );
        let entity = cx.entity();

        v_flex()
            .size_full()
            .bg(rgb(COLOR_BG))
            .text_color(rgb(COLOR_TEXT))
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_hotkey_capture))
            .child(
                h_flex()
                    .h(px(48.0))
                    .flex_shrink_0()
                    .px(px(16.0))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(COLOR_BORDER))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("OneLauncher 设置"),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                Button::new("settings-reset")
                                    .label("恢复默认")
                                    .on_click({
                                        let entity = entity.clone();
                                        move |_, _window, cx| {
                                            entity.update(cx, |view, cx| view.reset_to_defaults(cx));
                                        }
                                    }),
                            )
                            .child(
                                Button::new("settings-save")
                                    .label("保存并应用")
                                    .primary()
                                    .on_click({
                                        let entity = entity.clone();
                                        move |_, window, cx| {
                                            entity.update(cx, |view, cx| view.save(window, cx));
                                        }
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Settings::new("launcher-settings").pages(pages)),
            )
    }
}

fn build_pages(
    model: &Entity<SettingsModel>,
    draft: &AppConfig,
    focus_handle: FocusHandle,
    config_mgr: &ConfigManager,
    cx: &App,
) -> Vec<SettingPage> {
    let mut pages = vec![
        SettingPage::new("通用").groups([
            SettingGroup::new().title("启动与窗口").items([
                hotkey_item(model, focus_handle),
                number_item(
                    "默认结果数",
                    "启动器默认可见的搜索结果条数（超出可滚动查看）",
                    model,
                    NumberFieldOptions {
                        min: 1.0,
                        max: 50.0,
                        step: 1.0,
                    },
                    |c| c.general.max_results as f64,
                    |c, v| c.general.max_results = v.round().max(1.0) as usize,
                ),
                number_item(
                    "插件防抖 (ms)",
                    "插件检索的输入防抖间隔（毫秒）",
                    model,
                    NumberFieldOptions {
                        min: 0.0,
                        max: 5000.0,
                        step: 10.0,
                    },
                    |c| c.general.plugin_debounce_ms as f64,
                    |c, v| c.general.plugin_debounce_ms = v.round().max(0.0) as u32,
                ),
            ]),
            SettingGroup::new().title("行为").items([
                bool_item(
                    "失焦自动隐藏",
                    "窗口失去焦点时自动隐藏",
                    model,
                    |c| c.general.hide_on_blur,
                    |c, v| c.general.hide_on_blur = v,
                ),
                bool_item(
                    "唤出时清空输入",
                    "唤出窗口时清空上一次的输入内容",
                    model,
                    |c| c.general.clear_on_show,
                    |c, v| c.general.clear_on_show = v,
                ),
                bool_item(
                    "开机自启动",
                    "写入当前用户 Run 注册表项，可在任务管理器启动中查看",
                    model,
                    |c| c.general.auto_start,
                    |c, v| c.general.auto_start = v,
                ),
                bool_item(
                    "记住窗口位置",
                    "唤出时沿用上次拖动后的位置（false 则始终居中）",
                    model,
                    |c| c.general.remember_position,
                    |c, v| c.general.remember_position = v,
                ),
            ]),
        ]),
        SettingPage::new("外观").group(SettingGroup::new().title("窗口").items([number_item(
            "窗口宽度",
            "启动器窗口宽度（像素，最小 500）",
            model,
            NumberFieldOptions {
                min: 500.0,
                max: 2400.0,
                step: 10.0,
            },
            |c| c.appearance.width as f64,
            |c, v| c.appearance.width = v.round().max(500.0) as u32,
        )])),
        SettingPage::new("应用索引").group(SettingGroup::new().title("扫描").items([
            bool_item(
                "扫描 UWP 应用",
                "扫描 Windows 商店与系统内置应用",
                model,
                |c| c.apps.scan_uwp,
                |c, v| c.apps.scan_uwp = v,
            ),
            string_item(
                "扫描后缀",
                "以逗号分隔，例如 lnk, exe, url",
                model,
                get_extensions,
                set_extensions,
            ),
            extra_dirs_item(model),
            exclude_patterns_item(model),
        ])),
        SettingPage::new("日志").group(SettingGroup::new().title("输出").items([
            dropdown_item(
                "日志级别",
                "日志过滤级别",
                vec![
                    ("trace".into(), "trace".into()),
                    ("debug".into(), "debug".into()),
                    ("info".into(), "info".into()),
                    ("warn".into(), "warn".into()),
                    ("error".into(), "error".into()),
                    ("silent".into(), "silent（静默）".into()),
                ],
                model,
                |c| c.log.level.clone(),
                |c, v| c.log.level = v,
            ),
            string_item(
                "日志目标",
                "std 表示终端；fs:<path> 表示文件，例如 fs:logs/one-launcher.log",
                model,
                |c| c.log.path.clone(),
                |c, v| c.log.path = v,
            )
            .layout(Axis::Vertical),
        ])),
        SettingPage::new("网络").group(SettingGroup::new().title("代理").items([
            dropdown_item(
                "代理模式",
                "自动：代理地址非空时启用；启用/禁用：强制开关",
                vec![
                    ("auto".into(), "自动".into()),
                    ("true".into(), "启用".into()),
                    ("false".into(), "禁用".into()),
                ],
                model,
                get_network_enabled,
                set_network_enabled,
            ),
            string_item(
                "代理地址",
                "支持 http://、https://、socks5:// 协议，留空直连",
                model,
                |c| c.network.proxy.clone(),
                |c, v| c.network.proxy = v,
            ),
        ])),
    ];

    // 插件页：安装区域 + 已配置插件分块 + 本地未配置插件分块
    let mut plugin_groups = vec![install_plugin_group(model)];
    plugin_groups.extend(build_plugin_groups(model, draft, cx));
    plugin_groups.extend(build_unconfigured_plugin_groups(
        model, draft, config_mgr, cx,
    ));
    pages.push(SettingPage::new("插件").groups(plugin_groups));

    pages
}

/// 已配置插件：每个插件一个分块（按插件名），含启用/前缀/名称/卸载
fn build_plugin_groups(
    model: &Entity<SettingsModel>,
    draft: &AppConfig,
    cx: &App,
) -> Vec<SettingGroup> {
    let (plugin_infos, disk_plugins) = {
        let m = model.read(cx);
        (m.plugin_infos.clone(), m.disk_plugins.clone())
    };

    let mut ids: Vec<&String> = draft.plugins.keys().collect();
    ids.sort();

    let mut groups = Vec::new();
    for id in ids {
        let cfg = &draft.plugins[id];
        let info = plugin_infos.iter().find(|(pid, _, _)| pid == id);
        let disk = disk_plugins.iter().find(|d| &d.id == id);
        let info_name = info.map(|(_, name, _)| name.clone()).unwrap_or_default();
        let info_prefix = info.map(|(_, _, prefix)| prefix.clone()).unwrap_or_default();
        let disk_name = disk.map(|d| d.name.clone()).unwrap_or_default();
        let disk_prefix = disk.map(|d| d.prefix.clone()).unwrap_or_default();

        // 显示值优先级：显式 config > 已加载结果 > 磁盘 metadata > id / 空
        let display_name = if !cfg.name.is_empty() {
            cfg.name.clone()
        } else if !info_name.is_empty() {
            info_name.clone()
        } else if !disk_name.is_empty() {
            disk_name.clone()
        } else {
            id.clone()
        };
        let fallback_prefix = if !info_prefix.is_empty() {
            info_prefix.clone()
        } else {
            disk_prefix.clone()
        };
        let fallback_name = if !info_name.is_empty() {
            info_name.clone()
        } else {
            disk_name.clone()
        };

        let mut items = Vec::new();

        // 启用开关
        {
            let pid_get = id.clone();
            let pid_set = id.clone();
            let m_get = model.clone();
            let m_set = model.clone();
            items.push(
                SettingItem::new(
                    "启用",
                    SettingField::switch(
                        move |cx: &App| {
                            m_get
                                .read(cx)
                                .draft
                                .plugins
                                .get(&pid_get)
                                .map(|p| p.enabled)
                                .unwrap_or(false)
                        },
                        move |val: bool, cx: &mut App| {
                            let pid = pid_set.clone();
                            m_set.update(cx, |m, cx| {
                                if let Some(p) = m.draft.plugins.get_mut(&pid) {
                                    p.enabled = val;
                                }
                                cx.notify();
                            });
                        },
                    ),
                )
                .description("是否在启动器中加载该插件"),
            );
        }

        // 触发前缀
        {
            let pid_get = id.clone();
            let pid_set = id.clone();
            let m_get = model.clone();
            let m_set = model.clone();
            let fallback = fallback_prefix.clone();
            items.push(
                SettingItem::new(
                    "触发前缀",
                    SettingField::input(
                        move |cx: &App| {
                            let draft_prefix = m_get
                                .read(cx)
                                .draft
                                .plugins
                                .get(&pid_get)
                                .map(|p| p.prefix.clone())
                                .unwrap_or_default();
                            if draft_prefix.is_empty() {
                                SharedString::from(fallback.clone())
                            } else {
                                SharedString::from(draft_prefix)
                            }
                        },
                        move |val: SharedString, cx: &mut App| {
                            let pid = pid_set.clone();
                            m_set.update(cx, |m, cx| {
                                if let Some(p) = m.draft.plugins.get_mut(&pid) {
                                    p.prefix = val.to_string();
                                }
                                cx.notify();
                            });
                        },
                    ),
                )
                .description("输入该前缀即可路由到插件（留空使用插件默认前缀）"),
            );
        }

        // 显示名称
        {
            let pid_get = id.clone();
            let pid_set = id.clone();
            let m_get = model.clone();
            let m_set = model.clone();
            let fallback = fallback_name.clone();
            items.push(
                SettingItem::new(
                    "显示名称",
                    SettingField::input(
                        move |cx: &App| {
                            let draft_name = m_get
                                .read(cx)
                                .draft
                                .plugins
                                .get(&pid_get)
                                .map(|p| p.name.clone())
                                .unwrap_or_default();
                            if draft_name.is_empty() {
                                SharedString::from(fallback.clone())
                            } else {
                                SharedString::from(draft_name)
                            }
                        },
                        move |val: SharedString, cx: &mut App| {
                            let pid = pid_set.clone();
                            m_set.update(cx, |m, cx| {
                                if let Some(p) = m.draft.plugins.get_mut(&pid) {
                                    p.name = val.to_string();
                                }
                                cx.notify();
                            });
                        },
                    ),
                )
                .description("在结果列表中显示的名称（留空使用插件默认名称）"),
            );
        }

        // 卸载按钮
        {
            let m_uninstall = model.clone();
            let pid = id.clone();
            let uninstall_name = display_name.clone();
            items.push(
                SettingItem::render(move |_options, _window, _cx| {
                    let m = m_uninstall.clone();
                    let pid = pid.clone();
                    let name = uninstall_name.clone();
                    Button::new(SharedString::from(format!("uninstall-plugin-{}", pid)))
                        .label("卸载插件")
                        .danger()
                        .on_click(move |_, window, cx| {
                            if !confirm_uninstall(window, &name) {
                                return;
                            }
                            let (tx_worker, uninstall_tx) = {
                                let mm = m.read(cx);
                                (mm.tx_worker.clone(), mm.uninstall_tx.clone())
                            };
                            m.update(cx, |mm, cx| {
                                mm.install_status = format!("正在卸载：{}", name);
                                cx.notify();
                            });
                            let reply = uninstall_tx.clone();
                            if tx_worker
                                .send(PluginWorkerTask::UnloadPlugin {
                                    plugin_id: pid.clone(),
                                    reply,
                                })
                                .is_err()
                            {
                                let _ = uninstall_tx.send_blocking((
                                    pid.clone(),
                                    Err("插件 Worker 不可用".to_string()),
                                ));
                            }
                        })
                })
                .keywords(["卸载", "uninstall"]),
            );
        }

        groups.push(
            SettingGroup::new()
                .title(display_name)
                .description(format!("插件 ID：{}", id))
                .items(items),
        );
    }
    groups
}

/// 本地未配置插件：磁盘存在但 config 中没有对应配置段
fn build_unconfigured_plugin_groups(
    model: &Entity<SettingsModel>,
    draft: &AppConfig,
    config_mgr: &ConfigManager,
    cx: &App,
) -> Vec<SettingGroup> {
    let disk_plugins = model.read(cx).disk_plugins.clone();
    let mut groups = Vec::new();
    for disk in disk_plugins {
        if draft.plugins.contains_key(&disk.id) {
            continue;
        }
        let title = if disk.name.is_empty() {
            disk.id.clone()
        } else {
            disk.name.clone()
        };
        let mut items = Vec::new();
        if disk.valid {
            let cfg_mgr = config_mgr.clone();
            let m_enable = model.clone();
            let pid = disk.id.clone();
            let name = disk.name.clone();
            let prefix = disk.prefix.clone();
            items.push(
                SettingItem::render(move |_options, _window, _cx| {
                    let cfg_mgr = cfg_mgr.clone();
                    let m = m_enable.clone();
                    let pid = pid.clone();
                    let name = name.clone();
                    let prefix = prefix.clone();
                    Button::new(SharedString::from(format!("enable-plugin-{}", pid)))
                        .label("添加配置并启用")
                        .on_click(move |_, _window, cx| {
                            let rel_path = format!("plugins/{}", pid);
                            match cfg_mgr.add_plugin(&pid, &name, &prefix, &rel_path) {
                                Ok(()) => {
                                    let reloaded = cfg_mgr.reload().ok();
                                    m.update(cx, |mm, cx| {
                                        if let Some(cfg) = reloaded {
                                            if let Some(plugin_cfg) = cfg.plugins.get(&pid) {
                                                mm.draft
                                                    .plugins
                                                    .insert(pid.clone(), plugin_cfg.clone());
                                            }
                                            mm.saved = cfg;
                                        }
                                        mm.disk_plugins.retain(|d| d.id != pid);
                                        cx.notify();
                                    });
                                    crate::ui::window::request_config_reload();
                                }
                                Err(err) => {
                                    m.update(cx, |mm, cx| {
                                        mm.install_status = format!("启用插件失败：{}", err);
                                        cx.notify();
                                    });
                                }
                            }
                        })
                })
                .keywords(["启用插件", "本地插件"]),
            );
        } else {
            let err = disk
                .error
                .clone()
                .unwrap_or_else(|| "缺少有效的 metadata 导出".to_string());
            items.push(SettingItem::render(move |_options, _window, _cx| {
                div()
                    .text_sm()
                    .text_color(rgb(COLOR_MUTED))
                    .child(format!("无法加载：{}", err))
            }));
        }
        groups.push(
            SettingGroup::new()
                .title(title)
                .description(format!("本地插件（{}），尚未写入配置", disk.id))
                .items(items),
        );
    }
    groups
}

/// 安装插件区域：云端安装、本地文件安装与共享进度显示
fn install_plugin_group(model: &Entity<SettingsModel>) -> SettingGroup {
    SettingGroup::new().title("安装插件").items([
        install_from_url_item(model),
        install_from_local_item(model),
        install_progress_item(model),
    ])
}

/// 启动一次安装（云端地址或本地 index.js 路径），进度与结果经 channel 回传 UI 线程
fn start_plugin_install(model: &Entity<SettingsModel>, address: String, cx: &mut App) {
    let address = address.trim().to_string();
    if address.is_empty() {
        return;
    }
    let (tx, base, progress_tx) = {
        let m = model.read(cx);
        if m.install_progress.is_some() {
            return;
        }
        (
            m.install_tx.clone(),
            m.plugins_base.clone(),
            m.install_progress_tx.clone(),
        )
    };
    model.update(cx, |m, cx| {
        m.install_status = format!("正在安装：{}", address);
        m.install_progress = Some((0, "准备安装...".to_string()));
        cx.notify();
    });
    std::thread::Builder::new()
        .name("OneLauncher-PluginInstall".to_string())
        .spawn(move || {
            let outcome = match crate::plugin::install::install_plugin_with_progress(
                &address,
                &base,
                move |pct, msg| {
                    let _ = progress_tx.send_blocking((pct, msg.to_string()));
                },
            ) {
                Ok(installed) => InstallOutcome::Success(installed),
                Err(err) => InstallOutcome::Failed(err),
            };
            let _ = tx.send_blocking(outcome);
        })
        .ok();
}

/// 从云端安装：输入地址 + 安装按钮
fn install_from_url_item(model: &Entity<SettingsModel>) -> SettingItem {
    let m_render = model.clone();
    SettingItem::new(
        "从云端安装",
        SettingField::render(move |_options, window, cx| {
            let installing = m_render.read(cx).install_progress.is_some();
            let state = window.use_keyed_state("install-plugin-input", cx, |window, cx| {
                InputHolder {
                    input: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("输入插件 index.js 地址（GitHub / Gitee / GitLab / 直链）")
                    }),
                }
            });
            let input = state.read(cx).input.clone();
            let input_for_click = input.clone();
            let m_click = m_render.clone();
            h_flex()
                .w_full()
                .gap(px(8.0))
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&input)))
                .child(
                    Button::new("install-plugin")
                        .label(if installing { "安装中..." } else { "安装" })
                        .primary()
                        .on_click(move |_, window, cx| {
                            if m_click.read(cx).install_progress.is_some() {
                                return;
                            }
                            let address =
                                input_for_click.read(cx).value().trim().to_string();
                            if address.is_empty() {
                                m_click.update(cx, |m, cx| {
                                    m.install_status = "请输入插件地址".to_string();
                                    cx.notify();
                                });
                                return;
                            }
                            input_for_click.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                            });
                            start_plugin_install(&m_click, address, cx);
                        }),
                )
        }),
    )
    .description("输入 GitHub / Gitee / GitLab / 直链 index.js 地址；安装完成后自动写入配置并加载")
    .layout(Axis::Vertical)
}

/// 从本地文件安装：选择本地 index.js 后直接安装
fn install_from_local_item(model: &Entity<SettingsModel>) -> SettingItem {
    let m_render = model.clone();
    SettingItem::new(
        "从本地文件安装",
        SettingField::render(move |_options, _window, cx| {
            let installing = m_render.read(cx).install_progress.is_some();
            let m_click = m_render.clone();
            Button::new("install-plugin-local")
                .label(if installing {
                    "安装中..."
                } else {
                    "选择本地文件并安装"
                })
                .on_click(move |_, window, cx| {
                    if m_click.read(cx).install_progress.is_some() {
                        return;
                    }
                    // 模态文件对话框不能阻塞 GPUI 消息循环，放到独立线程执行
                    let hwnd_val = window_hwnd(window).0 as isize;
                    let tx = m_click.read(cx).install_file_tx.clone();
                    std::thread::Builder::new()
                        .name("OneLauncher-PluginFilePicker".to_string())
                        .spawn(move || {
                            if let Some(path) = pick_file_blocking(HWND(hwnd_val as *mut _)) {
                                let _ = tx.send_blocking(path);
                            }
                        })
                        .ok();
                })
        }),
    )
    .description("选择本地 index.js 文件，脚本与同目录依赖资源会复制到插件目录并写入配置")
    .layout(Axis::Vertical)
}

/// 共享进度/状态显示（云端安装与本地安装共用）
fn install_progress_item(model: &Entity<SettingsModel>) -> SettingItem {
    let m_render = model.clone();
    SettingItem::render(move |_options, _window, cx| {
        let (status, progress) = {
            let m = m_render.read(cx);
            (m.install_status.clone(), m.install_progress.clone())
        };
        if let Some((pct, msg)) = progress {
            v_flex()
                .w_full()
                .gap(px(4.0))
                .child(Progress::new("install-progress").value(pct as f32).w_full())
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(COLOR_MUTED))
                        .child(format!("{}% · {}", pct, msg)),
                )
                .into_any_element()
        } else if !status.is_empty() {
            div()
                .text_sm()
                .text_color(rgb(COLOR_MUTED))
                .child(status)
                .into_any_element()
        } else {
            div().into_any_element()
        }
    })
    .keywords(["安装进度", "progress"])
}

// ============================================================================
// 字段构造辅助函数
// ============================================================================

fn bool_item(
    title: &'static str,
    description: &'static str,
    model: &Entity<SettingsModel>,
    get: fn(&AppConfig) -> bool,
    set: fn(&mut AppConfig, bool),
) -> SettingItem {
    let m_get = model.clone();
    let m_set = model.clone();
    SettingItem::new(
        title,
        SettingField::switch(
            move |cx: &App| get(&m_get.read(cx).draft),
            move |val: bool, cx: &mut App| {
                m_set.update(cx, |m, cx| {
                    set(&mut m.draft, val);
                    cx.notify();
                });
            },
        ),
    )
    .description(description)
}

fn string_item(
    title: &'static str,
    description: &'static str,
    model: &Entity<SettingsModel>,
    get: fn(&AppConfig) -> String,
    set: fn(&mut AppConfig, String),
) -> SettingItem {
    let m_get = model.clone();
    let m_set = model.clone();
    SettingItem::new(
        title,
        SettingField::input(
            move |cx: &App| SharedString::from(get(&m_get.read(cx).draft)),
            move |val: SharedString, cx: &mut App| {
                m_set.update(cx, |m, cx| {
                    set(&mut m.draft, val.to_string());
                    cx.notify();
                });
            },
        ),
    )
    .description(description)
}

fn number_item(
    title: &'static str,
    description: &'static str,
    model: &Entity<SettingsModel>,
    options: NumberFieldOptions,
    get: fn(&AppConfig) -> f64,
    set: fn(&mut AppConfig, f64),
) -> SettingItem {
    let m_get = model.clone();
    let m_set = model.clone();
    SettingItem::new(
        title,
        SettingField::number_input(
            options,
            move |cx: &App| get(&m_get.read(cx).draft),
            move |val: f64, cx: &mut App| {
                m_set.update(cx, |m, cx| {
                    set(&mut m.draft, val);
                    cx.notify();
                });
            },
        ),
    )
    .description(description)
}

fn dropdown_item(
    title: &'static str,
    description: &'static str,
    options: Vec<(SharedString, SharedString)>,
    model: &Entity<SettingsModel>,
    get: fn(&AppConfig) -> String,
    set: fn(&mut AppConfig, String),
) -> SettingItem {
    let m_get = model.clone();
    let m_set = model.clone();
    SettingItem::new(
        title,
        SettingField::dropdown(
            options,
            move |cx: &App| SharedString::from(get(&m_get.read(cx).draft)),
            move |val: SharedString, cx: &mut App| {
                m_set.update(cx, |m, cx| {
                    set(&mut m.draft, val.to_string());
                    cx.notify();
                });
            },
        ),
    )
    .description(description)
}

/// 全局热键录制控件：点击后按下组合键直接录入
fn hotkey_item(model: &Entity<SettingsModel>, focus_handle: FocusHandle) -> SettingItem {
    let m_render = model.clone();
    SettingItem::new(
        "全局热键",
        SettingField::render(move |_options, _window, cx| {
            let (hotkey, recording) = {
                let m = m_render.read(cx);
                (m.draft.general.hotkey.clone(), m.recording_hotkey)
            };
            let label = if recording {
                "请按下新的快捷键…（Esc 取消）".to_string()
            } else {
                hotkey
            };
            let m_click = m_render.clone();
            let fh = focus_handle.clone();
            Button::new("hotkey-record")
                .label(label)
                .on_click(move |_, window, cx| {
                    // 将焦点置于根视图，确保 capture_key_down 能收到按键
                    fh.focus(window, cx);
                    let recording = m_click.read(cx).recording_hotkey;
                    if recording {
                        m_click.update(cx, |m, cx| {
                            m.recording_hotkey = false;
                            cx.notify();
                        });
                        crate::ui::window::resume_global_hotkey();
                    } else {
                        m_click.update(cx, |m, cx| {
                            m.recording_hotkey = true;
                            cx.notify();
                        });
                        crate::ui::window::suspend_global_hotkey();
                    }
                })
        }),
    )
    .description("点击后按下组合键直接录入（例如 Alt+Space、Ctrl+Shift+P），Esc 取消")
    .layout(Axis::Vertical)
}

/// 额外扫描目录：列表展示 + 系统文件夹选择对话框添加
fn extra_dirs_item(model: &Entity<SettingsModel>) -> SettingItem {
    let m_render = model.clone();
    SettingItem::new(
        "额外扫描目录",
        SettingField::render(move |_options, _window, cx| {
            let dirs = m_render.read(cx).draft.apps.extra_directories.clone();
            let mut list = v_flex().w_full().gap(px(4.0));
            if dirs.is_empty() {
                list = list.child(
                    div()
                        .text_sm()
                        .text_color(rgb(COLOR_MUTED))
                        .child("尚未添加额外目录"),
                );
            }
            for (idx, dir) in dirs.iter().enumerate() {
                let m_remove = m_render.clone();
                list = list.child(
                    h_flex()
                        .w_full()
                        .gap(px(8.0))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(dir.to_string_lossy().to_string()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("remove-dir-{idx}")))
                                .label("移除")
                                .small()
                                .on_click(move |_, _, cx| {
                                    m_remove.update(cx, |m, cx| {
                                        if idx < m.draft.apps.extra_directories.len() {
                                            m.draft.apps.extra_directories.remove(idx);
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                );
            }

            let m_pick = m_render.clone();
            v_flex()
                .w_full()
                .gap(px(8.0))
                .child(list)
                .child(
                    Button::new("add-extra-dir")
                        .label("选择文件夹添加")
                        .on_click(move |_, window, cx| {
                            // 模态对话框不能阻塞 GPUI 消息循环，放到独立线程执行
                            let hwnd_val = window_hwnd(window).0 as isize;
                            let tx = m_pick.read(cx).folder_tx.clone();
                            std::thread::Builder::new()
                                .name("OneLauncher-FolderPicker".to_string())
                                .spawn(move || {
                                    if let Some(path) =
                                        pick_folder_blocking(HWND(hwnd_val as *mut _))
                                    {
                                        let _ = tx.send_blocking(path);
                                    }
                                })
                                .ok();
                        }),
                )
        }),
    )
    .description("启动器会额外扫描这些目录中的快捷方式与可执行文件")
    .layout(Axis::Vertical)
}

/// 排除关键词：列表展示 + 输入框添加
fn exclude_patterns_item(model: &Entity<SettingsModel>) -> SettingItem {
    let m_render = model.clone();
    SettingItem::new(
        "排除关键词",
        SettingField::render(move |_options, window, cx| {
            let patterns = m_render.read(cx).draft.apps.exclude_patterns.clone();
            let mut list = v_flex().w_full().gap(px(4.0));
            if patterns.is_empty() {
                list = list.child(
                    div()
                        .text_sm()
                        .text_color(rgb(COLOR_MUTED))
                        .child("尚未添加排除关键词"),
                );
            }
            for (idx, pattern) in patterns.iter().enumerate() {
                let m_remove = m_render.clone();
                list = list.child(
                    h_flex()
                        .w_full()
                        .gap(px(8.0))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(pattern.clone()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("remove-exclude-{idx}")))
                                .label("移除")
                                .small()
                                .on_click(move |_, _, cx| {
                                    m_remove.update(cx, |m, cx| {
                                        if idx < m.draft.apps.exclude_patterns.len() {
                                            m.draft.apps.exclude_patterns.remove(idx);
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                );
            }

            let state = window.use_keyed_state("exclude-keyword-input", cx, |window, cx| {
                InputHolder {
                    input: cx.new(|cx| {
                        InputState::new(window, cx).placeholder("输入关键词后点击添加")
                    }),
                }
            });
            let input = state.read(cx).input.clone();
            let input_for_click = input.clone();
            let m_add = m_render.clone();
            let add_row = h_flex()
                .w_full()
                .gap(px(8.0))
                .items_center()
                .child(div().flex_1().min_w_0().child(Input::new(&input)))
                .child(
                    Button::new("add-exclude-pattern")
                        .label("添加")
                        .on_click(move |_, window, cx| {
                            let value = input_for_click.read(cx).value().trim().to_string();
                            if value.is_empty() {
                                return;
                            }
                            m_add.update(cx, |m, cx| {
                                if !m.draft.apps.exclude_patterns.contains(&value) {
                                    m.draft.apps.exclude_patterns.push(value.clone());
                                }
                                cx.notify();
                            });
                            input_for_click.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                            });
                        }),
                );

            v_flex().w_full().gap(px(8.0)).child(list).child(add_row)
        }),
    )
    .description("命中名称或路径中任意关键词的应用将不被收录")
    .layout(Axis::Vertical)
}

// ============================================================================
// 列表字段的字符串转换
// ============================================================================

fn get_extensions(c: &AppConfig) -> String {
    c.apps.extensions.join(", ")
}

fn set_extensions(c: &mut AppConfig, v: String) {
    c.apps.extensions = split_list(&v);
}

fn split_list(v: &str) -> Vec<String> {
    v.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn get_network_enabled(c: &AppConfig) -> String {
    match c.network.enabled {
        None => "auto".to_string(),
        Some(true) => "true".to_string(),
        Some(false) => "false".to_string(),
    }
}

fn set_network_enabled(c: &mut AppConfig, v: String) {
    c.network.enabled = match v.as_str() {
        "auto" => None,
        "true" => Some(true),
        _ => Some(false),
    };
}

// ============================================================================
// 热键录制、确认弹窗与系统对话框
// ============================================================================

fn is_modifier_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "alt"
            | "control"
            | "ctrl"
            | "shift"
            | "platform"
            | "win"
            | "windows"
            | "cmd"
            | "super"
            | "function"
            | "fn"
            | "meta"
    )
}

fn keystroke_to_hotkey(keystroke: &Keystroke) -> Option<String> {
    let key_lower = keystroke.key.to_lowercase();
    let mut parts = Vec::new();
    if keystroke.modifiers.control {
        parts.push("Ctrl".to_string());
    }
    if keystroke.modifiers.alt {
        parts.push("Alt".to_string());
    }
    if keystroke.modifiers.shift {
        parts.push("Shift".to_string());
    }
    if keystroke.modifiers.platform {
        parts.push("Win".to_string());
    }

    let key_part = match key_lower.as_str() {
        "space" => "Space".to_string(),
        "tab" => "Tab".to_string(),
        "enter" | "return" => "Enter".to_string(),
        s if s.len() == 1 => s.to_uppercase(),
        s if s.starts_with('f')
            && s.len() > 1
            && s[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) =>
        {
            s.to_uppercase()
        }
        _ => return None,
    };
    parts.push(key_part);

    let candidate = parts.join("+");
    if crate::hotkey::parse_hotkey(&candidate).is_some() {
        Some(candidate)
    } else {
        None
    }
}

fn confirm_uninstall(window: &mut Window, name: &str) -> bool {
    let text = HSTRING::from(format!(
        "确定卸载插件「{}」吗？\n将移除配置并删除插件目录。",
        name
    ));
    let title = HSTRING::from("OneLauncher 设置");
    let result = unsafe {
        MessageBoxW(
            window_hwnd(window),
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO | MB_ICONWARNING,
        )
    };
    result == IDYES
}

/// 删除插件目录；句柄已由 Worker 释放，仍失败时后台短暂重试兜底
fn delete_plugin_dir(dir: std::path::PathBuf) {
    if !dir.exists() {
        return;
    }
    if std::fs::remove_dir_all(&dir).is_ok() {
        return;
    }
    std::thread::Builder::new()
        .name("OneLauncher-PluginCleanup".to_string())
        .spawn(move || {
            for _ in 0..10 {
                if !dir.exists() {
                    break;
                }
                if std::fs::remove_dir_all(&dir).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        })
        .ok();
}

/// 打开系统文件选择对话框（阻塞，需在独立线程调用）
fn pick_file_blocking(hwnd: HWND) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> Option<std::path::PathBuf> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let options = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(options | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)
                .ok()?;
            dialog.Show(hwnd).ok()?;
            let item = dialog.GetResult().ok()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = pw.to_string().ok().map(std::path::PathBuf::from);
            CoTaskMemFree(Some(pw.0 as *const _));
            path
        })();
        if initialized {
            windows::Win32::System::Com::CoUninitialize();
        }
        result
    }
}

/// 打开系统文件夹选择对话框（阻塞，需在独立线程调用）
fn pick_folder_blocking(hwnd: HWND) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> Option<std::path::PathBuf> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let options = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                .ok()?;
            dialog.Show(hwnd).ok()?;
            let item = dialog.GetResult().ok()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = pw.to_string().ok().map(std::path::PathBuf::from);
            CoTaskMemFree(Some(pw.0 as *const _));
            path
        })();
        if initialized {
            windows::Win32::System::Com::CoUninitialize();
        }
        result
    }
}

// ============================================================================
// 原生窗口辅助
// ============================================================================

fn window_hwnd(window: &Window) -> HWND {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return HWND::default();
    };
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => HWND(handle.hwnd.get() as *mut _),
        _ => HWND::default(),
    }
}

fn show_message(
    window: &mut Window,
    message: &str,
    icon: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE,
) {
    let text = HSTRING::from(message);
    let title = HSTRING::from("OneLauncher 设置");
    unsafe {
        let _ = MessageBoxW(
            window_hwnd(window),
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | icon,
        );
    }
}
