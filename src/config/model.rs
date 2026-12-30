use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// 应用程序全局主配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub general: GeneralConfig,
    pub appearance: AppearanceConfig,
    pub apps: AppsConfig,
    pub log: LogConfig,
    pub network: NetworkConfig,
    pub plugins: HashMap<String, PluginConfig>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            appearance: AppearanceConfig::default(),
            apps: AppsConfig::default(),
            log: LogConfig::default(),
            network: NetworkConfig::default(),
            plugins: HashMap::new(),
        }
    }
}

/// 常规基础配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// 全局呼出/隐藏热键，如 "Alt+Space", "Ctrl+Space", "Win+Space"
    pub hotkey: String,
    /// 窗口失去焦点时是否自动隐藏
    pub hide_on_blur: bool,
    /// 唤出窗口时是否清空上一次的输入框内容
    pub clear_on_show: bool,
    /// 启动器列表默认可见的结果数（匹配结果超出该数量时通过滚动查看）
    pub max_results: usize,
    /// 插件输入防抖间隔时间 (毫秒)，默认 100ms
    pub plugin_debounce_ms: u32,
    /// 是否随 Windows 登录自动启动（写入当前用户 Run 注册表项，可在任务管理器-启动中查看与禁用）
    pub auto_start: bool,
    /// 唤出时是否沿用上次拖动后的窗口位置（false = 始终居中显示）
    pub remember_position: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".to_string(),
            hide_on_blur: true,
            clear_on_show: true,
            max_results: 9,
            plugin_debounce_ms: 100,
            auto_start: false,
            remember_position: false,
        }
    }
}

/// 外观与尺寸配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    /// 启动器窗口宽度 (像素)
    pub width: u32,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self { width: 680 }
    }
}

/// 系统应用扫描与索引配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppsConfig {
    /// 索引的文件扩展名，通常为 lnk (快捷方式), exe (可执行文件), url (网页快捷方式)
    pub extensions: Vec<String>,
    /// 是否扫描 Windows 10/11 UWP (应用商店) 应用程序
    pub scan_uwp: bool,
    /// 额外扫描的自定义软件目录 (例如用户的绿色软件、便携软件目录)
    pub extra_directories: Vec<PathBuf>,
    /// 排除的黑名单关键词（命中名称或路径则不收录）
    pub exclude_patterns: Vec<String>,
}

impl Default for AppsConfig {
    fn default() -> Self {
        Self {
            extensions: vec!["lnk".to_string(), "exe".to_string(), "url".to_string()],
            scan_uwp: true,
            extra_directories: Vec::new(),
            exclude_patterns: vec![
                "卸载".to_string(),
                "Uninstall".to_string(),
                "Help".to_string(),
                "Readme".to_string(),
            ],
        }
    }
}

/// 插件拓展配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub name: String,
    /// 插件所在目录路径，可选。若未显式指定，默认指向 "plugins/<plugin-id>"
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default = "default_entry")]
    pub entry: String,
    /// 插件自定义专属配置块 [plugins.<id>.config]
    #[serde(default)]
    pub config: toml::Table,
}

impl PluginConfig {
    /// 获取插件所在的目录路径，若未显式配置则默认回退至 "plugins/<plugin-id>"
    pub fn get_path(&self, plugin_id: &str) -> PathBuf {
        match &self.path {
            Some(p) if !p.as_os_str().is_empty() => p.clone(),
            _ => PathBuf::from(format!("plugins/{}", plugin_id)),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_entry() -> String {
    "index.js".to_string()
}

/// 日志记录与排错配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    /// 日志记录级别: "trace", "debug", "info", "warn", "error", "silent" (默认: "info")
    pub level: String,
    /// 日志输出目标: "std" (输出至终端) 或 "fs:<path>" (输出至指定文件，如 "fs:logs/one-launcher.log")
    pub path: String,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            path: "fs:logs/one-launcher.log".to_string(),
        }
    }
}

/// 网络与代理配置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    /// 代理服务地址 (支持 http://, https://, socks5:// 协议)
    /// 留空或未启用时不通过代理（直接连接）
    pub proxy: String,
    /// 是否启用代理。默认若 proxy 非空则启用；若显式设为 false 则即便 proxy 有值也强制直连
    #[serde(default)]
    pub enabled: Option<bool>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            proxy: String::new(),
            enabled: None,
        }
    }
}

impl NetworkConfig {
    /// 获取当前生效的代理地址（若禁用或为空则返回 None）
    pub fn get_effective_proxy(&self) -> Option<&str> {
        if self.enabled == Some(false) {
            return None;
        }
        let p = self.proxy.trim();
        if p.is_empty() { None } else { Some(p) }
    }
}
