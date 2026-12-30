pub mod migration;
pub mod model;
pub mod template;

pub use model::{
    AppConfig, AppearanceConfig, AppsConfig, GeneralConfig, LogConfig, NetworkConfig, PluginConfig,
};

use parking_lot::{Mutex, RwLock};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

#[cfg(windows)]
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
#[cfg(windows)]
use windows::core::{HSTRING, PCWSTR};

/// 本次启动发生的配置迁移，等日志系统就绪后再输出
enum MigrationReport {
    Outcome(migration::MigrationOutcome),
    Failed(String),
}

/// 配置管理器，管理全局配置的生命周期与手动重载
#[derive(Clone)]
pub struct ConfigManager {
    path: PathBuf,
    current: Arc<RwLock<AppConfig>>,
    pending_migration: Arc<Mutex<Option<MigrationReport>>>,
    /// 串行化所有对配置文件的读改写，避免保存与插件增删并发互相覆盖
    write_lock: Arc<Mutex<()>>,
}

impl ConfigManager {
    /// 初始化配置管理器：自动探测配置文件路径，必要时初始化默认模板，并加载配置
    pub fn init() -> Result<Self, String> {
        let path = Self::detect_config_path();
        Self::init_at(path)
    }

    /// 在指定路径初始化配置管理器（自动创建默认模板并执行迁移）
    pub fn init_at(path: PathBuf) -> Result<Self, String> {
        Self::ensure_file_exists(&path)?;

        // 迁移发生在日志系统初始化之前，结果先暂存，由 report_migration 输出
        let pending = run_migration(&path);

        let config = match Self::read_config_from_file(&path) {
            Ok(config) => config,
            Err(err) => {
                // 迁移已覆盖解析失败的情况，这里再兜底一次，保证程序不会因配置损坏而无法启动
                warn!("配置文件读取失败（{err}），备份后重建为默认配置");
                migration::recover_broken(&path)
                    .map_err(|err| format!("重建配置文件失败 ({path:?}): {err}"))?;
                Self::read_config_from_file(&path)?
            }
        };

        Ok(Self {
            path,
            current: Arc::new(RwLock::new(config)),
            pending_migration: Arc::new(Mutex::new(pending)),
            write_lock: Arc::new(Mutex::new(())),
        })
    }

    /// 输出本次启动的配置迁移结果，需在日志系统初始化之后调用
    pub fn report_migration(&self) {
        let Some(report) = self.pending_migration.lock().take() else {
            return;
        };
        match report {
            MigrationReport::Outcome(outcome) => log_migration_outcome(&outcome),
            MigrationReport::Failed(err) => {
                warn!("配置迁移失败，继续使用当前文件: {err}");
            }
        }
    }

    /// 获取当前生效的配置快照
    pub fn get(&self) -> AppConfig {
        self.current.read().clone()
    }

    /// 仅读取插件防抖间隔，避免热路径上克隆整个配置
    pub fn debounce_ms(&self) -> u32 {
        self.current.read().general.plugin_debounce_ms
    }

    /// 获取配置文件在磁盘上的绝对路径
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 将配置写回磁盘（就地更新，保留用户注释与格式）。
    ///
    /// 只负责落盘；调用方需随后触发一次重载（`UiEvent::ReloadConfig`）使新配置生效。
    pub fn save(&self, new_config: &AppConfig) -> Result<(), String> {
        let _guard = self.write_lock.lock();
        let content = fs::read_to_string(&self.path)
            .map_err(|e| format!("读取配置文件失败 ({:?}): {}", self.path, e))?;
        let mut doc = content
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| format!("解析配置文件失败: {}", e))?;

