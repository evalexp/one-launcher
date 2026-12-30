use crate::config::ConfigManager;
use crate::hotkey::{register_global_hotkey, unregister_global_hotkey};
use crate::indexer::AppIndexManager;
use crate::plugin::PluginManager;
use crate::plugin::model::PluginMenuItem;
use crate::tray::{
    ID_TRAY_EDIT_CONFIG, ID_TRAY_EXIT, ID_TRAY_RELOAD_CONFIG, ID_TRAY_SETTINGS, TrayIcon,
    WM_TRAYICON,
};
use crate::ui::icon_extractor::{icon_event_receiver, request_icon, try_get_icon};
use crate::ui::types::{SearchResultItem, SearchResultKind};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    Icon, IconName, Sizable, Size as ComponentSize, Theme, ThemeMode, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Entity, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    Rgba, ScrollStrategy, Subscription, TitlebarOptions, UniformListScrollHandle, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, img,
    linear_color_stop, linear_gradient, point, px, rgb, size, uniform_list,
};
use parking_lot::Mutex;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GA_ROOT, GWL_STYLE, GetAncestor, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, HTCAPTION,
    HWND_TOPMOST, IsWindowVisible, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SW_HIDE, SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WINDOW_EX_STYLE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP,
    WM_NCLBUTTONDOWN, WM_RBUTTONUP, WM_USER, WNDCLASSW, WS_CAPTION, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR};

gpui_kit::actions!(one_launcher, [CompleteSelected]);

const TRAY_HOST_CLASS_NAME: &str = "OneLauncher_TrayHost_Class";
const WM_APP_RELOAD_HOTKEY: u32 = WM_USER + 200;
const WM_APP_POSITION: u32 = WM_USER + 201;
const WM_APP_SHOW: u32 = WM_USER + 202;
const WM_APP_HIDE: u32 = WM_USER + 203;

const WINDOW_PADDING: f32 = 0.0;
const HEADER_HEIGHT: f32 = 42.0;
const ROW_HEIGHT: f32 = 58.0;
const ICON_LOGICAL_SIZE: f32 = 30.0;
/// 顶部拖动条高度：位于输入框文字上方的空白处，不遮挡输入
const DRAG_BAR_HEIGHT: f32 = 8.0;
/// 右键菜单尺寸
const MENU_WIDTH: f32 = 208.0;
const MENU_ITEM_HEIGHT: f32 = 30.0;
const MENU_PADDING: f32 = 5.0;
const ROW_INNER_HEIGHT: f32 = 52.0;
const LIST_PADDING: f32 = 6.0;
const EMPTY_STATE_HEIGHT: f32 = 64.0;
const FOOTER_HEIGHT: f32 = 34.0;
const DIVIDER_HEIGHT: f32 = 1.0;

const COLOR_CARD_TOP: u32 = 0x1B1B21;
const COLOR_CARD_BOTTOM: u32 = 0x121216;
const COLOR_BORDER: u32 = 0x2A2A33;
const COLOR_HOVER: u32 = 0x202027;
const COLOR_TEXT: u32 = 0xE7E7EA;
const COLOR_TEXT_BRIGHT: u32 = 0xFFFFFF;
const COLOR_MUTED: u32 = 0x8B8B95;
const COLOR_MUTED_BRIGHT: u32 = 0xB8B8C0;
const COLOR_FAINT: u32 = 0x62626C;
const COLOR_ACCENT: u32 = 0x38BDF8;
const COLOR_ACCENT_2: u32 = 0x818CF8;
const COLOR_APP_BADGE: u32 = 0x7DD3FC;
const COLOR_FOLDER_BADGE: u32 = 0xFCD34D;
const COLOR_PLUGIN_BADGE: u32 = 0x6EE7B7;

/// 从托盘线程 / Win32 消息回调发送给 GPUI 主线程的指令
enum UiEvent {
    Toggle,
    Hide,
    ReloadConfig,
    EditConfig,
    OpenSettings,
    Exit,
}

/// 发送给插件后台 Worker 的任务
pub(crate) enum PluginWorkerTask {
    Query {
        request_id: u64,
        plugin_id: String,
        input: String,
    },
    Select {
        plugin_id: String,
        item_id: String,
        payload: String,
    },
    Reload {
        configs: std::collections::HashMap<String, crate::config::PluginConfig>,
    },
    /// 请求某个结果条目的右键菜单 (on_rclick)
    ContextMenu {
        plugin_id: String,
        item_id: String,
        payload: String,
    },
    /// 执行用户选中的右键菜单动作
    MenuSelect {
        plugin_id: String,
        item_id: String,
        payload: String,
        action_id: String,
    },
    /// 菜单关闭：让插件释放本次注册的闭包
    MenuDismiss { plugin_id: String },
    /// 卸载指定插件：移除 Context 并释放对应的 DLL 句柄
    UnloadPlugin {
        plugin_id: String,
        reply: async_channel::Sender<(String, Result<(), String>)>,
    },
}

/// 插件后台 Worker 返回给 GPUI 主线程的响应
enum PluginWorkerResponse {
    Prefixes(Vec<(String, String, String)>),
    Results {
        request_id: u64,
        plugin_id: String,
        plugin_name: String,
        items: Vec<crate::plugin::model::PluginResultItem>,
    },
    /// 右键菜单项（空数组表示该插件未提供菜单）
    Menu {
        plugin_id: String,
        item_id: String,
        items: Vec<PluginMenuItem>,
    },
}

static UI_TX: OnceLock<async_channel::Sender<UiEvent>> = OnceLock::new();
static LAUNCHER_HWND: AtomicIsize = AtomicIsize::new(0);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static LAUNCHER_VISIBLE: AtomicBool = AtomicBool::new(false);
static BLUR_WATCHER: OnceLock<std::thread::Thread> = OnceLock::new();
static LAUNCHER_WAS_FOREGROUND: AtomicBool = AtomicBool::new(false);
static HIDE_ON_BLUR: AtomicBool = AtomicBool::new(true);
/// 是否沿用上次拖动位置（跟随配置热重载）
static REMEMBER_POSITION: AtomicBool = AtomicBool::new(false);
/// 本次运行中最后一次拖动后的窗口外框左上角（屏幕坐标）
static LAST_WINDOW_POS: OnceLock<Mutex<Option<(i32, i32)>>> = OnceLock::new();
static LAST_SHOWN_AT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static TRAY_ICON: OnceLock<Mutex<Option<TrayIcon>>> = OnceLock::new();
static SETTINGS_WINDOW: OnceLock<Mutex<Option<AnyWindowHandle>>> = OnceLock::new();
static HOTKEY_TEXT: OnceLock<Mutex<String>> = OnceLock::new();

fn settings_window_handle() -> &'static Mutex<Option<AnyWindowHandle>> {
    SETTINGS_WINDOW.get_or_init(|| Mutex::new(None))
}

fn last_window_pos() -> &'static Mutex<Option<(i32, i32)>> {
    LAST_WINDOW_POS.get_or_init(|| Mutex::new(None))
}

fn last_shown_at() -> &'static Mutex<Option<Instant>> {
    LAST_SHOWN_AT.get_or_init(|| Mutex::new(None))
}

fn hotkey_text() -> &'static Mutex<String> {
    HOTKEY_TEXT.get_or_init(|| Mutex::new(String::new()))
}

fn send_ui_event(event: UiEvent) {
    if let Some(tx) = UI_TX.get() {
        let _ = tx.send_blocking(event);
    }
}

/// 供设置窗口保存后触发主窗口重载配置
pub(crate) fn request_config_reload() {
    send_ui_event(UiEvent::ReloadConfig);
}

static HOTKEY_SUSPENDED: AtomicBool = AtomicBool::new(false);

