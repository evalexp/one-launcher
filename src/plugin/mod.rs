pub mod dynamic_lib;
pub mod host_app;
pub mod host_debug;
pub mod host_env;
pub mod host_fs;
pub mod host_http;
pub mod host_memory;
pub mod host_process;
pub mod host_progress;
pub mod host_vm;
pub mod install;
pub mod meta;
pub mod model;

use crate::config::PluginConfig;
use crate::plugin::model::PluginMenuItem;
use dynamic_lib::{LoadedDynamicLibraries, bind_dynamic_libraries};
pub use model::PluginResultItem;
use rquickjs::{Context, Function, Module, Object, Runtime};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{error, info, warn};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR};

thread_local! {
    static CURRENT_PLUGIN_NAME: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub fn set_current_plugin(name: Option<String>) {
    CURRENT_PLUGIN_NAME.with(|cell| {
        *cell.borrow_mut() = name;
    });
}

pub fn get_current_plugin() -> Option<String> {
    CURRENT_PLUGIN_NAME.with(|cell| cell.borrow().clone())
}

pub struct PluginContextGuard;
impl Drop for PluginContextGuard {
    fn drop(&mut self) {
        set_current_plugin(None);
    }
}

pub fn enter_plugin_context(name: &str) -> PluginContextGuard {
    set_current_plugin(Some(name.to_string()));
    PluginContextGuard
}

pub fn format_plugin_msg(msg: &str) -> String {
    if let Some(name) = get_current_plugin() {
        format!("-[{}] {}", name, msg)
    } else {
        msg.to_string()
    }
}

/// 解析插件目录在磁盘上的实际路径（支持当前工作目录、可执行文件目录、系统 APPDATA 目录）
pub fn resolve_plugin_dir(path: &std::path::Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    // 1. 优先尝试当前工作目录
    if path.exists() {
        return path.to_path_buf();
    }
    // 2. 尝试可执行程序同级目录 (例如发布包结构)
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            let candidate = exe_dir.join(path);
            if candidate.exists() {
                return candidate;
            }
        }
    }
    // 3. 尝试系统数据目录 (%APPDATA%/OneLauncher)
    if let Some(app_data) = dirs::config_dir() {
        let candidate = app_data.join("OneLauncher").join(path);
        if candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

pub struct LoadedPlugin {
    pub id: String,
    pub name: String,
    pub prefix: String,
    /// 插件是否实现了 on_rclick（未实现的插件不显示右键菜单）
    pub has_rclick: bool,
    pub dir: PathBuf,
    /// 插件专属完全隔离的 QuickJS Context
    pub ctx: Context,
    pub merged_config: HashMap<String, toml::Value>,
    /// 插件加载的动态库句柄（与 PluginManager::dll_map 共享同一份引用）
    pub _dyn_libs: Arc<LoadedDynamicLibraries>,
}

pub struct PluginManager {
    pub plugins: Vec<LoadedPlugin>,
    /// 插件 id → 已加载 DLL 句柄映射表，卸载插件时用于显式释放对应句柄
    dll_map: HashMap<String, Arc<LoadedDynamicLibraries>>,
    _rt: Runtime,
}

impl Drop for PluginManager {
    fn drop(&mut self) {
        // 先释放插件 Context（可能引用 DLL 函数），再释放 DLL 句柄
        self.plugins.clear();
        self.dll_map.clear();
    }
}

/// 为插件 Context 注册全局 Rust Core 共享能力 (launcher API 网关与 console)
pub fn setup_shared_launcher_apis<'js>(
    ctx: &rquickjs::Ctx<'js>,
    hwnd: isize,
    config_path: PathBuf,
    plugin_dir: &std::path::Path,
) -> Result<Object<'js>, rquickjs::Error> {
    let launcher = Object::new(ctx.clone())?;
    let shell = Object::new(ctx.clone())?;
    let clipboard = Object::new(ctx.clone())?;

    // launcher.shell.open(path)
    let open_fn = Function::new(ctx.clone(), |path: String| {
        open_system_path(&path);
        Ok::<_, rquickjs::Error>(())
    })?;
    shell.set("open", open_fn)?;

    // 注册命令行与外部进程能力 (launcher.shell.exec / spawn 与 launcher.process，支持 sudo 提权与 batch_exec)
    let _ = host_process::register_process(ctx, &launcher, &shell, hwnd);
    launcher.set("shell", shell)?;

    // 注册原生文件系统操作能力 (launcher.fs)
    let _ = host_fs::register_fs(ctx, &launcher);

    // 注册 HTTP 网络请求能力 (launcher.http 与 fetch，基于 reqwest)
    let _ = host_http::register_http(ctx, &launcher);

    // 注册环境变量操作能力 (launcher.env)
    let _ = host_env::register_env(ctx, &launcher);

    // 注册应用生命周期与配置管理能力 (launcher.app)
    let _ = host_app::register_app(ctx, &launcher, hwnd, config_path);

    // 注册内存工具 (launcher.memory)：为原生函数分配输出缓冲区
    let _ = host_memory::register_memory(ctx, &launcher);

    // 注册调试能力 (launcher.debug)：内存/句柄/线程/运行时统计与 minidump 导出
    if let Ok(debug_obj) = Object::new(ctx.clone()) {
        let _ = host_debug::register_debug(ctx, &debug_obj, plugin_dir);
        let _ = launcher.set("debug", debug_obj);
    }

    // 注册进度展示能力 (launcher.progress 与 launcher.app.progress)
    if let Ok(app_obj) = launcher.get::<_, Object>("app") {
        let _ = host_progress::register_progress(ctx, &launcher, &app_obj);
    }

    // 注册虚拟机与隔离上下文能力 (launcher.create_context, launcher.eval_module)
    let _ = host_vm::register_vm(ctx, &launcher);

    // launcher.clipboard.write_text(text) / launcher.clipboard.write(text)
    let copy_fn = Function::new(ctx.clone(), |text: String| {
        set_clipboard_text(&text);
        Ok::<_, rquickjs::Error>(())
    })?;
    clipboard.set("write_text", copy_fn.clone())?;
    clipboard.set("write", copy_fn)?;
    launcher.set("clipboard", clipboard)?;

    // 注入核心 launcher.cache_icon(path_or_bytes)
    let p_dir = plugin_dir.to_path_buf();
    let cache_icon_fn = Function::new(ctx.clone(), move |val: rquickjs::Value| {
        // 1. 如果传入的是字符串，优先匹配内置预设矢量图标 ID
        if let Some(s) = val.as_string() {
            if let Ok(st) = s.to_string() {
                let lower = st.to_lowercase();
                match lower.as_str() {
                    "folder" | "dir" | "file" | "doc" | "error" | "success" | "warn"
                    | "warning" | "info" | "calc" | "terminal" | "cmd" | "settings" | "gear"
                    | "notepad" | "shield" | "key" => return Ok::<_, rquickjs::Error>(st),
                    _ => {}
                }
            }
        }

        // 2. 尝试从本地相对/绝对文件路径或内存字节提取并缓存
        let ref_id = match extract_icon_bytes(&val, &p_dir) {
            Some(bytes) => crate::ui::icon_extractor::cache_icon_from_bytes(&bytes)
                .unwrap_or_else(|| "file".to_string()),
            None => "file".to_string(),
        };
        Ok::<_, rquickjs::Error>(ref_id)
    })?;
    launcher.set("cache_icon", cache_icon_fn)?;

    // 注入全局 console 与 launcher.log
    let console = Object::new(ctx.clone())?;
    let log_obj = Object::new(ctx.clone())?;

    let log_info = Function::new(ctx.clone(), |msg: String| {
        tracing::info!("{}", format_plugin_msg(&msg));
        Ok::<_, rquickjs::Error>(())
    })?;
    let log_warn = Function::new(ctx.clone(), |msg: String| {
        tracing::warn!("{}", format_plugin_msg(&msg));
        Ok::<_, rquickjs::Error>(())
    })?;
    let log_error = Function::new(ctx.clone(), |msg: String| {
        tracing::error!("{}", format_plugin_msg(&msg));
        Ok::<_, rquickjs::Error>(())
    })?;
    let log_debug = Function::new(ctx.clone(), |msg: String| {
        tracing::debug!("{}", format_plugin_msg(&msg));
        Ok::<_, rquickjs::Error>(())
    })?;

    console.set("log", log_info.clone())?;
    console.set("info", log_info.clone())?;
    console.set("warn", log_warn.clone())?;
    console.set("error", log_error.clone())?;
    console.set("debug", log_debug.clone())?;

    log_obj.set("info", log_info)?;
    log_obj.set("warn", log_warn)?;
    log_obj.set("error", log_error)?;
    log_obj.set("debug", log_debug)?;

    launcher.set("log", log_obj)?;
    ctx.globals().set("launcher", launcher.clone())?;
    ctx.globals().set("console", console)?;

    Ok(launcher)
}