        let new_text = toml::to_string(new_config).map_err(|e| format!("序列化配置失败: {}", e))?;
        let new_doc = new_text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| format!("解析新配置失败: {}", e))?;

        apply_values(doc.as_table_mut(), new_doc.as_table());

        if let Some(item) = doc.as_table_mut().get_mut("config_version") {
            *item = toml_edit::value(migration::CONFIG_VERSION);
        }

        migration::write_atomic(&self.path, &doc.to_string())?;
        info!("配置已保存到磁盘: {:?}", self.path);
        Ok(())
    }

    /// 新增或更新插件配置段 `[plugins.<id>]`（enabled=true，写入 prefix/name/path）。
    ///
    /// 保留已有 `[plugins.<id>.config]` 子表与其他注释；只落盘，调用方随后触发重载。
    pub fn add_plugin(
        &self,
        id: &str,
        name: &str,
        prefix: &str,
        rel_path: &str,
    ) -> Result<(), String> {
        let _guard = self.write_lock.lock();
        let content = fs::read_to_string(&self.path)
            .map_err(|e| format!("读取配置文件失败 ({:?}): {}", self.path, e))?;
        let mut doc = content
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| format!("解析配置文件失败: {}", e))?;

        let root = doc.as_table_mut();
        if !root.contains_key("plugins") {
            root.insert(
                "plugins",
                toml_edit::Item::Table(toml_edit::Table::new()),
            );
        }
        let plugins = root
            .get_mut("plugins")
            .and_then(|item| item.as_table_mut())
            .ok_or_else(|| "配置文件中的 [plugins] 不是表".to_string())?;

        if !plugins.contains_key(id) {
            let mut table = toml_edit::Table::new();
            table.insert("enabled", toml_edit::value(true));
            table.insert("prefix", toml_edit::value(prefix));
            table.insert("name", toml_edit::value(name));
            table.insert("path", toml_edit::value(rel_path));
            plugins.insert(id, toml_edit::Item::Table(table));
        } else {
            let table = plugins
                .get_mut(id)
                .and_then(|item| item.as_table_mut())
                .ok_or_else(|| format!("[plugins.{id}] 不是表"))?;
            table.insert("enabled", toml_edit::value(true));
            table.insert("prefix", toml_edit::value(prefix));
            table.insert("name", toml_edit::value(name));
            table.insert("path", toml_edit::value(rel_path));
        }

        migration::write_atomic(&self.path, &doc.to_string())?;
        info!("已写入插件配置 [plugins.{}]", id);
        Ok(())
    }

    /// 从配置文件中移除 `[plugins.<id>]` 及其子表（如 `[plugins.<id>.config]`）。
    pub fn remove_plugin(&self, id: &str) -> Result<(), String> {
        let _guard = self.write_lock.lock();
        let content = fs::read_to_string(&self.path)
            .map_err(|e| format!("读取配置文件失败 ({:?}): {}", self.path, e))?;
        let mut doc = content
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| format!("解析配置文件失败: {}", e))?;

        if let Some(plugins) = doc
            .as_table_mut()
            .get_mut("plugins")
            .and_then(|item| item.as_table_mut())
        {
            plugins.remove(id);
        }

        migration::write_atomic(&self.path, &doc.to_string())?;
        info!("已移除插件配置 [plugins.{}]", id);
        Ok(())
    }

    /// 插件基础目录（config 同级 plugins，其次 cwd/plugins）
    pub fn plugins_base_dir(&self) -> PathBuf {
        crate::plugin::meta::plugins_base_dir(&self.path)
    }

    /// 手动从磁盘重新加载最新配置文件并替换当前状态
    pub fn reload(&self) -> Result<AppConfig, String> {
        info!("重新读取配置文件: {:?}", self.path);
        if let Some(report) = run_migration(&self.path) {
            match report {
                MigrationReport::Outcome(outcome) => log_migration_outcome(&outcome),
                MigrationReport::Failed(err) => warn!("配置迁移失败: {err}"),
            }
        }
        let new_config = Self::read_config_from_file(&self.path)?;
        {
            let mut lock = self.current.write();
            *lock = new_config.clone();
        }
        info!("配置重载完成");
        Ok(new_config)
    }

    /// 从指定磁盘路径读取并解析 TOML 配置
    pub fn read_config_from_file(path: &Path) -> Result<AppConfig, String> {
        let content =
            fs::read_to_string(path).map_err(|e| format!("读取文件失败 ({:?}): {}", path, e))?;

        toml::from_str::<AppConfig>(&content).map_err(|e| format!("解析 TOML 语法失败: {}", e))
    }

    /// 使用系统外部默认编辑器打开配置文件供用户编辑
    pub fn open_in_editor(&self) -> Result<(), String> {
        info!("打开配置文件: {:?}", self.path);

        #[cfg(windows)]
        {
            let path_str = self
                .path
                .to_str()
                .ok_or_else(|| "配置文件路径包含非 UTF-8 字符".to_string())?;
            let path_hstring = HSTRING::from(path_str);
            let verb_open = HSTRING::from("open");

            unsafe {
                let result = ShellExecuteW(
                    HWND::default(),
                    PCWSTR(verb_open.as_ptr()),
                    PCWSTR(path_hstring.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOW,
                );

                let code = result.0 as usize;
                if code <= 32 {
                    return Err(format!("打开编辑器失败，ShellExecute 错误码: {}", code));
                }
            }
            Ok(())
        }

        #[cfg(not(windows))]
        {
            Err("非 Windows 平台不支持该操作".to_string())
        }
    }

    /// 检测配置文件存放路径（优先当前程序同级目录的便携配置，次选 %APPDATA%/OneLauncher）
    pub fn detect_config_path() -> PathBuf {
        // 1. 优先检查当前运行工作目录或 exe 同级目录是否存在 config.toml
        if let Ok(exe_path) = env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                let portable_config = exe_dir.join("config.toml");
                if portable_config.exists() {
                    return portable_config;
                }
            }
        }

        // 2. 检查当前工作目录
        let local_config = PathBuf::from("config.toml");
        if local_config.exists() {
            return local_config;
        }

        // 3. 默认使用标准系统应用数据目录 (%APPDATA%\OneLauncher\config.toml)
        if let Some(app_data) = dirs::config_dir() {
            let app_dir = app_data.join("OneLauncher");
            return app_dir.join("config.toml");
        }

        // 4. 极端兜底
        PathBuf::from("config.toml")
    }

    /// 确保配置文件存在，如果不存在则自动创建并写入带注释的默认模板
    fn ensure_file_exists(path: &Path) -> Result<(), String> {
        if !path.exists() {
            if let Some(parent) = path.parent() {
                if !parent.exists() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("创建配置目录失败 ({:?}): {}", parent, e))?;
                }
            }
            fs::write(path, template::default_config_content())
                .map_err(|e| format!("写入默认配置文件模板失败 ({:?}): {}", path, e))?;
            info!("生成默认配置文件: {:?}", path);
        }
        Ok(())
    }
}