/// 设置窗口录制快捷键时临时注销全局热键，避免当前热键拦截按键
pub(crate) fn suspend_global_hotkey() {
    let tray = TRAY_HWND.load(Ordering::Relaxed);
    if tray == 0 {
        return;
    }
    unregister_global_hotkey(HWND(tray as *mut _));
    HOTKEY_SUSPENDED.store(true, Ordering::Relaxed);
}

/// 录制结束后恢复注册当前生效的全局热键
pub(crate) fn resume_global_hotkey() {
    if !HOTKEY_SUSPENDED.swap(false, Ordering::Relaxed) {
        return;
    }
    let tray = TRAY_HWND.load(Ordering::Relaxed);
    if tray == 0 {
        return;
    }
    let hotkey = hotkey_text().lock().clone();
    if !hotkey.is_empty() {
        if let Err(err) = register_global_hotkey(HWND(tray as *mut _), &hotkey) {
            warn!("恢复全局热键失败: {}", err);
        }
    }
}

/// 向托盘宿主窗口投递消息，避免在 GPUI 持有 App 可变借用时同步调用 Win32 窗口 API 造成重入。
fn post_to_tray(msg: u32, wparam: usize, lparam: isize) {
    let tray = TRAY_HWND.load(Ordering::Relaxed);
    if tray != 0 {
        unsafe {
            let _ = PostMessageW(HWND(tray as *mut _), msg, WPARAM(wparam), LPARAM(lparam));
        }
    }
}

/// 移除 GPUI 默认的 caption 边框，使客户区与卡片严格重合；
/// 同时关闭 DWM 的圆角、边框色与窗口阴影——它们都按矩形窗口绘制，
/// 会在卡片圆角外侧露出方框状色差。圆角由卡片自身绘制。
fn configure_launcher_chrome(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let new_style = (style & !(WS_CAPTION.0 as isize)) | WS_POPUP.0 as isize;
        if new_style != style {
            SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
        }

        let corner = DWMWCP_DONOTROUND;
        let corner_result = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as _,
            std::mem::size_of_val(&corner) as u32,
        );

        let ncrp = DWMNCRP_DISABLED;
        let ncrp_result = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            &ncrp as *const _ as _,
            std::mem::size_of_val(&ncrp) as u32,
        );

        let border = DWMWA_COLOR_NONE;
        let border_result = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as _,
            std::mem::size_of_val(&border) as u32,
        );

        debug!(
            "启动器窗口外观: corner={:?} ncrp={:?} border={:?}",
            corner_result, ncrp_result, border_result
        );

        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED
                | SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOACTIVATE
                | SWP_NOOWNERZORDER,
        );
    }
}