impl PluginManager {
    pub fn get_plugin_name(&self, plugin_id: &str) -> String {
        self.plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| plugin_id.to_string())
    }

    /// 扫描并初始化所有在配置文件中启用的插件（默认无宿主窗口绑定）
    pub fn init(configs: &HashMap<String, PluginConfig>) -> Self {
        let config_path = crate::config::ConfigManager::detect_config_path();
        Self::init_with_host(configs, 0, Some(config_path))
    }

    /// 扫描并初始化插件，每个插件拥有独立隔离的 QuickJS Context
    pub fn init_with_host(
        configs: &HashMap<String, PluginConfig>,
        hwnd: isize,
        config_path_opt: Option<PathBuf>,
    ) -> Self {
        let config_path =
            config_path_opt.unwrap_or_else(crate::config::ConfigManager::detect_config_path);
        if let Ok(app_cfg) = crate::config::ConfigManager::read_config_from_file(&config_path) {
            host_http::set_global_proxy(app_cfg.network.get_effective_proxy().map(str::to_string));
        }
        let rt = Runtime::new().expect("初始化 QuickJS Runtime 失败");
        let mut loaded = Vec::new();
        let mut dll_map: HashMap<String, Arc<LoadedDynamicLibraries>> = HashMap::new();

        for (id, cfg) in configs {
            if !cfg.enabled {
                continue;
            }

            let plugin_dir = resolve_plugin_dir(&cfg.get_path(id));
            let entry_file = plugin_dir.join(&cfg.entry);

            if !entry_file.exists() {
                warn!(
                    "插件 [{}] 入口文件不存在: {}，跳过加载",
                    id,
                    entry_file.display()
                );
                continue;
            }

            let code = match std::fs::read_to_string(&entry_file) {
                Ok(c) => c,
                Err(e) => {
                    warn!("读取插件脚本 {} 失败: {}", entry_file.display(), e);
                    continue;
                }
            };

            // 为每个插件初始化独立隔离的 QuickJS Context
            let plugin_ctx = match Context::full(&rt) {
                Ok(c) => c,
                Err(e) => {
                    error!("创建插件 [{}] 的独立 Context 失败: {}", id, e);
                    continue;
                }
            };

            let plugin_id = id.clone();
            let cfg_prefix = cfg.prefix.clone();
            let cfg_name = cfg.name.clone();
            let config_path_clone = config_path.clone();

            let load_res: Result<LoadedPlugin, String> = plugin_ctx.with(|ctx| {
                // 1. 注入全局共享的 Rust Core API (launcher)
                let launcher =
                    setup_shared_launcher_apis(&ctx, hwnd, config_path_clone, &plugin_dir)
                        .map_err(|e| format!("初始化 launcher API 失败: {}", e))?;

                // 2. 声明并评估 ES 模块
                let module = match Module::declare(ctx.clone(), plugin_id.clone(), code) {
                    Ok(m) => match m.eval() {
                        Ok((mod_eval, _)) => mod_eval,
                        Err(e) => return Err(format!("插件模块 eval 失败: {}", e)),
                    },
                    Err(e) => return Err(format!("插件模块 declare 失败: {}", e)),
                };

                // 3. 读取 metadata 对象并解析绑定原生动态库
                let (dyn_libs, default_cfg_opt, meta_name_opt, meta_prefix_opt) =
                    match module.get::<_, Object>("metadata") {
                        Ok(meta) => {
                            let libs = bind_dynamic_libraries(&ctx, &meta, &plugin_dir)?;
                            let def_cfg = meta.get::<_, Object>("default_config").ok();
                            let m_name = meta.get::<_, String>("name").ok();
                            let m_prefix = meta.get::<_, String>("prefix").ok();
                            (Arc::new(libs), def_cfg, m_name, m_prefix)
                        }
                        Err(_) => {
                            return Err(format!("插件 [{}] 必须导出 metadata 元信息对象", id));
                        }
                    };

                let final_name = if !cfg_name.is_empty() {
                    cfg_name
                } else if let Some(m_name) = meta_name_opt {
                    m_name
                } else {
                    plugin_id.clone()
                };

                let final_prefix = if !cfg_prefix.is_empty() {
                    cfg_prefix
                } else if let Some(m_prefix) = meta_prefix_opt {
                    m_prefix
                } else {
                    String::new()
                };

                let _guard = enter_plugin_context(&final_name);

                // 4. 构建合并配置
                let config_obj = Object::new(ctx.clone()).unwrap();
                let mut merged_config = HashMap::new();
                if let Some(def_cfg) = default_cfg_opt {
                    for key_res in def_cfg.keys::<String>() {
                        if let Ok(k) = key_res {
                            if let Ok(val) = def_cfg.get::<_, rquickjs::Value>(&k) {
                                if let Some(i) = val.as_int() {
                                    merged_config.insert(k.clone(), toml::Value::Integer(i as i64));
                                    let _ = config_obj.set(k.as_str(), i);
                                } else if let Some(b) = val.as_bool() {
                                    merged_config.insert(k.clone(), toml::Value::Boolean(b));
                                    let _ = config_obj.set(k.as_str(), b);
                                } else if let Some(f) = val.as_float() {
                                    merged_config.insert(k.clone(), toml::Value::Float(f));
                                    let _ = config_obj.set(k.as_str(), f);
                                } else if let Some(s) = val.as_string() {
                                    if let Ok(st) = s.to_string() {
                                        merged_config
                                            .insert(k.clone(), toml::Value::String(st.clone()));
                                        let _ = config_obj.set(k.as_str(), st);
                                    }
                                }
                            }
                        }
                    }
                }
                for (k, v) in &cfg.config {
                    merged_config.insert(k.clone(), v.clone());
                    match v {
                        toml::Value::Integer(i) => {
                            let _ = config_obj.set(k.as_str(), *i);
                        }
                        toml::Value::Boolean(b) => {
                            let _ = config_obj.set(k.as_str(), *b);
                        }
                        toml::Value::Float(f) => {
                            let _ = config_obj.set(k.as_str(), *f);
                        }
                        toml::Value::String(s) => {
                            let _ = config_obj.set(k.as_str(), s.as_str());
                        }
                        _ => {}
                    }
                }

                // 5. 构建插件专属上下文对象 (self / context / plugin)，完全隔离于该插件 Context
                let self_obj: Object = ctx
                    .eval(
                        r#"({
                            get_config() { return this.config; },
                            get_id() { return this.id; },
                            get_name() { return this.name; },
                            get_prefix() { return this.prefix; },
                            get_dir() { return this.dir; }
                        })"#,
                    )
                    .unwrap();

                let pdir_str = plugin_dir.to_string_lossy().to_string();
                self_obj.set("config", config_obj).unwrap();
                self_obj.set("id", plugin_id.clone()).unwrap();
                self_obj.set("name", final_name.clone()).unwrap();
                self_obj.set("prefix", final_prefix.clone()).unwrap();
                self_obj.set("dir", pdir_str.clone()).unwrap();
                self_obj.set("path", pdir_str).unwrap();

                // launcher 保持为纯净的共享 API 网关，不携带插件私有 config；插件自身私有环境仅挂载 self
                let _ = ctx.globals().set("launcher", launcher);
                let _ = ctx.globals().set("self", self_obj.clone());

                // 6. 执行插件 on_setup() 初始化生命周期 (严格无参调用)
                if let Ok(setup_fn) = module.get::<_, Function>("on_setup") {
                    if let Err(e) = setup_fn.call::<_, ()>(()) {
                        warn!("插件 [{}] 执行 on_setup 失败: {}", plugin_id, e);
                    } else {
                        info!("插件 [{}] 初始化就绪", plugin_id);
                    }
                }

                // 7. 校验并注册 on_query 与 on_select 函数
                let query_fn: Function = module
                    .get("on_query")
                    .map_err(|_| format!("插件 [{}] 缺少必需导出的 on_query(input) 函数", id))?;
                let _ = ctx.globals().set("__on_query", query_fn);

                let select_fn: Function = module
                    .get("on_select")
                    .map_err(|_| format!("插件 [{}] 缺少必需导出的 on_select(item) 函数", id))?;
                let _ = ctx.globals().set("__on_select", select_fn);

                // on_rclick 为可选能力：仅实现了该方法的插件才会显示右键菜单
                let has_rclick = if let Ok(rclick_fn) = module.get::<_, Function>("on_rclick") {
                    let _ = ctx.globals().set("__on_rclick", rclick_fn);
                    true
                } else {
                    false
                };

                // 菜单回调注册表：闭包形式的 action 保存在插件自己的 Context 内，
                // Rust 侧只持有可序列化的 id，避免跨 FFI 持久化 JS 函数。
                let _ = ctx.eval::<(), _>(
                    r#"
                    globalThis.__ol_menu_registry = Object.create(null);
                    globalThis.__ol_menu_collect = function (raw) {
                      const registry = globalThis.__ol_menu_registry;
                      for (const key of Object.keys(registry)) delete registry[key];
                      const out = [];
                      if (!Array.isArray(raw)) return out;
                      let seq = 0;
                      for (const entry of raw) {
                        if (!entry || typeof entry !== "object") continue;
                        const title = typeof entry.title === "string" ? entry.title : "";
                        if (!title) continue;
                        let id = typeof entry.id === "string" ? entry.id : "";
                        const action = entry.action;
                        if (typeof action === "function") {
                          id = id || ("__ol_action_" + (seq++));
                          registry[id] = action;
                        } else if (typeof action === "string" && !id) {
                          id = action;
                        }
                        if (!id) continue;
                        out.push({ id: String(id), title: title });
                      }
                      return out;
                    };
                    globalThis.__ol_menu_invoke = function (id) {
                      const registry = globalThis.__ol_menu_registry;
                      const fn = registry[id];
                      if (typeof fn === "function") {
                        delete registry[id];
                        return fn();
                      }
                      if (typeof globalThis.__ol_menu_on_select === "function") {
                        return globalThis.__ol_menu_on_select(
                          globalThis.__ol_menu_item,
                          id
                        );
                      }
                      return undefined;
                    };
                    "#,
                );
                if let Ok(menu_select_fn) = module.get::<_, Function>("on_menu_select") {
                    let _ = ctx.globals().set("__ol_menu_on_select", menu_select_fn);
                }

                info!("插件 [{}] 加载就绪，前缀 '{}'", id, final_prefix);

                Ok(LoadedPlugin {
                    id: plugin_id,
                    name: final_name,
                    prefix: final_prefix,
                    has_rclick,
                    dir: plugin_dir.clone(),
                    ctx: plugin_ctx.clone(),
                    merged_config,
                    _dyn_libs: dyn_libs.clone(),
                })
            });

            match load_res {
                Ok(plugin) => {
                    dll_map.insert(plugin.id.clone(), plugin._dyn_libs.clone());
                    loaded.push(plugin);
                }
                Err(err) => {
                    error!("加载插件 [{}] 失败: {}", id, err);
                }
            }
        }

        Self {
            _rt: rt,
            plugins: loaded,
            dll_map,
        }
    }

    /// 卸载指定插件：移除其 Context 并释放对应的 DLL 句柄。
    ///
    /// 先移除 `LoadedPlugin`（释放 QuickJS Context），再从 DLL 映射表移除句柄，
    /// 保证插件脚本不再引用 DLL 函数后再 `FreeLibrary`。
    pub fn unload_plugin(&mut self, plugin_id: &str) -> Result<(), String> {
        let libs = self.dll_map.remove(plugin_id);
        let plugin = self
            .plugins
            .iter()
            .position(|p| p.id == plugin_id)
            .map(|idx| self.plugins.remove(idx));
        if plugin.is_none() && libs.is_none() {
            return Err(format!("插件 [{}] 未加载", plugin_id));
        }
        drop(plugin);
        drop(libs);
        Ok(())
    }

    /// 匹配输入前缀，按最长前缀优先匹配已注册的插件
    pub fn match_prefix<'a>(&'a self, query: &'a str) -> Option<(&'a LoadedPlugin, &'a str)> {
        let trimmed = query.trim_start();
        let mut matched: Option<(&LoadedPlugin, &str)> = None;

        for plugin in &self.plugins {
            if !plugin.prefix.is_empty() && trimmed.starts_with(&plugin.prefix) {
                let remainder = trimmed[plugin.prefix.len()..].trim();
                if let Some((prev, _)) = matched {
                    if plugin.prefix.len() > prev.prefix.len() {
                        matched = Some((plugin, remainder));
                    }
                } else {
                    matched = Some((plugin, remainder));
                }
            }
        }

        matched
    }

    /// 向指定插件发起用户输入查询 (on_query)
    pub fn query(&self, plugin_id: &str, input: &str) -> Vec<PluginResultItem> {
        let plugin = match self.plugins.iter().find(|p| p.id == plugin_id) {
            Some(p) => p,
            None => return Vec::new(),
        };

        let _guard = enter_plugin_context(&plugin.name);
        plugin.ctx.with(|ctx| {
            tracing::debug!("向插件 [{}] 派发查询参数: '{}'", plugin_id, input);

            let query_fn: Function = match ctx.globals().get("__on_query") {
                Ok(f) => f,
                Err(e) => {
                    warn!("插件 [{}] 未找到 on_query 函数: {}", plugin_id, e);
                    return Vec::new();
                }
            };

            let res_val: rquickjs::Value = match query_fn.call((input,)) {
                Ok(v) => v,
                Err(e) => {
                    warn!("插件 [{}] 执行 on_query 出错: {}", plugin_id, e);
                    return Vec::new();
                }
            };

            if !res_val.is_array() {
                return Vec::new();
            }

            let array = res_val.into_array().unwrap();
            let mut items = Vec::new();

            for i in 0..array.len() {
                if let Ok(obj) = array.get::<Object>(i) {
                    let id: String = obj.get("id").unwrap_or_default();
                    let title: String = obj.get("title").unwrap_or_default();
                    let subtitle: String = obj.get("subtitle").unwrap_or_default();
                    let icon: String = obj.get("icon").unwrap_or_default();
                    let badge: String = obj.get("badge").unwrap_or_else(|_| plugin_id.to_string());

                    let payload_str = if let Ok(val) = obj.get::<_, rquickjs::Value>("payload") {
                        if let Some(s) = val.as_string() {
                            s.to_string().unwrap_or_default()
                        } else {
                            ctx.json_stringify(val)
                                .ok()
                                .flatten()
                                .and_then(|s| s.to_string().ok())
                                .unwrap_or_default()
                        }
                    } else {
                        String::new()
                    };

                    items.push(PluginResultItem {
                        id,
                        title,
                        subtitle,
                        icon,
                        badge,
                        payload: payload_str,
                    });
                }
            }

            tracing::debug!("插件 [{}] 查询完成，返回 {} 项结果", plugin_id, items.len());
            items
        })
    }

    /// 用户在列表中选中并确认某项条目时触发选择动作 (on_select)
    pub fn select(&self, plugin_id: &str, item_id: &str, payload: &str) {
        let plugin = match self.plugins.iter().find(|p| p.id == plugin_id) {
            Some(p) => p,
            None => {
                open_system_path(payload);
                return;
            }
        };

        let _guard = enter_plugin_context(&plugin.name);
        plugin.ctx.with(|ctx| {
            if let Ok(select_fn) = ctx.globals().get::<_, Function>("__on_select") {
                let item_obj = Object::new(ctx.clone()).unwrap();
                let _ = item_obj.set("id", item_id);
                let _ = item_obj.set("payload", js_value_from_payload(&ctx, payload));
                if let Err(e) = select_fn.call::<_, ()>((item_obj,)) {
                    warn!("插件 [{}] on_select 执行失败: {}", plugin_id, e);
                }
                return;
            }
            // 兜底默认执行动作 (打开路径)
            open_system_path(payload);
        });
    }

    /// 插件是否声明了右键菜单能力
    pub fn has_context_menu(&self, plugin_id: &str) -> bool {
        self.plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .map(|p| p.has_rclick)
            .unwrap_or(false)
    }

    /// 请求指定结果条目的右键菜单 (on_rclick)
    ///
    /// 菜单项中的闭包由插件 Context 内的注册表持有，这里只返回可序列化的 id 与标题。
    pub fn context_menu(
        &self,
        plugin_id: &str,
        item_id: &str,
        payload: &str,
    ) -> Vec<PluginMenuItem> {
        let plugin = match self.plugins.iter().find(|p| p.id == plugin_id) {
            Some(plugin) => plugin,
            None => return Vec::new(),
        };
        if !plugin.has_rclick {
            return Vec::new();
        }

        let _guard = enter_plugin_context(&plugin.name);
        plugin.ctx.with(|ctx| {
            let rclick_fn: Function = match ctx.globals().get("__on_rclick") {
                Ok(f) => f,
                Err(_) => return Vec::new(),
            };

            let item_obj = Object::new(ctx.clone()).unwrap();
            let _ = item_obj.set("id", item_id);
            let _ = item_obj.set("payload", js_value_from_payload(&ctx, payload));

            let raw: rquickjs::Value = match rclick_fn.call((item_obj,)) {
                Ok(v) => v,
                Err(e) => {
                    warn!("插件 [{}] on_rclick 执行失败: {}", plugin_id, e);
                    return Vec::new();
                }
            };

            // 交给插件 Context 内的收集器：抽取闭包到注册表并返回 {id,title} 数组
            let collect: Function = match ctx.globals().get("__ol_menu_collect") {
                Ok(f) => f,
                Err(_) => return Vec::new(),
            };
            let normalized: rquickjs::Value = match collect.call((raw,)) {
                Ok(v) => v,
                Err(e) => {
                    warn!("插件 [{}] 右键菜单解析失败: {}", plugin_id, e);
                    return Vec::new();
                }
            };

            let mut items = Vec::new();
            if let Some(array) = normalized.into_array() {
                for index in 0..array.len() {
                    if let Ok(obj) = array.get::<Object>(index) {
                        let title: String = obj.get("title").unwrap_or_default();
                        let id: String = obj.get("id").unwrap_or_default();
                        if title.is_empty() || id.is_empty() {
                            continue;
                        }
                        items.push(PluginMenuItem { id, title });
                    }
                }
            }
            items
        })
    }

    /// 执行用户在右键菜单中选中的动作
    pub fn menu_select(&self, plugin_id: &str, item_id: &str, payload: &str, action_id: &str) {
        let plugin = match self.plugins.iter().find(|p| p.id == plugin_id) {
            Some(plugin) => plugin,
            None => return,
        };

        let _guard = enter_plugin_context(&plugin.name);
        plugin.ctx.with(|ctx| {
            // 让 on_menu_select 能拿到被右键的原始条目
            let item_obj = Object::new(ctx.clone()).unwrap();
            let _ = item_obj.set("id", item_id);
            let _ = item_obj.set("payload", js_value_from_payload(&ctx, payload));
            let _ = ctx.globals().set("__ol_menu_item", item_obj);

            let invoke: Function = match ctx.globals().get("__ol_menu_invoke") {
                Ok(f) => f,
                Err(_) => return,
            };
            if let Err(e) = invoke.call::<_, ()>((action_id,)) {
                warn!("插件 [{}] 右键菜单动作执行失败: {}", plugin_id, e);
            }
        });
    }

    /// 关闭菜单时释放该插件注册的闭包与条目引用。
    ///
    /// 注册表本来会在下一次 `on_rclick` 时清空；显式清理让闭包生命周期与菜单一致，
    /// 用户右键一次后不再操作时也不会留下残影。
    pub fn menu_dismiss(&self, plugin_id: &str) {
        let Some(plugin) = self.plugins.iter().find(|p| p.id == plugin_id) else {
            return;
        };

        let _guard = enter_plugin_context(&plugin.name);
        plugin.ctx.with(|ctx| {
            let _ = ctx.eval::<(), _>(
                r#"
                globalThis.__ol_menu_registry = Object.create(null);
                delete globalThis.__ol_menu_item;
                "#,
            );
        });
    }
}

