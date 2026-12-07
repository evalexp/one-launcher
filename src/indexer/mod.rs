pub mod matcher;
pub mod model;
pub mod pinyin_helper;
pub mod scanner;

pub use matcher::AppMatcher;
pub use model::AppItem;
pub use scanner::AppScanner;

use crate::config::AppsConfig;
use parking_lot::RwLock;
use std::sync::Arc;
use tracing::info;

/// 应用程序索引管理器
#[derive(Clone)]
pub struct AppIndexManager {
    apps: Arc<RwLock<Vec<AppItem>>>,
    matcher: Arc<AppMatcher>,
}

impl AppIndexManager {
    /// 创建并异步开始后台初始扫描
    pub fn new(config: &AppsConfig) -> Self {
        let initial_apps = AppScanner::scan_all(config);
        Self {
            apps: Arc::new(RwLock::new(initial_apps)),
            matcher: Arc::new(AppMatcher::new()),
        }
    }

    /// 重新扫描应用程序
    pub fn reload(&self, config: &AppsConfig) {
        let new_apps = AppScanner::scan_all(config);
        let mut lock = self.apps.write();
        *lock = new_apps;
    }

    /// 搜索匹配应用程序
    pub fn search(&self, query: &str, limit: usize) -> Vec<AppItem> {
        let apps = self.apps.read();
        self.matcher.match_apps(&apps, query, limit)
    }

    /// 所有已索引应用的图标引用（绝对路径），用于启动后预热图标缓存
    pub fn icon_refs(&self) -> Vec<String> {
        self.apps
            .read()
            .iter()
            .map(|app| app.path.to_string_lossy().to_string())
            .collect()
    }

    /// 异步启动应用：投递到常驻 Worker 线程串行执行，立即返回。
    ///
    /// 早期实现每次启动都新建一个线程并分离，连续启动时线程数会短暂堆积
    /// （每个线程保留独立的 2 MB 栈与一次 COM 初始化）。改为单个常驻 Worker 后，
    /// 线程数恒定，启动顺序也更可预测。
    pub fn launch_async(item: AppItem) {
        if launch_worker().send(item.clone()).is_ok() {
            return;
        }

        // 极端降级：Worker 意外退出（通道关闭）时退回一次性线程，保证仍能启动
        tracing::warn!("应用启动队列不可用，降级为一次性线程启动: {}", item.name);
        let _ = std::thread::Builder::new()
            .name("OneLauncher-AppLaunch-Fallback".to_string())
            .spawn(move || run_launch(&item));
    }

    /// 启动选定的应用程序（自包含 COM 生命周期，供 CLI / 同步调用方使用）
    ///
    /// 优先通过 Windows 桌面资源管理器 (IShellDispatch2) 跨进程创建；降级使用 ShellExecuteExW。
    pub fn launch(item: &AppItem) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Com::{
                COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
            };