/// 从 GPUI 窗口获取原生 Win32 句柄
fn hwnd_of(window: &Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// 已打开的右键菜单
struct ContextMenuState {
    items: Vec<PluginMenuItem>,
    selected: usize,
    x: f32,
    y: f32,
    plugin_id: String,
    item_id: String,
    payload: String,
}

/// 等待插件返回菜单项期间暂存的目标信息
struct PendingMenu {
    x: f32,
    y: f32,
    plugin_id: String,
    item_id: String,
    payload: String,
}

/// 通过 Win32 原生移动循环拖动窗口（GPUI 的 Windows 后端未实现 start_window_move）。
///
/// 注意必须用 `PostMessageW` 而不是 `SendMessageW`：同步调用会让系统移动循环在
/// UI 线程上重入 GPUI 的消息处理，导致借用冲突并直接崩溃退出。
/// 异步投递后由系统消息循环处理，拖动期间窗口保持前台；窗口位置在隐藏时记录。
fn start_window_drag(window: &mut Window) {
    let Some(hwnd) = hwnd_of(window) else {
        return;
    };

    unsafe {
        let _ = ReleaseCapture();

        // 非客户区鼠标消息使用屏幕坐标；传 (0,0) 会让系统把窗口拽到屏幕左上角
        let mut cursor = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let lparam = (((cursor.y as isize) << 16) | (cursor.x as isize & 0xFFFF)) as isize;

        let _ = PostMessageW(
            hwnd,
            WM_NCLBUTTONDOWN,
            WPARAM(HTCAPTION as usize),
            LPARAM(lparam),
        );
    }
}

/// 启动器主视图
struct LauncherView {
    config_mgr: ConfigManager,
    app_indexer: AppIndexManager,
    plugin_prefixes: Vec<(String, String, String)>,
    tx_worker: crossbeam_channel::Sender<PluginWorkerTask>,
    input: Entity<InputState>,
    results: Arc<Vec<SearchResultItem>>,
    selected_index: usize,
    request_id: u64,
    pending_plugin_id: String,
    pending_plugin_name: String,
    pending_query: String,
    loading: bool,
    /// 已打开的右键菜单
    context_menu: Option<ContextMenuState>,
    /// 已发出菜单请求、等待插件返回的目标与坐标
    pending_menu: Option<PendingMenu>,
    last_size: Option<(f32, f32)>,
    /// 缓存的显示器可用高度，避免每帧查询显示器信息
    screen_height: Option<f32>,
    scroll_handle: UniformListScrollHandle,
    _input_subscription: Subscription,
}

impl LauncherView {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        config_mgr: ConfigManager,
        app_indexer: AppIndexManager,
        tx_response: async_channel::Sender<PluginWorkerResponse>,
    ) -> Self {
        let cfg = config_mgr.get();
        REMEMBER_POSITION.store(cfg.general.remember_position, Ordering::Relaxed);
        let plugin_prefixes = extract_plugin_prefixes(&cfg.plugins);

        let (tx_worker, rx_task) = crossbeam_channel::unbounded::<PluginWorkerTask>();
        let worker_hwnd = TRAY_HWND.load(Ordering::Relaxed);
        let initial_configs = cfg.plugins.clone();
        let config_path = config_mgr.path().to_path_buf();

        // 插件 Worker 独占后台线程：QuickJS、FFI 与磁盘 IO 不阻塞 GPUI 渲染线程。
        std::thread::Builder::new()
            .name("OneLauncher-PluginWorker".to_string())
            .spawn(move || {
                let mut manager = PluginManager::init_with_host(
                    &initial_configs,
                    worker_hwnd,
                    Some(config_path.clone()),
                );

                let prefixes = collect_prefixes(&manager);
                let _ = tx_response.send_blocking(PluginWorkerResponse::Prefixes(prefixes));

                while let Ok(task) = rx_task.recv() {
                    match task {
                        PluginWorkerTask::Query {
                            request_id,
                            plugin_id,
                            input,
                        } => {
                            let plugin_name = manager.get_plugin_name(&plugin_id);
                            let items = manager.query(&plugin_id, &input);
                            let _ = tx_response.send_blocking(PluginWorkerResponse::Results {
                                request_id,
                                plugin_id,
                                plugin_name,
                                items,
                            });
                        }
                        PluginWorkerTask::Select {
                            plugin_id,
                            item_id,
                            payload,
                        } => {
                            manager.select(&plugin_id, &item_id, &payload);
                        }
                        PluginWorkerTask::Reload { configs } => {
                            manager = PluginManager::init_with_host(
                                &configs,
                                worker_hwnd,
                                Some(config_path.clone()),
                            );
                            let prefixes = collect_prefixes(&manager);
                            let _ =
                                tx_response.send_blocking(PluginWorkerResponse::Prefixes(prefixes));
                        }
                        PluginWorkerTask::ContextMenu {
                            plugin_id,
                            item_id,
                            payload,
                        } => {
                            let items = manager.context_menu(&plugin_id, &item_id, &payload);
                            let _ = tx_response.send_blocking(PluginWorkerResponse::Menu {
                                plugin_id,
                                item_id,
                                items,
                            });
                        }
                        PluginWorkerTask::MenuSelect {
                            plugin_id,
                            item_id,
                            payload,
                            action_id,
                        } => {
                            manager.menu_select(&plugin_id, &item_id, &payload, &action_id);
                        }
                        PluginWorkerTask::MenuDismiss { plugin_id } => {
                            manager.menu_dismiss(&plugin_id);
                        }
                        PluginWorkerTask::UnloadPlugin { plugin_id, reply } => {
                            let result = manager.unload_plugin(&plugin_id);
                            let _ = reply.send_blocking((plugin_id, result));
                        }
                    }
                }
            })
            .expect("创建插件后台 Worker 线程失败");

        let input = cx.new(|cx| InputState::new(window, cx));

        let input_subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event, window, cx| match event {
                InputEvent::Change => this.update_search(cx),
                InputEvent::PressEnter { .. } => this.activate_selected(window, cx),
                _ => {}
            },
        );

        let mut view = Self {
            config_mgr,
            app_indexer,
            plugin_prefixes,
            tx_worker,
            input,
            results: Arc::new(Vec::new()),
            selected_index: 0,
            request_id: 0,
            pending_plugin_id: String::new(),
            pending_plugin_name: String::new(),
            pending_query: String::new(),
            loading: false,
            context_menu: None,
            pending_menu: None,
            last_size: None,
            screen_height: Some(
                window
                    .display(cx)
                    .map(|display| display.visible_bounds().size.height.as_f32())
                    .unwrap_or(1080.0),
            ),
            scroll_handle: UniformListScrollHandle::default(),
            _input_subscription: input_subscription,
        };
        view.update_search(cx);
        view.prewarm_icons();
        view
    }

    /// 启动后在后台预热图标缓存，避免首次输入时逐行提取造成卡顿。
    fn prewarm_icons(&self) {
        for path in self.app_indexer.icon_refs() {
            request_icon(&path, 32, false);
        }
    }

    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.clone();
        input.update(cx, |state, cx| state.focus(window, cx));
    }

    /// 根据输入内容执行应用搜索或插件路由
    fn update_search(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        let query_trimmed_start = query.trim_start();

        if query_trimmed_start.is_empty() {
            self.request_id = self.request_id.wrapping_add(1);
            self.pending_plugin_id.clear();
            self.pending_query.clear();
            self.loading = false;
            self.results = Arc::new(Vec::new());
            self.selected_index = 0;
            cx.notify();
            return;
        }

        let mut matched_plugin = None;
        for (plugin_id, plugin_name, prefix) in &self.plugin_prefixes {
            if query_trimmed_start.starts_with(prefix) {
                let pure_query = query_trimmed_start[prefix.len()..].trim_start().to_string();
                matched_plugin = Some((plugin_id.clone(), plugin_name.clone(), pure_query));
                break;
            }
        }

        if let Some((plugin_id, plugin_name, pure_query)) = matched_plugin {
            self.pending_plugin_id = plugin_id;
            self.pending_plugin_name = plugin_name;
            self.pending_query = pure_query;
            self.request_id = self.request_id.wrapping_add(1);
            let request_id = self.request_id;
            let delay = Duration::from_millis(self.config_mgr.debounce_ms() as u64);

            // 前缀命中后清空旧列表，等待插件返回；防抖通过异步定时器实现。
            self.loading = true;
            self.results = Arc::new(Vec::new());
            self.selected_index = 0;
            cx.notify();

            cx.spawn(async move |weak, cx| {
                if !delay.is_zero() {
                    cx.background_executor().timer(delay).await;
                }
                let _ = weak.update(cx, |this, cx| {
                    if this.request_id == request_id && !this.pending_plugin_id.is_empty() {
                        let _ = this.tx_worker.send(PluginWorkerTask::Query {
                            request_id,
                            plugin_id: this.pending_plugin_id.clone(),
                            input: this.pending_query.clone(),
                        });
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.request_id = self.request_id.wrapping_add(1);
            self.pending_plugin_id.clear();
            self.pending_query.clear();
            self.loading = false;

            // 应用搜索结果全部保留，UI 仅按 general.max_results 控制默认可见行数，
            // 超出部分由列表滚动承载。
            let matched_apps = self
                .app_indexer
                .search(query_trimmed_start.trim(), usize::MAX);
            self.results = Arc::new(
                matched_apps
                    .into_iter()
                    .map(SearchResultItem::from_app)
                    .collect(),
            );
            self.selected_index = 0;
            if !self.results.is_empty() {
                self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
            }
            cx.notify();
        }
    }

    fn on_worker_response(
        &mut self,
        response: PluginWorkerResponse,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match response {
            PluginWorkerResponse::Prefixes(mut prefixes) => {
                prefixes.sort_by(|a, b| b.2.len().cmp(&a.2.len()));
                self.plugin_prefixes = prefixes;
                let query = self.input.read(cx).value();
                if !query.trim_start().is_empty() {
                    self.update_search(cx);
                }
            }
            PluginWorkerResponse::Results {
                request_id,
                plugin_id,
                plugin_name,
                items,
            } => {
                if request_id == self.request_id {
                    self.loading = false;
                    // 插件结果数量由插件自身配置控制（例如 Everything 的 max_results），
                    // UI 不再用 general.max_results 截断，只控制默认可见行数。
                    self.results = Arc::new(
                        items
                            .into_iter()
                            .map(|item| {
                                SearchResultItem::from_plugin(&plugin_name, &plugin_id, item)
                            })
                            .collect(),
                    );
                    self.selected_index = 0;
                    if !self.results.is_empty() {
                        self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    cx.notify();
                }
            }
            PluginWorkerResponse::Menu {
                plugin_id,
                item_id,
                items,
            } => {
                // 只接受与最近一次右键目标匹配的响应，避免快速右击多条时错位
                let Some(pending) = self.pending_menu.take() else {
                    return;
                };
                if pending.plugin_id != plugin_id || pending.item_id != item_id {
                    return;
                }
                if items.is_empty() {
                    cx.notify();
                    return;
                }
                self.context_menu = Some(ContextMenuState {
                    items,
                    selected: 0,
                    x: pending.x,
                    y: pending.y,
                    plugin_id,
                    item_id,
                    payload: pending.payload,
                });
                cx.notify();
            }
        }
    }

    fn select_prev(&mut self, cx: &mut Context<Self>) {
        if self.results.is_empty() {
            return;
        }
        self.selected_index = if self.selected_index == 0 {
            self.results.len() - 1
        } else {
            self.selected_index - 1
        };
        self.scroll_handle
            .scroll_to_item(self.selected_index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn select_next(&mut self, cx: &mut Context<Self>) {
        if self.results.is_empty() {
            return;
        }
        self.selected_index = (self.selected_index + 1) % self.results.len();
        self.scroll_handle
            .scroll_to_item(self.selected_index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // 菜单打开时独占键盘：上下选择、回车执行、Esc 关闭，其余按键不落到搜索框
        if self.handle_menu_key(event.keystroke.key.as_str(), cx) {
            cx.stop_propagation();
            return;
        }

        match event.keystroke.key.as_str() {
            "escape" => {
                self.hide(window, cx);
                cx.stop_propagation();
            }
            "up" => {
                self.select_prev(cx);
                cx.stop_propagation();
            }
            "down" => {
                self.select_next(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// 右键点击结果条目：向插件请求菜单项
    fn open_context_menu(&mut self, index: usize, x: f32, y: f32, cx: &mut Context<Self>) {
        let Some(item) = self.results.get(index).cloned() else {
            return;
        };
        let SearchResultKind::Plugin {
            plugin_id,
            item_id,
            payload,
        } = &item.kind
        else {
            // 应用条目没有插件宿主，不提供右键菜单
            return;
        };

        self.selected_index = index;
        self.context_menu = None;
        self.pending_menu = Some(PendingMenu {
            x,
            y,
            plugin_id: plugin_id.clone(),
            item_id: item_id.clone(),
            payload: payload.clone(),
        });

        let _ = self.tx_worker.send(PluginWorkerTask::ContextMenu {
            plugin_id: plugin_id.clone(),
            item_id: item_id.clone(),
            payload: payload.clone(),
        });
        cx.notify();
    }

    /// 执行右键菜单中选中的动作
    fn run_menu_action(&mut self, action_id: String, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else {
            return;
        };
        let _ = self.tx_worker.send(PluginWorkerTask::MenuSelect {
            plugin_id: menu.plugin_id.clone(),
            item_id: menu.item_id,
            payload: menu.payload,
            action_id,
        });
        // 其余菜单项的闭包随菜单关闭一起释放
        self.send_menu_dismiss(&menu.plugin_id);
        cx.notify();
    }

    /// 关闭当前菜单并通知插件释放闭包
    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.context_menu.take() {
            self.send_menu_dismiss(&menu.plugin_id);
            cx.notify();
        }
    }

    fn send_menu_dismiss(&self, plugin_id: &str) {
        let _ = self.tx_worker.send(PluginWorkerTask::MenuDismiss {
            plugin_id: plugin_id.to_string(),
        });
    }

    /// 键盘操作右键菜单，返回 true 表示事件已被消费
    fn handle_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.context_menu.is_none() {
            return false;
        }
        if key == "escape" {
            self.close_menu(cx);
            return true;
        }

        let Some(menu) = self.context_menu.as_mut() else {
            return false;
        };

        match key {
            "up" => {
                menu.selected = if menu.selected == 0 {
                    menu.items.len().saturating_sub(1)
                } else {
                    menu.selected - 1
                };
            }
            "down" => {
                if !menu.items.is_empty() {
                    menu.selected = (menu.selected + 1) % menu.items.len();
                }
            }
            "enter" => {
                if let Some(item) = menu.items.get(menu.selected) {
                    let action_id = item.id.clone();
                    self.run_menu_action(action_id, cx);
                    return true;
                }
            }
            _ => {}
        }

        cx.notify();
        true
    }

    /// Tab 补全的 Action 入口
    fn on_complete_selected(
        &mut self,
        _: &CompleteSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 菜单打开时不补全，交由菜单自己的键盘处理
        if self.context_menu.is_some() {
            return;
        }
        self.complete_selected(window, cx);
    }

    /// Tab 补全：把当前选中插件项的输入补成「前缀 + 条目 id」
    ///
    /// 插件按 Filter Action 约定用条目 id 匹配输入（如 `threads` 对应 `dbg: threads`），
    /// 因此无需额外声明补全字段，直接复用 `item_id`。
    fn complete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.results.get(self.selected_index) else {
            return;
        };
        let SearchResultKind::Plugin {
            plugin_id, item_id, ..
        } = &item.kind
        else {
            // 应用条目没有「命令输入」语义
            return;
        };
        debug!("Tab 补全: plugin={plugin_id} item={item_id}");

        let Some((_, _, prefix)) = self
            .plugin_prefixes
            .iter()
            .find(|(id, _, _)| id == plugin_id)
        else {
            return;
        };

        let target = item_id.trim();
        if target.is_empty() {
            return;
        }

        let completed = format!("{} {}", prefix.trim_end(), target);
        let current = self.input.read(cx).value().to_string();
        if current.trim() == completed {
            // 已经是补全结果，避免重复触发查询
            return;
        }

        self.input
            .update(cx, |state, cx| state.set_value(&completed, window, cx));
        self.update_search(cx);
    }

    fn activate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.results.is_empty() || self.selected_index >= self.results.len() {
            return;
        }

        let item = self.results[self.selected_index].clone();
        match &item.kind {
            SearchResultKind::App(app) => {
                // 应用启动投递到常驻 Worker：UI 立即隐藏，COM / Shell 调用与 panic
                // 都隔离在后台线程。插件保持原有同步派发行为。
                AppIndexManager::launch_async(app.clone());
            }
            SearchResultKind::Plugin {
                plugin_id,
                item_id,
                payload,
            } => {
                let _ = self.tx_worker.send(PluginWorkerTask::Select {
                    plugin_id: plugin_id.clone(),
                    item_id: item_id.clone(),
                    payload: payload.clone(),
                });
            }
        }

        self.hide(window, cx);
        self.clear(window, cx);
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.request_id = self.request_id.wrapping_add(1);
        self.pending_plugin_id.clear();
        self.pending_query.clear();
        self.loading = false;
        self.results = Arc::new(Vec::new());
        self.selected_index = 0;
        cx.notify();
    }

    fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 记录当前窗口位置：remember_position 为 true 时下次唤出沿用
        if let Some(hwnd) = hwnd_of(window) {
            unsafe {
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    *last_window_pos().lock() = Some((rect.left, rect.top));
                }
            }
        }

        if let Some(menu) = self.context_menu.take() {
            self.send_menu_dismiss(&menu.plugin_id);
        }
        self.pending_menu = None;
        // 原生隐藏不清除 GPUI 逻辑焦点；下次显示时由 show() 重新聚焦。
        window.blur(cx);
        post_to_tray(WM_APP_HIDE, 0, 0);
        LAUNCHER_VISIBLE.store(false, Ordering::Relaxed);
        LAUNCHER_WAS_FOREGROUND.store(false, Ordering::Relaxed);
        cx.notify();
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.config_mgr.get();
        if cfg.general.clear_on_show {
            self.clear(window, cx);
        } else {
            self.update_search(cx);
        }

        self.screen_height = Some(
            window
                .display(cx)
                .map(|display| display.visible_bounds().size.height.as_f32())
                .unwrap_or(1080.0),
        );
        self.apply_geometry_now(window, cx);
        // 尺寸未变时 apply_geometry 不会触发定位，这里强制重新定位一次：
        // 配置为居中时要回到中央，配置为记忆位置时要回到上次拖动处。
        let (width, height) = self.desired_size(window, cx);
        post_to_tray(WM_APP_POSITION, width as usize, height as isize);

        post_to_tray(WM_APP_SHOW, 0, 0);
        LAUNCHER_VISIBLE.store(true, Ordering::Relaxed);
        LAUNCHER_WAS_FOREGROUND.store(false, Ordering::Relaxed);
        *last_shown_at().lock() = Some(Instant::now());
        window.activate_window();

        self.focus_input(window, cx);
        wake_blur_watcher();
        cx.notify();
    }

    fn handle_ui_event(&mut self, event: UiEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            UiEvent::Toggle => {
                let visible = hwnd_of(window)
                    .map(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
                    .unwrap_or(false);
                if visible {
                    self.hide(window, cx);
                } else {
                    self.show(window, cx);
                }
            }
            UiEvent::Hide => {
                let visible = hwnd_of(window)
                    .map(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
                    .unwrap_or(false);
                if visible {
                    self.hide(window, cx);
                }
            }
            UiEvent::ReloadConfig => self.reload_config(window, cx),
            UiEvent::EditConfig => {
                if let Err(err) = self.config_mgr.open_in_editor() {
                    warn!("打开配置文件失败: {}", err);
                }
            }
            UiEvent::OpenSettings => self.open_settings_window(cx),
            UiEvent::Exit => {
                info!("收到退出指令，正在关闭 OneLauncher...");
                cx.quit();
            }
        }
    }

    fn reload_config(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        match self.config_mgr.reload() {
            Ok(new_cfg) => {
                crate::plugin::host_http::set_global_proxy(
                    new_cfg.network.get_effective_proxy().map(str::to_string),
                );
                HIDE_ON_BLUR.store(new_cfg.general.hide_on_blur, Ordering::Relaxed);
                wake_blur_watcher();
                REMEMBER_POSITION.store(new_cfg.general.remember_position, Ordering::Relaxed);
                *hotkey_text().lock() = new_cfg.general.hotkey.clone();

                match crate::autostart::sync(new_cfg.general.auto_start) {
                    Ok(crate::autostart::SyncOutcome::Unchanged) => {}
                    Ok(outcome) => info!("开机自启动: {:?}", outcome),
                    Err(err) => warn!("同步开机自启动失败: {}", err),
                }

                post_to_tray(WM_APP_RELOAD_HOTKEY, 0, 0);

                self.app_indexer.reload(&new_cfg.apps);
                self.plugin_prefixes = extract_plugin_prefixes(&new_cfg.plugins);
                let _ = self.tx_worker.send(PluginWorkerTask::Reload {
                    configs: new_cfg.plugins.clone(),
                });
                self.last_size = None;
                self.update_search(cx);
                cx.notify();
                info!("配置与插件重载完成");
            }
            Err(err) => warn!("重载配置失败: {}", err),
        }
    }

    /// 打开（或激活已打开的）设置窗口
    fn open_settings_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = *settings_window_handle().lock() {
            if handle
                .update(cx, |_, window, _| {
                    window.activate_window();
                })
                .is_ok()
            {
                return;
            }
        }

        let config_mgr = self.config_mgr.clone();
        // 使用插件 Worker 加载后的 name/prefix，避免设置界面重复解析或显示为空
        let plugin_infos = self.plugin_prefixes.clone();
        let tx_worker = self.tx_worker.clone();
        let opened = gpui_kit::open_window(settings_window_options(), cx, |window, cx| {
            cx.new(|cx| {
                crate::ui::settings_window::SettingsView::new(
                    window,
                    cx,
                    config_mgr.clone(),
                    plugin_infos.clone(),
                    tx_worker.clone(),
                )
            })
        });

        match opened {
            Ok((handle, view)) => {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.install_close_guard(window, cx));
                });
                *settings_window_handle().lock() = Some(handle);
            }
            Err(err) => warn!("打开设置窗口失败: {}", err),
        }
    }

    /// 默认可见行数上限：取配置值，同时受屏幕高度约束。
    fn max_visible_rows(&self, window: &Window, cx: &App) -> usize {
        let cfg = self.config_mgr.get();
        let display_height = self.screen_height.unwrap_or_else(|| {
            window
                .display(cx)
                .map(|display| display.visible_bounds().size.height.as_f32())
                .unwrap_or(1080.0)
        });
        let max_rows = (((display_height * 0.78)
            - HEADER_HEIGHT
            - DIVIDER_HEIGHT
            - FOOTER_HEIGHT
            - WINDOW_PADDING * 2.0
            - LIST_PADDING * 2.0)
            / ROW_HEIGHT)
            .floor()
            .max(1.0) as usize;
        cfg.general.max_results.max(1).min(max_rows)
    }

    fn visible_row_count(&self, window: &Window, cx: &App) -> usize {
        self.results.len().min(self.max_visible_rows(window, cx))
    }

    fn desired_size(&self, window: &Window, cx: &App) -> (f32, f32) {
        let cfg = self.config_mgr.get();
        let width = cfg.appearance.width.max(500) as f32 + WINDOW_PADDING * 2.0;

        let content_height = if self.results.is_empty() {
            if self.input.read(cx).value().trim().is_empty() {
                0.0
            } else {
                EMPTY_STATE_HEIGHT
            }
        } else {
            self.visible_row_count(window, cx) as f32 * ROW_HEIGHT + LIST_PADDING * 2.0
        };
        let card_height = HEADER_HEIGHT + DIVIDER_HEIGHT + content_height + FOOTER_HEIGHT;
        (width, card_height + WINDOW_PADDING * 2.0)
    }

    fn apply_geometry_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (width, height) = self.desired_size(window, cx);
        if self.last_size != Some((width, height)) {
            self.apply_geometry(window, width, height);
        }
    }

    fn apply_geometry(&mut self, window: &mut Window, width: f32, height: f32) {
        self.last_size = Some((width, height));
        window.resize(size(px(width), px(height)));
        post_to_tray(WM_APP_POSITION, width as usize, height as isize);
    }

    fn render_header(&self, _cx: &App) -> gpui_kit::AnyElement {
        let hotkey = self.config_mgr.get().general.hotkey;

        h_flex()
            .h(px(HEADER_HEIGHT))
            .w_full()
            // 已无前置图标：仅保留 Input 组件自身内边距，使文字与结果行图标列（16px）对齐
            .px(px(3.0))
            .items_center()
            .child(
                div().flex_1().h_full().child(
                    Input::new(&self.input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .cleanable(false)
                        .with_size(ComponentSize::Large)
                        .text_size(px(16.5))
                        .h_full(),
                ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.5))
                    .text_color(rgb(COLOR_FAINT))
                    .child(hotkey),
            )
            // 顶部 8px 拖动条放在最后：Input 占满 header 高度，只有后添加才能位于其上层
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(DRAG_BAR_HEIGHT))
                    .cursor_grab()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        start_window_drag(window);
                    }),
            )
            .into_any_element()
    }

    fn render_footer(&self, total: usize, visible: usize) -> gpui_kit::AnyElement {
        let status = if total == 0 {
            "就绪".to_string()
        } else if total > visible {
            format!("{} 个结果 · 滚动查看更多", total)
        } else {
            format!("{} 个结果", total)
        };

        h_flex()
            .h(px(FOOTER_HEIGHT))
            .w_full()
            .px(px(16.0))
            .items_center()
            // 不再叠加独立底色，让卡片渐变连贯到圆角底部
            .border_t_1()
            .border_color(rgb(COLOR_BORDER).opacity(0.55))
            // 状态栏没有点击/输入语义，整块都可以用来拖动窗口
            .cursor_grab()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                start_window_drag(window);
            })
            .child(
                // 与输入文字、结果行图标共用同一左边距（16px）
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(COLOR_MUTED))
                    .child(status),
            )
            .into_any_element()
    }

    fn render_empty_state(&self, query: &str) -> gpui_kit::AnyElement {
        // 输入为空时保持面板简洁；有查询但无结果时给一行轻量反馈。
        if query.trim().is_empty() {
            return div().into_any_element();
        }

        let label = if self.loading {
            "搜索中..."
        } else {
            "没有匹配结果"
        };

        h_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(COLOR_MUTED))
                    .child(label),
            )
            .into_any_element()
    }
}