/// 把 payload 字符串解析成 JS 值：优先按 JSON 解析，失败则作为普通字符串
fn js_value_from_payload<'js>(ctx: &rquickjs::Ctx<'js>, payload: &str) -> rquickjs::Value<'js> {
    if let Ok(parsed) = ctx.json_parse(payload) {
        return parsed;
    }
    if let Ok(s) = rquickjs::String::from_str(ctx.clone(), payload) {
        return rquickjs::Value::from_string(s);
    }
    rquickjs::Value::new_null(ctx.clone())
}

/// 打开系统文件或调用默认关联程序
pub fn open_system_path(path: &str) {
    if path.is_empty() {
        return;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let op = HSTRING::from("open");
        let target = HSTRING::from(path);
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// 写入纯文本内容到 Windows 系统剪贴板
#[cfg(windows)]
pub fn set_clipboard_text(text: &str) -> bool {
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};

    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_count = utf16.len() * 2;
        if let Ok(hmem) = GlobalAlloc(GHND, byte_count) {
            let ptr = GlobalLock(hmem);
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr as *mut u16, utf16.len());
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(13, windows::Win32::Foundation::HANDLE(hmem.0));
            }
        }
        let _ = CloseClipboard();
        true
    }
}

#[cfg(not(windows))]
pub fn set_clipboard_text(_text: &str) -> bool {
    false
}

