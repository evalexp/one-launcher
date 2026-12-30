//! 插件元信息解析与插件目录扫描。
//!
//! metadata 一律通过隔离的 QuickJS Context 执行插件模块获取，再与 config 中的显式配置
//! 合并；缺少 metadata 的插件视为无效，不允许加载或启用。

use rquickjs::{Context, Module, Object, Runtime};
use std::path::{Path, PathBuf};

/// 插件 metadata 中与展示/路由相关的信息
#[derive(Debug, Clone, Default)]
pub struct PluginMetadata {
    pub name: String,
    pub prefix: String,
}

/// 磁盘上的插件目录信息
#[derive(Debug, Clone)]
pub struct DiskPluginInfo {
    pub id: String,
    pub dir: PathBuf,
    /// 与 config 合并前的 metadata 名称（缺失时为空）
    pub name: String,
    /// 与 config 合并前的 metadata 前缀（缺失时为空）
    pub prefix: String,
    /// metadata 是否有效（无效插件不允许加载/启用）
    pub valid: bool,
    /// 解析失败原因（valid 为 false 时）
    pub error: Option<String>,
}

/// 在隔离的 QuickJS 上下文中执行插件入口模块并读取 metadata。
pub fn parse_plugin_metadata(dir: &Path) -> Result<PluginMetadata, String> {
    let entry = dir.join("index.js");
    let code = std::fs::read_to_string(&entry)
        .map_err(|err| format!("读取插件入口失败 ({:?}): {}", entry, err))?;
    parse_metadata_from_code(&code)
}

/// 在隔离的 QuickJS 上下文中执行插件模块代码并读取 metadata。
pub fn parse_metadata_from_code(code: &str) -> Result<PluginMetadata, String> {
    let rt = Runtime::new().map_err(|err| format!("创建 QuickJS Runtime 失败: {}", err))?;
    let ctx = Context::full(&rt).map_err(|err| format!("创建 QuickJS Context 失败: {}", err))?;

    ctx.with(|ctx| -> Result<PluginMetadata, String> {
        // 最小宿主环境：部分插件在模块顶层会访问 launcher / self / console
        let _ = ctx.eval::<(), _>(
            r#"
            globalThis.launcher = {
              cache_icon: function (p) { return p; },
              log: { info: function () {}, warn: function () {}, error: function () {}, debug: function () {} }
            };
            globalThis.self = {
              get_config: function () { return {}; },
              cache_icon: function (p) { return p; }
            };
            globalThis.console = { log: function () {}, info: function () {}, warn: function () {}, error: function () {}, debug: function () {} };
            "#,
        );

        let module = Module::declare(ctx.clone(), "plugin_meta", code.to_string())
            .map_err(|err| format!("插件模块声明失败: {}", err))?;
        let (module, _) = module
            .eval()
            .map_err(|err| format!("插件模块执行失败: {}", err))?;

        let meta_obj = module
            .get::<_, Object>("metadata")
            .map_err(|_| "插件缺少 metadata 导出".to_string())?;
        let name = meta_obj.get::<_, String>("name").unwrap_or_default();
        let prefix = meta_obj.get::<_, String>("prefix").unwrap_or_default();
        Ok(PluginMetadata { name, prefix })
    })
}

/// 将 config 中的显式配置与 metadata 合并为最终名称/前缀。
pub fn merge_plugin_info(
    id: &str,
    cfg_name: &str,
    cfg_prefix: &str,
    meta: Option<&PluginMetadata>,
) -> (String, String) {
    let name = if !cfg_name.is_empty() {
        cfg_name.to_string()
    } else if let Some(meta) = meta {
        if !meta.name.is_empty() {
            meta.name.clone()
        } else {
            id.to_string()
        }
    } else {
        id.to_string()
    };
    let prefix = if !cfg_prefix.is_empty() {
        cfg_prefix.to_string()
    } else {
        meta.map(|m| m.prefix.clone()).unwrap_or_default()
    };
    (name, prefix)
}

/// 插件基础目录：优先 config 同级 plugins，其次 cwd/plugins。
pub fn plugins_base_dir(config_path: &Path) -> PathBuf {
    if let Some(parent) = config_path.parent() {
        if !parent.as_os_str().is_empty() {
            let candidate = parent.join("plugins");
            if candidate.exists() {
                return candidate;
            }
        }
    }
    let cwd_plugins = PathBuf::from("plugins");
    if cwd_plugins.exists() {
        return cwd_plugins;
    }
    if let Some(parent) = config_path.parent() {
        if !parent.as_os_str().is_empty() {
            return parent.join("plugins");
        }
    }
    cwd_plugins
}

/// 扫描插件目录，解析每个含 index.js 的子目录的 metadata。
pub fn scan_plugin_dirs(base: &Path) -> Vec<DiskPluginInfo> {
    let mut list = Vec::new();
    let Ok(entries) = std::fs::read_dir(base) else {
        return list;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|s| s.to_string())
        else {
            continue;
        };
        if id.starts_with('.') {
            continue;
        }
        if !path.join("index.js").exists() {
            continue;
        }
        match parse_plugin_metadata(&path) {
            Ok(meta) => list.push(DiskPluginInfo {
                id,
                dir: path,
                name: meta.name,
                prefix: meta.prefix,
                valid: true,
                error: None,
            }),
            Err(err) => list.push(DiskPluginInfo {
                id,
                dir: path,
                name: String::new(),
                prefix: String::new(),
                valid: false,
                error: Some(err),
            }),
        }
    }
    list.sort_by(|a, b| a.id.cmp(&b.id));
    list
}