impl Render for LauncherView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (width, height) = self.desired_size(window, cx);
        if self.last_size != Some((width, height)) {
            self.last_size = Some((width, height));
            cx.defer_in(window, move |this, window, _cx| {
                this.apply_geometry(window, width, height);
            });
        }

        let total_rows = self.results.len();
        let visible_rows = self.visible_row_count(window, cx);
        let list_height = visible_rows as f32 * ROW_HEIGHT;
        let selected_index = self.selected_index;
        let results = self.results.clone();
        let entity = cx.entity();
        // 图标按逻辑 30px 换算到物理像素，保证高 DPI 下取到足够大的源图
        let icon_px = (ICON_LOGICAL_SIZE * window.scale_factor()).ceil() as u32;
        let scroll_handle = self.scroll_handle.clone();
        let query = self.input.read(cx).value().to_string();

        let body = if total_rows == 0 {
            if query.trim().is_empty() {
                div().into_any_element()
            } else {
                div()
                    .h(px(EMPTY_STATE_HEIGHT))
                    .w_full()
                    .child(self.render_empty_state(&query))
                    .into_any_element()
            }
        } else {
            let list = uniform_list(
                "launcher-results",
                total_rows,
                move |range, _window, _cx| {
                    range
                        .map(|index| {
                            render_result_row(
                                &results[index],
                                index,
                                index == selected_index,
                                entity.clone(),
                                icon_px,
                            )
                        })
                        .collect::<Vec<_>>()
                },
            )
            .h(px(list_height))
            .w_full()
            .scrollbar_width(px(5.0))
            .track_scroll(&scroll_handle);

            div()
                .w_full()
                .px(px(LIST_PADDING))
                .py(px(LIST_PADDING))
                .child(list)
                .into_any_element()
        };

        // 窗口本身是矩形，Windows 会沿矩形绘制阴影；面板若做圆角，四角外侧必然
        // 透出方框轮廓形成色差，因此这里直接用直角，让面板与客户区严格重合。
        let card = v_flex()
            .size_full()
            .bg(linear_gradient(
                160.0,
                linear_color_stop(rgb(COLOR_CARD_TOP), 0.0),
                linear_color_stop(rgb(COLOR_CARD_BOTTOM), 1.0),
            ))
            .border_1()
            .border_color(rgb(COLOR_BORDER).opacity(0.85))
            .overflow_hidden()
            .child(self.render_header(cx))
            .child(
                div()
                    .h(px(DIVIDER_HEIGHT))
                    .w_full()
                    .bg(rgb(COLOR_BORDER).opacity(0.65)),
            )
            .child(body)
            .child(self.render_footer(total_rows, visible_rows));

        let root = div()
            .size_full()
            .p(px(WINDOW_PADDING))
            .capture_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::on_complete_selected))
            .child(card);

        let Some(menu) = self.context_menu.as_ref() else {
            return root;
        };

        // 菜单贴着鼠标显示，并夹在窗口内避免溢出
        let menu_height = menu.items.len() as f32 * MENU_ITEM_HEIGHT + MENU_PADDING * 2.0;
        let menu_x = menu.x.clamp(8.0, (width - MENU_WIDTH - 8.0).max(8.0));
        let menu_y = menu.y.clamp(8.0, (height - menu_height - 8.0).max(8.0));

        let entity = cx.entity();
        let selected = menu.selected;
        let entries: Vec<gpui_kit::AnyElement> = menu
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let active = index == selected;
                let action_id = item.id.clone();
                let entity = entity.clone();
                div()
                    .id(("context-menu-item", index))
                    .h(px(MENU_ITEM_HEIGHT))
                    .w_full()
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .text_size(px(12.5))
                    .text_color(if active {
                        rgb(COLOR_TEXT_BRIGHT)
                    } else {
                        rgb(COLOR_TEXT)
                    })
                    .when(active, |this| this.bg(rgb(COLOR_ACCENT).opacity(0.22)))
                    .when(!active, |this| {
                        this.hover(|style| style.bg(rgb(COLOR_HOVER)))
                    })
                    .cursor_pointer()
                    .child(item.title.clone())
                    .on_click(move |_, _window, cx| {
                        let action_id = action_id.clone();
                        entity.update(cx, |this, cx| this.run_menu_action(action_id, cx));
                    })
                    .into_any_element()
            })
            .collect();

        let (rect_x, rect_y, rect_w, rect_h) = (menu_x, menu_y, MENU_WIDTH, menu_height);

        root.child(
            div()
                .absolute()
                .inset_0()
                // 菜单打开时拦住所有鼠标事件：否则点击菜单项时，位于其下方同一坐标的
                // 结果行会一并收到 click，导致菜单动作与 on_select 同时触发。
                .occlude()
                // 点击菜单之外关闭；落在菜单矩形内则放行给菜单项
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        let x = event.position.x.as_f32();
                        let y = event.position.y.as_f32();
                        let inside = x >= rect_x
                            && x <= rect_x + rect_w
                            && y >= rect_y
                            && y <= rect_y + rect_h;
                        if !inside {
                            this.close_menu(cx);
                        }
                    }),
                )
                .child(
                    v_flex()
                        .absolute()
                        .left(px(menu_x))
                        .top(px(menu_y))
                        .w(px(MENU_WIDTH))
                        .p(px(MENU_PADDING))
                        .gap(px(1.0))
                        .bg(rgb(COLOR_CARD_TOP))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(rgb(COLOR_BORDER))
                        .children(entries),
                ),
        )
    }
}