            // CoInitializeEx 返回 S_OK/S_FALSE 时引用计数 +1，需要配对 CoUninitialize；
            // 返回 RPC_E_CHANGED_MODE 时 COM 仍可用，但不得反初始化。
            let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let result = Self::launch_on_com_thread(item);
            if initialized {
                CoUninitialize();
            }
            result
        }

        #[cfg(not(windows))]
        {
            Err("非 Windows 平台不支持该操作".to_string())
        }
    }

    /// 假定调用线程已完成 COM 初始化：常驻 Worker 复用同一次 STA，
    /// 避免每次启动都 CoInitializeEx/CoUninitialize（RPC 线程反复创建销毁）。
    fn launch_on_com_thread(item: &AppItem) -> Result<(), String> {
        info!("启动程序: {} ({:?})", item.name, item.path);

        #[cfg(windows)]
        {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance};
            use windows::Win32::UI::Shell::{
                IShellDispatch2, SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, Shell, ShellExecuteExW,
            };
            use windows::Win32::UI::WindowsAndMessaging::{
                ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL,
            };
            use windows::core::{BSTR, HSTRING, PCWSTR, VARIANT};

            // 错误模式由 main 在进程启动时统一设置（进程级状态），此处无需重复设置
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }

            let path_str = item.path.to_str().ok_or("路径包含无效字符")?;
            let dir_str = item.path.parent().and_then(|p| p.to_str()).unwrap_or("");

            // 1. 通过 Explorer COM 接口 (IShellDispatch2) 委托创建进程。
            // 所有调用均以 Result 包裹，任何 COM 失败都会安全降级到 ShellExecuteExW，
            // 避免异常在 UI 线程上传播。
            unsafe {
                let launched = (|| -> bool {
                    let Ok(dispatch) =
                        CoCreateInstance::<_, IShellDispatch2>(&Shell, None, CLSCTX_LOCAL_SERVER)
                    else {
                        return false;
                    };

                    // 自动化可选参数使用空 VARIANT（VT_EMPTY）而非空指针，
                    // 避免跨进程 Shell 反序列化可选参数时发生访问违例。
                    let file_bstr = BSTR::from(path_str);
                    let args_var = VARIANT::default();
                    let dir_var = if dir_str.is_empty() {
                        VARIANT::default()
                    } else {
                        VARIANT::from(dir_str)
                    };
                    let op_var = VARIANT::from("open");
                    let show_var = VARIANT::from(SW_SHOWNORMAL.0 as i32);

                    dispatch
                        .ShellExecute(
                            &file_bstr,
                            Some(&args_var),
                            Some(&dir_var),
                            Some(&op_var),
                            Some(&show_var),
                        )
                        .is_ok()
                })();

                if launched {
                    return Ok(());
                }
            }

            // 2. 降级使用 ShellExecuteExW
            unsafe {
                let path_h = HSTRING::from(path_str);
                let verb_open = HSTRING::from("open");
                let dir_h = if !dir_str.is_empty() {
                    Some(HSTRING::from(dir_str))
                } else {
                    None
                };

                let mut sei = SHELLEXECUTEINFOW {
                    cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                    fMask: SEE_MASK_FLAG_NO_UI,
                    hwnd: HWND::default(),
                    lpVerb: PCWSTR(verb_open.as_ptr()),
                    lpFile: PCWSTR(path_h.as_ptr()),
                    lpParameters: PCWSTR::null(),
                    lpDirectory: dir_h
                        .as_ref()
                        .map(|d| PCWSTR(d.as_ptr()))
                        .unwrap_or(PCWSTR::null()),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };

                if ShellExecuteExW(&mut sei).is_err() {
                    return Err("通过 ShellExecuteExW 唤起应用程序失败".to_string());
                }
            }

            Ok(())
        }

        #[cfg(not(windows))]
        {
            Err("非 Windows 平台不支持该操作".to_string())
        }
    }
}

/// 常驻的应用启动队列发送端
fn launch_worker() -> &'static crossbeam_channel::Sender<AppItem> {
    static LAUNCH_TX: std::sync::OnceLock<crossbeam_channel::Sender<AppItem>> =
        std::sync::OnceLock::new();

    LAUNCH_TX.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::unbounded::<AppItem>();
        let spawned = std::thread::Builder::new()
            .name("OneLauncher-AppLaunch".to_string())
            .spawn(move || {
                // 线程生命周期内只初始化一次 COM：STA 由该线程独占并复用
                #[cfg(windows)]
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                    );
                }

                // 串行处理启动请求：COM / Shell 调用不并发，避免同时初始化多个 STA
                while let Ok(app) = rx.recv() {
                    run_launch(&app);
                }
            });

        if let Err(err) = spawned {
            tracing::error!("创建应用启动 Worker 线程失败: {}", err);
        }
        tx
    })
}

/// 执行一次启动并记录结果，panic 不会终止 Worker 线程
fn run_launch(app: &AppItem) {
    let name = app.name.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        AppIndexManager::launch_on_com_thread(app)
    }));

    match outcome {
        Ok(Ok(())) => tracing::info!("已委托系统启动程序: {}", name),
        Ok(Err(err)) => tracing::warn!("启动程序失败: {} ({})", name, err),
        Err(_) => tracing::warn!("启动程序时发生异常，已忽略: {}", name),
    }
}