/// 从 QuickJS 值中安全提取图标二进制数据（支持 TypedArray、ArrayBuffer、数字数组、本地文件路径及字符串）
pub fn extract_icon_bytes<'js>(
    val: &rquickjs::Value<'js>,
    plugin_dir: &std::path::Path,
) -> Option<Vec<u8>> {
    if let Ok(typed) = rquickjs::TypedArray::<u8>::from_value(val.clone()) {
        return unsafe { typed.as_bytes() }.map(|b| b.to_vec());
    }
    if let Some(buf) = rquickjs::ArrayBuffer::from_value(val.clone()) {
        return unsafe { buf.as_bytes() }.map(|b| b.to_vec());
    }
    if let Some(arr) = val.as_array() {
        let mut bytes = Vec::with_capacity(arr.len());
        for i in 0..arr.len() {
            if let Ok(b) = arr.get::<u32>(i) {
                bytes.push(b as u8);
            } else {
                return None;
            }
        }
        return Some(bytes);
    }
    if let Some(s) = val.as_string() {
        if let Ok(st) = s.to_string() {
            let p = std::path::Path::new(&st);
            let target_path = if p.is_absolute() {
                p.to_path_buf()
            } else {
                plugin_dir.join(p)
            };
            if target_path.exists() && target_path.is_file() {
                if let Ok(file_bytes) = std::fs::read(&target_path) {
                    return Some(file_bytes);
                }
            }
            return None;
        }
    }
    None
}