fn render_result_row(
    item: &SearchResultItem,
    index: usize,
    selected: bool,
    entity: Entity<LauncherView>,
    icon_px: u32,
) -> gpui_kit::AnyElement {
    let (badge_bg, badge_fg) = badge_colors(item);
    let title_color = if selected {
        rgb(COLOR_TEXT_BRIGHT)
    } else {
        rgb(COLOR_TEXT)
    };
    let subtitle_color = if selected {
        rgb(COLOR_MUTED_BRIGHT)
    } else {
        rgb(COLOR_MUTED)
    };

    div()
        .h(px(ROW_HEIGHT))
        .w_full()
        .py(px(3.0))
        .child(
            h_flex()
                .id(("result-row", index))
                .h(px(ROW_INNER_HEIGHT))
                .w_full()
                .px(px(10.0))
                .gap(px(10.0))
                .items_center()
                .rounded(px(9.0))
                .border_1()
                .border_color(if selected {
                    rgb(COLOR_ACCENT).opacity(0.22)
                } else {
                    rgb(0x000000).opacity(0.0)
                })
                .cursor_pointer()
                .when(selected, |this| {
                    this.bg(linear_gradient(
                        90.0,
                        linear_color_stop(rgb(COLOR_ACCENT).opacity(0.17), 0.0),
                        linear_color_stop(rgb(COLOR_ACCENT_2).opacity(0.05), 1.0),
                    ))
                })
                .when(!selected, |this| {
                    this.hover(|style| style.bg(rgb(COLOR_HOVER)))
                })
                .on_click({
                    let entity = entity.clone();
                    move |_, window, cx| {
                        entity.update(cx, |this, cx| {
                            this.selected_index = index;
                            this.activate_selected(window, cx);
                        });
                    }
                })
                .on_mouse_down(MouseButton::Right, {
                    let entity = entity.clone();
                    move |event, _window, cx| {
                        let x = event.position.x.as_f32();
                        let y = event.position.y.as_f32();
                        entity.update(cx, |this, cx| this.open_context_menu(index, x, y, cx));
                    }
                })
                .child(render_result_icon(item, icon_px))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.0))
                        .child(
                            div()
                                .line_height(px(18.0))
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(title_color)
                                .truncate()
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .line_height(px(14.0))
                                .text_size(px(11.0))
                                .text_color(subtitle_color)
                                .truncate()
                                .child(item.subtitle.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .h(px(20.0))
                        .px(px(8.0))
                        .rounded(px(999.0))
                        .bg(badge_bg)
                        .flex()
                        .items_center()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(badge_fg)
                        .child(item.badge.clone()),
                ),
        )
        .into_any_element()
}