/// 执行迁移，把结果留给日志系统就绪后输出
fn run_migration(path: &Path) -> Option<MigrationReport> {
    match migration::migrate_if_needed(path) {
        Ok(Some(outcome)) => Some(MigrationReport::Outcome(outcome)),
        Ok(None) => None,
        Err(err) => Some(MigrationReport::Failed(err)),
    }
}

/// 把 `src` 文档中的值合并进 `dst`：只更新已有键并保留其注释装饰，
/// 磁盘上多出的键（用户自定义内容）保持原样。
fn apply_values(dst: &mut toml_edit::Table, src: &toml_edit::Table) {
    for (key, src_item) in src.iter() {
        match dst.get_mut(key) {
            Some(dst_item) => {
                if let (Some(dst_table), Some(src_table)) =
                    (dst_item.as_table_mut(), src_item.as_table())
                {
                    apply_values(dst_table, src_table);
                    continue;
                }
                if let (Some(dst_val), Some(src_val)) =
                    (dst_item.as_value_mut(), src_item.as_value())
                {
                    // 保留磁盘原有的注释与空白装饰
                    let decor = dst_val.decor().clone();
                    let mut new_val = src_val.clone();
                    *new_val.decor_mut() = decor;
                    *dst_val = new_val;
                } else {
                    *dst_item = src_item.clone();
                }
            }
            None => {
                // 空表不写入，避免为未配置的插件凭空生成空配置段
                if src_item.as_table().is_some_and(|table| table.is_empty()) {
                    continue;
                }
                dst.insert(key, src_item.clone());
            }
        }
    }
}

fn log_migration_outcome(outcome: &migration::MigrationOutcome) {
    if outcome.recovered {
        warn!(
            "配置文件无法解析，已备份到 {:?} 并重建为默认配置",
            outcome.backup
        );
        return;
    }

    info!(
        "配置文件已从 {} 迁移到 {}，补入 {} 个配置项",
        outcome.from,
        migration::CONFIG_VERSION,
        outcome.added.len()
    );
    for key in &outcome.added {
        info!("  + {key}");
    }
    if let Some(backup) = &outcome.backup {
        info!("  原文件已备份: {:?}", backup);
    }
}