fn render_result_icon(item: &SearchResultItem, icon_px: u32) -> gpui_kit::AnyElement {
    let icon_slot = div()
        .flex_shrink_0()
        .size(px(ICON_LOGICAL_SIZE))
        .flex()
        .items_center()
        .justify_center();

    // 渲染线程只查缓存；未命中时画占位并交给后台提取，绝不在帧内做 Shell/GDI 调用
    if let Some(image) = try_get_icon(&item.icon_path, icon_px) {
        return icon_slot
            .child(img(image).size(px(ICON_LOGICAL_SIZE)))
            .into_any_element();
    }
    request_icon(&item.icon_path, icon_px, true);

    let (foreground, icon) = match &item.kind {
        SearchResultKind::App(_) => (rgb(COLOR_APP_BADGE), IconName::LayoutDashboard),
        SearchResultKind::Plugin { .. }
            if item.icon_path == "folder" || item.icon_path == "dir" =>
        {
            (rgb(COLOR_FOLDER_BADGE), IconName::Folder)
        }
        SearchResultKind::Plugin { .. } => (rgb(COLOR_PLUGIN_BADGE), IconName::File),
    };

    icon_slot
        .child(Icon::new(icon).size(px(20.0)).text_color(foreground))
        .into_any_element()
}

fn badge_colors(item: &SearchResultItem) -> (Rgba, Rgba) {
    match &item.kind {
        SearchResultKind::App(_) => (rgb(COLOR_ACCENT).opacity(0.14), rgb(COLOR_APP_BADGE)),
        SearchResultKind::Plugin { .. }
            if item.badge == "文件夹" || item.icon_path == "folder" || item.icon_path == "dir" =>
        {
            (
                rgb(COLOR_FOLDER_BADGE).opacity(0.13),
                rgb(COLOR_FOLDER_BADGE),
            )
        }
        SearchResultKind::Plugin { .. } => (
            rgb(COLOR_PLUGIN_BADGE).opacity(0.13),
            rgb(COLOR_PLUGIN_BADGE),
        ),
    }
}

fn collect_prefixes(manager: &PluginManager) -> Vec<(String, String, String)> {
    manager
        .plugins
        .iter()
        .map(|plugin| {
            (
                plugin.id.clone(),
                plugin.name.clone(),
                plugin.prefix.clone(),
            )
        })
        .collect()
}

fn extract_plugin_prefixes(
    configs: &std::collections::HashMap<String, crate::config::PluginConfig>,
) -> Vec<(String, String, String)> {
    let mut list = Vec::new();
    for (id, cfg) in configs {
        if !cfg.enabled {
            continue;
        }

        // config 未显式指定 name/prefix 时，用隔离 QuickJS Context 执行插件模块读取 metadata
        let meta = if cfg.prefix.is_empty() || cfg.name.is_empty() {
            let dir = crate::plugin::resolve_plugin_dir(&cfg.get_path(id));
            crate::plugin::meta::parse_plugin_metadata(&dir).ok()
        } else {
            None
        };
        let (name, prefix) =
            crate::plugin::meta::merge_plugin_info(id, &cfg.name, &cfg.prefix, meta.as_ref());

        if !prefix.is_empty() {
            list.push((id.clone(), name, prefix));
        }
    }
    list.sort_by(|a, b| b.2.len().cmp(&a.2.len()));
    list
}

unsafe fn position_window(hwnd: HWND, width: f32, height: f32) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let scale = dpi / 96.0;
        let physical_width = (width * scale).round() as i32;
        let physical_height = (height * scale).round() as i32;

        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        let (left, top, right, bottom) = if GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            (
                monitor_info.rcWork.left,
                monitor_info.rcWork.top,
                monitor_info.rcWork.right,
                monitor_info.rcWork.bottom,
            )
        } else {
            (
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
            )
        };

        // GPUI 的 resize 会把内容尺寸换算成包含 DWM 隐形边框的外框尺寸，
        // 这里保持一致，避免 SetWindowPos 直接按内容尺寸设置导致内容被裁剪。
        let mut window_rect = RECT::default();
        let mut client_rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut window_rect);
        let _ = GetClientRect(hwnd, &mut client_rect);
        let border_width =
            (window_rect.right - window_rect.left) - (client_rect.right - client_rect.left);
        let border_height =
            (window_rect.bottom - window_rect.top) - (client_rect.bottom - client_rect.top);

        let outer_width = physical_width + border_width.max(0);
        let outer_height = physical_height + border_height.max(0);

        // 记忆位置优先：窗口外框左上角，夹到该点所在显示器的工作区内，
        // 避免拖动后拔掉副屏或改分辨率导致窗口跑到屏幕之外。
        let remembered = if REMEMBER_POSITION.load(Ordering::Relaxed) {
            *last_window_pos().lock()
        } else {
            None
        };

        let (x, y) = match remembered {
            Some((rx, ry)) => {
                let monitor = MonitorFromPoint(
                    windows::Win32::Foundation::POINT { x: rx, y: ry },
                    MONITOR_DEFAULTTONEAREST,
                );
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let (wl, wt, wr, wb) = if GetMonitorInfoW(monitor, &mut info).as_bool() {
                    (
                        info.rcWork.left,
                        info.rcWork.top,
                        info.rcWork.right,
                        info.rcWork.bottom,
                    )
                } else {
                    (left, top, right, bottom)
                };
                let max_x = (wr - outer_width).max(wl);
                let max_y = (wb - outer_height).max(wt);
                (rx.clamp(wl, max_x), ry.clamp(wt, max_y))
            }
            None => (
                left + (right - left - outer_width) / 2,
                top + ((bottom - top) as f32 * 0.22) as i32,
            ),
        };

        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            outer_width,
            outer_height,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

fn configure_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.foreground = rgb(0xF4F4F5).into();
    theme.muted_foreground = rgb(COLOR_MUTED).into();
    theme.caret = rgb(COLOR_ACCENT).into();
    theme.selection = rgb(COLOR_ACCENT).opacity(0.25).into();
    theme.background = rgb(COLOR_CARD_BOTTOM).into();
    theme.border = rgb(COLOR_BORDER).into();
    theme.input = rgb(COLOR_BORDER).into();
    theme.radius = px(8.0);
    theme.focus_ring = false;

    // 通过 update 同步到输入框使用的 Base 主题。隐藏窗口的 blur 事件可能
    // 延后到下一帧才派发，用空闲超时兜底，避免光标定时器无限续期。
    Theme::update(cx, |theme| {
        theme.cursor_blink =
            gpui_kit::base::input::CursorBlink::blinking(Duration::from_millis(500))
                .with_idle_timeout(Duration::from_secs(3));
    });
}

fn launcher_window_options() -> WindowOptions {
    WindowOptions {
        // 先以 1x1 透明窗口创建并立即隐藏，避免 GPUI 延迟应用初始 placement 时覆盖动态尺寸。
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1.0), px(1.0)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some("OneLauncher".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

fn settings_window_options() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(160.0), px(100.0)),
            size: size(px(900.0), px(640.0)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some("OneLauncher 设置".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_resizable: true,
        is_minimizable: true,
        window_background: WindowBackgroundAppearance::Opaque,
        window_min_size: Some(size(px(720.0), px(480.0))),
        ..Default::default()
    }
}

fn setup_tray_host(hotkey: &str) -> Result<(), String> {
    unsafe {
        let hinstance =
            GetModuleHandleW(None).map_err(|err| format!("获取模块句柄失败: {}", err))?;
        let class_name = HSTRING::from(TRAY_HOST_CLASS_NAME);
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(tray_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&window_class);

        let window_name = HSTRING::from("OneLauncher Tray Host");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_name.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
        .map_err(|err| format!("创建托盘宿主窗口失败: {}", err))?;

        TRAY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);

        let tray = TrayIcon::create(hwnd)?;
        *TRAY_ICON.get_or_init(|| Mutex::new(None)).lock() = Some(tray);

        register_global_hotkey(hwnd, hotkey)?;
        Ok(())
    }
}

fn should_auto_hide() -> bool {
    if !LAUNCHER_VISIBLE.load(Ordering::Relaxed) || !HIDE_ON_BLUR.load(Ordering::Relaxed) {
        return false;
    }

    let launcher = LAUNCHER_HWND.load(Ordering::Relaxed);
    if launcher == 0 {
        return false;
    }

    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        return false;
    }

    // 输入法候选窗、工具提示等可能属于启动器的子窗口，不应触发失焦隐藏。
    let root = unsafe { GetAncestor(foreground, GA_ROOT) };
    if root.0 as isize == launcher {
        LAUNCHER_WAS_FOREGROUND.store(true, Ordering::Relaxed);
        return false;
    }

    // 窗口可能因 Windows 前台锁尚未激活；在真正获得过一次前台焦点前不自动隐藏。
    if !LAUNCHER_WAS_FOREGROUND.load(Ordering::Relaxed) {
        return false;
    }

    if let Some(last_shown) = *last_shown_at().lock() {
        if last_shown.elapsed() < Duration::from_millis(250) {
            return false;
        }
    }

    true
}

fn wake_blur_watcher() {
    if let Some(watcher) = BLUR_WATCHER.get() {
        watcher.unpark();
    }
}

/// 独立线程检测前台窗口变化，避免 WM_TIMER 在 GPUI 高频消息队列中饥饿。
fn start_blur_watcher() {
    let watcher = std::thread::Builder::new()
        .name("OneLauncher-BlurWatcher".to_string())
        .spawn(|| {
            loop {
                // 隐藏或禁用失焦隐藏时完全阻塞。unpark 保留唤醒令牌，
                // 即使 show / 配置重载发生在 park 之前，也不会丢失唤醒。
                while !LAUNCHER_VISIBLE.load(Ordering::Relaxed)
                    || !HIDE_ON_BLUR.load(Ordering::Relaxed)
                {
                    std::thread::park();
                }
                std::thread::sleep(Duration::from_millis(80));
                if should_auto_hide() {
                    info!("启动器失去焦点，自动隐藏");
                    send_ui_event(UiEvent::Hide);
                }
            }
        })
        .expect("创建失焦检测线程失败");
    let _ = BLUR_WATCHER.set(watcher.thread().clone());
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY => {
                send_ui_event(UiEvent::Toggle);
                LRESULT(0)
            }
            WM_TRAYICON => {
                let event = (lparam.0 & 0xFFFF) as u32;
                match event {
                    WM_LBUTTONUP => send_ui_event(UiEvent::Toggle),
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        if let Some(tray) = TRAY_ICON.get() {
                            if let Some(tray) = tray.lock().as_ref() {
                                tray.show_context_menu();
                            }
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let command = (wparam.0 & 0xFFFF) as usize;
                match command {
                    ID_TRAY_SETTINGS => send_ui_event(UiEvent::OpenSettings),
                    ID_TRAY_EDIT_CONFIG => send_ui_event(UiEvent::EditConfig),
                    ID_TRAY_RELOAD_CONFIG => send_ui_event(UiEvent::ReloadConfig),
                    ID_TRAY_EXIT => send_ui_event(UiEvent::Exit),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_APP_RELOAD_HOTKEY => {
                let hotkey = hotkey_text().lock().clone();
                if let Err(err) = register_global_hotkey(hwnd, &hotkey) {
                    warn!("重新注册全局热键失败: {}", err);
                }
                LRESULT(0)
            }
            WM_APP_POSITION => {
                let launcher = LAUNCHER_HWND.load(Ordering::Relaxed);
                if launcher != 0 {
                    position_window(HWND(launcher as *mut _), wparam.0 as f32, lparam.0 as f32);
                }
                LRESULT(0)
            }
            WM_APP_SHOW => {
                let launcher = LAUNCHER_HWND.load(Ordering::Relaxed);
                if launcher != 0 {
                    let launcher = HWND(launcher as *mut _);
                    let _ = ShowWindow(launcher, SW_SHOW);
                    let _ = SetForegroundWindow(launcher);
                }
                LRESULT(0)
            }
            WM_APP_HIDE => {
                let launcher = LAUNCHER_HWND.load(Ordering::Relaxed);
                if launcher != 0 {
                    let _ = ShowWindow(HWND(launcher as *mut _), SW_HIDE);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 构建并运行启动器主窗口与 GPUI 事件循环
pub fn run_launcher(config_mgr: ConfigManager, app_indexer: AppIndexManager) -> Result<(), String> {
    let (ui_tx, ui_rx) = async_channel::unbounded::<UiEvent>();
    let _ = UI_TX.set(ui_tx);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            configure_theme(cx);
            // Tab 默认会被 GPUI 用于焦点遍历，先绑定到补全 Action 才能拿到按键
            cx.bind_keys([gpui_kit::KeyBinding::new("tab", CompleteSelected, None)]);

            let cfg = config_mgr.get();
            HIDE_ON_BLUR.store(cfg.general.hide_on_blur, Ordering::Relaxed);
            *hotkey_text().lock() = cfg.general.hotkey.clone();

            if let Err(err) = setup_tray_host(&cfg.general.hotkey) {
                warn!("初始化托盘 / 全局热键失败: {}", err);
            }

            let (tx_response, rx_response) = async_channel::unbounded::<PluginWorkerResponse>();

            let (window_handle, view) =
                match gpui_kit::open_window(launcher_window_options(), cx, |window, cx| {
                    // 启动后常驻托盘，首次显示前不启动输入框的光标闪烁。
                    cx.new(|cx| {
                        LauncherView::new(
                            window,
                            cx,
                            config_mgr.clone(),
                            app_indexer.clone(),
                            tx_response.clone(),
                        )
                    })
                }) {
                    Ok(result) => result,
                    Err(err) => {
                        tracing::error!("创建启动器窗口失败: {}", err);
                        cx.quit();
                        return;
                    }
                };

            let _ = window_handle.update(cx, |_, window, _| {
                if let Some(hwnd) = hwnd_of(window) {
                    configure_launcher_chrome(hwnd);
                    LAUNCHER_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
                }
            });
            LAUNCHER_VISIBLE.store(false, Ordering::Relaxed);
            post_to_tray(WM_APP_HIDE, 0, 0);
            start_blur_watcher();

            let _ = window_handle.update(cx, |_, window, cx| {
                view.update(cx, |this, cx| this.apply_geometry_now(window, cx));
            });

            let response_handle = window_handle;
            let response_view = view.clone();
            cx.spawn(async move |cx| {
                while let Ok(response) = rx_response.recv().await {
                    let _ = response_handle.update(cx, |_, window, cx| {
                        response_view
                            .update(cx, |this, cx| this.on_worker_response(response, window, cx));
                    });
                }
            })
            .detach();

            // 图标后台提取完成后重绘，渲染线程始终只读缓存
            let icon_handle = window_handle;
            let icon_view = view.clone();
            let icon_rx = icon_event_receiver();
            cx.spawn(async move |cx| {
                while icon_rx.recv().await.is_ok() {
                    let _ = icon_handle.update(cx, |_, _window, cx| {
                        icon_view.update(cx, |_, cx| cx.notify());
                    });
                }
            })
            .detach();

            let event_handle = window_handle;
            let event_view = view.clone();
            let ui_rx = ui_rx.clone();
            cx.spawn(async move |cx| {
                while let Ok(event) = ui_rx.recv().await {
                    let _ = event_handle.update(cx, |_, window, cx| {
                        event_view.update(cx, |this, cx| this.handle_ui_event(event, window, cx));
                    });
                }
            })
            .detach();
        });

    let tray = TRAY_HWND.load(Ordering::Relaxed);
    if tray != 0 {
        unregister_global_hotkey(HWND(tray as *mut _));
    }

    Ok(())
}
